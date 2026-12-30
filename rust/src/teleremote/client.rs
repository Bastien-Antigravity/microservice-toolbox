// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Client facade connecting Rust services to the central tele-remote Telegram bot via gRPC.
//
// DATA FLOW:
// Service State / Actions -> TeleClient -> gRPC Stream -> TeleRemote Server -> Telegram Bot
//
// KEY PARAMETERS:
// - component_name: Unique service identifier displayed in Telegram menus.
// - target_ip / target_port: Network address of the central tele-remote service.
// -----------------------------------------------------------------------------

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock as StdRwLock};
use std::time::Duration;

use tokio::sync::{mpsc, RwLock};
use tokio_stream::wrappers::ReceiverStream;
use tonic::metadata::MetadataValue;

use crate::config::loader::AppConfig;
use crate::config::LocalTLSConfig;
use crate::conn_manager::manager::NetworkManager;
use crate::network::tls::{build_client_endpoint, normalize_tls_mode};
use crate::utils::logger::{ensure_safe_logger, Logger};
use crate::wiretap::{is_enabled as wiretap_is_enabled, record_event, record_event_with_conn_delta};

use super::menu::{build_menu_json, rebuild_handlers};
pub use super::menu::{Action, ActionCallback, CallbackResult};

use super::proto::{
    bot_command::CommandType,
    component_message::Payload,
    tele_remote_service_client::TeleRemoteServiceClient,
    ComponentMessage, Registration,
};

//-----------------------------------------------------------------------------------------------
// Internal Client Transport Policy
//-----------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct TeleClientPolicy {
    priority: i32,
    auth_token: String,
    local_tls: LocalTLSConfig,
    tls_enabled: bool,
    tls_mode: String,
    local_host: String,
    local_port: i32,
}

impl Default for TeleClientPolicy {
    fn default() -> Self {
        Self {
            priority: 0,
            auth_token: String::new(),
            local_tls: LocalTLSConfig::default(),
            tls_enabled: false,
            tls_mode: "auto".to_string(),
            local_host: crate::utils::helpers::get_hostname().to_string(),
            local_port: 0,
        }
    }
}

//-----------------------------------------------------------------------------------------------
// TeleClient Implementation
//-----------------------------------------------------------------------------------------------

/// TeleClient maintains a resilient gRPC connection to tele-remote.
pub struct TeleClient {
    component_name: String,
    target_ip: String,
    target_port: u16,
    logger: Arc<dyn Logger>,

    actions: Arc<RwLock<Vec<Action>>>,
    handlers: Arc<RwLock<HashMap<String, ActionCallback>>>,
    policy: Arc<StdRwLock<TeleClientPolicy>>,

    tx_outbound: Arc<tokio::sync::Mutex<Option<mpsc::Sender<ComponentMessage>>>>,
    closed: Arc<AtomicBool>,
    task_handle: Arc<std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>>,
}

impl TeleClient {
    /// Creates a new TeleClient instance.
    pub fn new(
        component_name: &str,
        target_ip: &str,
        target_port: u16,
        logger: Option<Arc<dyn Logger>>,
    ) -> Self {
        Self {
            component_name: component_name.to_string(),
            target_ip: target_ip.to_string(),
            target_port,
            logger: ensure_safe_logger(logger),
            actions: Arc::new(RwLock::new(Vec::new())),
            handlers: Arc::new(RwLock::new(HashMap::new())),
            policy: Arc::new(StdRwLock::new(TeleClientPolicy::default())),
            tx_outbound: Arc::new(tokio::sync::Mutex::new(None)),
            closed: Arc::new(AtomicBool::new(false)),
            task_handle: Arc::new(std::sync::Mutex::new(None)),
        }
    }

    //-----------------------------------------------------------------------------------------------

    /// Returns a reference to the actions collection.
    pub fn actions(&self) -> &Arc<RwLock<Vec<Action>>> {
        &self.actions
    }

    /// Returns a reference to the registered command handlers map.
    pub fn handlers(&self) -> &Arc<RwLock<HashMap<String, ActionCallback>>> {
        &self.handlers
    }

    //-----------------------------------------------------------------------------------------------

    /// Configures the local host and port advertised in Tele-Remote registration messages.
    pub fn set_local_endpoint(&self, host: impl Into<String>, port: u16) {
        if let Ok(mut guard) = self.policy.write() {
            let h = host.into().trim().to_string();
            if !h.is_empty() {
                guard.local_host = h;
            }
            guard.local_port = port as i32;
        }
    }

    /// Creates a TeleClient directly from AppConfig, resolving the `tele_remote` gRPC endpoint,
    /// TLS/auth policy, and the service's own advertised host/port identity.
    pub fn from_config(
        app_config: &AppConfig,
        service_key: &str,
        component_name: &str,
        logger: Option<Arc<dyn Logger>>,
    ) -> Result<Self, String> {
        let addr = app_config.get_grpc_listen_addr("tele_remote")?;
        let (raw_host, raw_port) = addr
            .rsplit_once(':')
            .ok_or_else(|| format!("invalid tele_remote gRPC address '{}'", addr))?;
        let clean_host = raw_host.trim_start_matches('[').trim_end_matches(']');
        let target_port = raw_port
            .parse::<u16>()
            .map_err(|e| format!("invalid tele_remote gRPC port '{}': {}", raw_port, e))?;
        let resolved_comp = if !component_name.trim().is_empty() {
            component_name.trim().to_string()
        } else if !service_key.trim().is_empty() {
            service_key.trim().to_string()
        } else {
            app_config.get_service_name()
        };
        let resolved_logger = logger.unwrap_or_else(|| app_config.logger.clone());
        let client = Self::new(&resolved_comp, clean_host, target_port, Some(resolved_logger));
        client.configure_from_app_config(app_config, service_key)?;
        Ok(client)
    }

    /// Configures the OpenMFE menu priority for this component.
    pub fn set_priority(&self, priority: i32) {
        if let Ok(mut guard) = self.policy.write() {
            guard.priority = priority;
        }
    }

    /// Configures the shared secret sent in outgoing `x-tele-auth` gRPC metadata.
    pub fn set_auth_token(&self, token: impl Into<String>) {
        if let Ok(mut guard) = self.policy.write() {
            guard.auth_token = token.into().trim().to_string();
        }
    }

    /// Configures service-private X.509 TLS/mTLS file paths from the `local:` section.
    pub fn set_local_tls(&self, cfg: LocalTLSConfig) {
        if let Ok(mut guard) = self.policy.write() {
            guard.local_tls = LocalTLSConfig {
                cert_file: cfg.cert_file.trim().to_string(),
                key_file: cfg.key_file.trim().to_string(),
                ca_file: cfg.ca_file.trim().to_string(),
                verify_client: cfg.verify_client,
            };
        }
    }

    /// Configures local/remote-aware TLS enforcement.
    pub fn set_tls_policy(&self, enabled: bool, mode: impl Into<String>) {
        if let Ok(mut guard) = self.policy.write() {
            guard.tls_enabled = enabled;
            guard.tls_mode = normalize_tls_mode(&mode.into());
        }
    }

    /// Loads local X.509 credentials, fleet `tele_remote` TLS/auth policy, and registers
    /// a live-configuration callback to refresh policy dynamically at runtime.
    pub fn configure_from_app_config(&self, app_config: &AppConfig, service_key: &str) -> Result<(), String> {
        let cap = app_config.get_capability("tele_remote")?;
        let (tls_enabled, tls_mode, auth_token) = Self::parse_tele_remote_capability(&cap, |cipher| {
            app_config.decrypt_secret(cipher)
        })?;

        self.set_local_tls(app_config.get_local_tls_config(service_key));
        self.set_tls_policy(tls_enabled, tls_mode);
        self.set_auth_token(auth_token);
        self.hydrate_local_endpoint_from_config(app_config, service_key);

        if let Some(handle) = app_config.bridge_handle() {
            let policy_ref = self.policy.clone();
            let logger_ref = self.logger.clone();
            app_config.on_live_conf_update(move |_update| {
                match AppConfig::get_capability_by_handle(handle, "tele_remote") {
                    Ok(live_cap) => {
                        match Self::parse_tele_remote_capability(&live_cap, |cipher| {
                            AppConfig::decrypt_secret_by_handle(Some(handle), cipher)
                        }) {
                            Ok((enabled, mode, token)) => {
                                if let Ok(mut guard) = policy_ref.write() {
                                    guard.tls_enabled = enabled;
                                    guard.tls_mode = normalize_tls_mode(&mode);
                                    guard.auth_token = token.trim().to_string();
                                }
                            }
                            Err(e) => {
                                logger_ref.warning(&format!("TeleClient live config refresh failed: {}", e));
                            }
                        }
                    }
                    Err(e) => {
                        logger_ref.warning(&format!("TeleClient live config refresh failed: {}", e));
                    }
                }
            });
        }

        Ok(())
    }

    fn hydrate_local_endpoint_from_config(&self, app_config: &AppConfig, service_key: &str) {
        let key = service_key.trim();
        if key.is_empty() {
            return;
        }
        let resolved = app_config
            .get_listen_addr(key)
            .or_else(|_| app_config.get_grpc_listen_addr(key))
            .or_else(|_| app_config.get_rest_addr(key));
        if let Ok(addr) = resolved
            && let Some((raw_host, raw_port)) = addr.rsplit_once(':')
        {
            let clean_host = raw_host.trim_start_matches('[').trim_end_matches(']').trim();
            if let Ok(mut guard) = self.policy.write() {
                if !clean_host.is_empty() && clean_host != "0.0.0.0" && clean_host != "::" {
                    guard.local_host = clean_host.to_string();
                }
                if let Ok(p) = raw_port.parse::<u16>()
                    && p > 0
                {
                    guard.local_port = p as i32;
                }
            }
        }
    }

    fn local_identity(&self) -> (String, i32) {
        self.policy
            .read()
            .map(|p| (p.local_host.clone(), p.local_port))
            .unwrap_or_else(|_| (crate::utils::helpers::get_hostname().to_string(), 0))
    }

    fn parse_tele_remote_capability<F>(
        cap: &serde_json::Value,
        decrypt_fn: F,
    ) -> Result<(bool, String, String), String>
    where
        F: Fn(&str) -> Result<String, String>,
    {
        let tls_enabled = Self::parse_capability_bool(cap.get("tls_enabled"))
            .map_err(|e| format!("invalid tele_remote.tls_enabled: {}", e))?;

        let tls_mode = match cap.get("tls_mode") {
            None | Some(serde_json::Value::Null) => String::new(),
            Some(serde_json::Value::String(s)) => s.clone(),
            Some(_) => return Err("invalid tele_remote.tls_mode: expected string".to_string()),
        };

        let raw_token = match cap.get("auth_token") {
            None | Some(serde_json::Value::Null) => String::new(),
            Some(serde_json::Value::String(s)) => s.trim().to_string(),
            Some(_) => return Err("invalid tele_remote.auth_token: expected string".to_string()),
        };

        let auth_token = if raw_token.is_empty() {
            String::new()
        } else {
            decrypt_fn(&raw_token)
                .map_err(|e| format!("failed to decrypt tele_remote.auth_token: {}", e))?
        };

        Ok((tls_enabled, tls_mode, auth_token))
    }

    fn parse_capability_bool(raw: Option<&serde_json::Value>) -> Result<bool, String> {
        match raw {
            None | Some(serde_json::Value::Null) => Ok(false),
            Some(serde_json::Value::Bool(b)) => Ok(*b),
            Some(serde_json::Value::String(s)) => {
                match s.trim().to_ascii_lowercase().as_str() {
                    "" | "false" => Ok(false),
                    "true" => Ok(true),
                    _ => Err(format!("expected boolean or \"true\"/\"false\", got {:?}", s)),
                }
            }
            Some(other) => Err(format!("expected boolean or string, got {}", other)),
        }
    }

    //-----------------------------------------------------------------------------------------------

    /// Registers a new action or submenu tree.
    pub async fn add_action(&self, action: Action) {
        let mut actions = self.actions.write().await;
        actions.push(action);
        let mut handlers = self.handlers.write().await;
        rebuild_handlers(&actions, &mut handlers);
    }

    /// Replaces all current actions and handlers.
    pub async fn update_actions(&self, new_actions: Vec<Action>) {
        let mut actions = self.actions.write().await;
        *actions = new_actions;
        let mut handlers = self.handlers.write().await;
        rebuild_handlers(&actions, &mut handlers);
    }

    //-----------------------------------------------------------------------------------------------

    /// Returns the structured JSON representation of the action tree.
    pub async fn generate_menu_json(&self) -> String {
        let actions = self.actions.read().await;
        let priority = self.policy.read().map(|p| p.priority).unwrap_or(0);
        Self::build_menu_json(&actions, priority)
    }

    fn build_menu_json(actions: &[Action], priority: i32) -> String {
        build_menu_json(actions, priority)
    }

    //-----------------------------------------------------------------------------------------------

    /// Manually triggers transmission of updated menu schema to tele-remote.
    pub async fn push_menu_update(&self) {
        let tx_opt = self.tx_outbound.lock().await;
        if let Some(ref tx) = *tx_opt {
            let menu = self.generate_menu_json().await;
            let menu_len = menu.len() as u64;
            let (local_host, local_port) = self.local_identity();
            let msg = ComponentMessage {
                component_name: self.component_name.clone(),
                host: local_host,
                port: local_port,
                payload: Some(Payload::Registration(Registration { menu_json: menu })),
            };
            let send_err = tx.send(msg).await.is_err();
            if wiretap_is_enabled() {
                record_event(
                    &self.component_name,
                    "tele_remote",
                    "GRPC",
                    "HTTP/2 Protobuf (Stream)",
                    "teleremote:registration",
                    "registration",
                    "outbound",
                    Some("menu_sync"),
                    menu_len,
                    0.0,
                    send_err,
                    false,
                );
            }
        }
    }

    /// Streams an arbitrary text telemetry message to the Telegram bot admin chat.
    pub async fn send_telemetry(&self, msg: &str) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let tx_opt = self.tx_outbound.lock().await;
        if let Some(ref tx) = *tx_opt {
            let (local_host, local_port) = self.local_identity();
            let payload = ComponentMessage {
                component_name: self.component_name.clone(),
                host: local_host,
                port: local_port,
                payload: Some(Payload::Telemetry(msg.to_string())),
            };
            let res = tx.send(payload).await;
            if wiretap_is_enabled() {
                record_event(
                    &self.component_name,
                    "tele_remote",
                    "GRPC",
                    "HTTP/2 Protobuf (Stream)",
                    "teleremote:telemetry",
                    "telemetry",
                    "outbound",
                    Some(msg),
                    msg.len() as u64,
                    0.0,
                    res.is_err(),
                    false,
                );
            }
            res.map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)?;
            Ok(())
        } else {
            Err("not connected to tele-remote".into())
        }
    }

    //-----------------------------------------------------------------------------------------------

    /// Spawns the background connection manager and command dispatcher.
    pub fn start(&self) {
        let component_name = self.component_name.clone();
        let target_ip = self.target_ip.clone();
        let target_port = self.target_port;
        let logger = self.logger.clone();
        let actions = self.actions.clone();
        let handlers = self.handlers.clone();
        let policy = self.policy.clone();
        let tx_outbound_mutex = self.tx_outbound.clone();
        let closed = self.closed.clone();

        let handle = tokio::spawn(async move {
            const RECONNECT_WARN_INTERVAL: Duration = Duration::from_secs(30);
            let backoff = NetworkManager::new_critical(Some(logger.clone()));
            let mut attempt: isize = 0;
            let mut last_warn: Option<std::time::Instant> = None;
            let mut suppressed_warns: u64 = 0;

            let log_retry_warning =
                |msg: &str, last_warn: &mut Option<std::time::Instant>, suppressed: &mut u64| {
                    let now = std::time::Instant::now();
                    let should_warn = match *last_warn {
                        None => true,
                        Some(prev) => now.duration_since(prev) >= RECONNECT_WARN_INTERVAL,
                    };
                    if should_warn {
                        *last_warn = Some(now);
                        if *suppressed > 0 {
                            logger.warning(&format!(
                                "{} (suppressed {} intermediate retry warnings)",
                                msg, *suppressed
                            ));
                            *suppressed = 0;
                        } else {
                            logger.warning(msg);
                        }
                    } else {
                        *suppressed += 1;
                        logger.debug(msg);
                    }
                };

            while !closed.load(Ordering::Relaxed) {
                let (local_tls, tls_enabled, tls_mode, auth_token, priority, local_host, local_port) = {
                    match policy.read() {
                        Ok(guard) => (
                            guard.local_tls.clone(),
                            guard.tls_enabled,
                            guard.tls_mode.clone(),
                            guard.auth_token.clone(),
                            guard.priority,
                            guard.local_host.clone(),
                            guard.local_port,
                        ),
                        Err(_) => (
                            LocalTLSConfig::default(),
                            false,
                            "auto".to_string(),
                            String::new(),
                            0,
                            crate::utils::helpers::get_hostname().to_string(),
                            0,
                        ),
                    }
                };

                let endpoint = match build_client_endpoint(
                    &target_ip,
                    target_port as i32,
                    &local_tls,
                    tls_enabled,
                    &tls_mode,
                ) {
                    Ok(ep) => ep
                        .http2_keep_alive_interval(Duration::from_secs(30))
                        .keep_alive_timeout(Duration::from_secs(10))
                        .keep_alive_while_idle(true),
                    Err(e) => {
                        let delay = backoff.get_next_delay(attempt);
                        attempt += 1;
                        log_retry_warning(
                            &format!(
                                "TeleClient failed to resolve TLS credentials for {}:{}: {} (retrying in {:?})",
                                target_ip, target_port, e, delay
                            ),
                            &mut last_warn,
                            &mut suppressed_warns,
                        );
                        tokio::time::sleep(delay).await;
                        continue;
                    }
                };

                if attempt == 0 {
                    logger.info(&format!("TeleClient connecting to {}:{}...", target_ip, target_port));
                } else {
                    logger.debug(&format!(
                        "TeleClient reconnecting to {}:{} (attempt {})...",
                        target_ip,
                        target_port,
                        attempt + 1
                    ));
                }

                let (tx, rx) = mpsc::channel::<ComponentMessage>(100);

                // Initial registration message
                let menu_json = {
                    let acts = actions.read().await;
                    let current_priority = policy.read().map(|p| p.priority).unwrap_or(priority);
                    Self::build_menu_json(&acts, current_priority)
                };

                let initial_menu_len = menu_json.len() as u64;
                let initial_reg = ComponentMessage {
                    component_name: component_name.clone(),
                    host: local_host.clone(),
                    port: local_port,
                    payload: Some(Payload::Registration(Registration { menu_json })),
                };

                if let Err(e) = tx.send(initial_reg).await {
                    let delay = backoff.get_next_delay(attempt);
                    attempt += 1;
                    log_retry_warning(
                        &format!("TeleClient failed to queue registration: {:?}", e),
                        &mut last_warn,
                        &mut suppressed_warns,
                    );
                    tokio::time::sleep(delay).await;
                    continue;
                }

                let channel = match endpoint.connect().await {
                    Ok(ch) => ch,
                    Err(e) => {
                        let delay = backoff.get_next_delay(attempt);
                        attempt += 1;
                        log_retry_warning(
                            &format!("TeleClient connection failed: {:?} (retrying in {:?})", e, delay),
                            &mut last_warn,
                            &mut suppressed_warns,
                        );
                        tokio::time::sleep(delay).await;
                        continue;
                    }
                };

                let mut client = TeleRemoteServiceClient::new(channel);
                let request_stream = ReceiverStream::new(rx);
                let mut req = tonic::Request::new(request_stream);
                if !auth_token.is_empty() {
                    match MetadataValue::try_from(auth_token.as_str()) {
                        Ok(val) => {
                            req.metadata_mut().insert("x-tele-auth", val);
                        }
                        Err(e) => {
                            logger.warning(&format!("TeleClient invalid x-tele-auth metadata: {:?}", e));
                        }
                    }
                }

                let connected_at = std::time::Instant::now();
                let mut stream_established = false;
                match client.connect(req).await {
                    Ok(response) => {
                        stream_established = true;
                        last_warn = None;
                        suppressed_warns = 0;
                        {
                            let mut tx_lock = tx_outbound_mutex.lock().await;
                            *tx_lock = Some(tx.clone());
                        }
                        if wiretap_is_enabled() {
                            record_event_with_conn_delta(
                                &component_name,
                                "tele_remote",
                                "GRPC",
                                "HTTP/2 Protobuf (Stream)",
                                "teleremote:registration",
                                "registration",
                                "outbound",
                                Some("menu_sync"),
                                initial_menu_len,
                                0.0,
                                false,
                                false,
                                1,
                            );
                        }
                        logger.logon(&format!(
                            "TeleClient session established with tele-remote at {}:{} (identity={}@{}:{})",
                            target_ip, target_port, component_name, local_host, local_port
                        ));

                        let mut in_stream = response.into_inner();
                        while let Ok(Some(cmd)) = in_stream.message().await {
                            if closed.load(Ordering::Relaxed) {
                                break;
                            }

                            if wiretap_is_enabled() {
                                record_event(
                                    "tele_remote",
                                    &component_name,
                                    "GRPC",
                                    "HTTP/2 Protobuf (Stream)",
                                    "teleremote:command",
                                    "command",
                                    "inbound",
                                    Some(&cmd.custom_payload),
                                    (cmd.custom_payload.len() + cmd.input.len()) as u64,
                                    0.0,
                                    false,
                                    false,
                                );
                            }

                            if cmd.command_type == CommandType::RefreshMenu as i32 {
                                logger.info("TeleClient received REFRESH_MENU request");
                                let current_menu = {
                                    let acts = actions.read().await;
                                    let current_priority = policy.read().map(|p| p.priority).unwrap_or(priority);
                                    Self::build_menu_json(&acts, current_priority)
                                };
                                let reg = ComponentMessage {
                                    component_name: component_name.clone(),
                                    host: local_host.clone(),
                                    port: local_port,
                                    payload: Some(Payload::Registration(Registration { menu_json: current_menu })),
                                };
                                let _ = tx.send(reg).await;
                                continue;
                            }

                            if cmd.command_type == CommandType::PowerOff as i32 {
                                logger.info("TeleClient received POWER_OFF emergency command");
                                let handler_opt = {
                                    let h_map = handlers.read().await;
                                    h_map.get("__POWER_OFF__").cloned()
                                };
                                if let Some(handler) = handler_opt {
                                    if let Err(e) = handler(cmd.input).await {
                                        logger.error(&format!("Tele-Remote POWER_OFF handler failed: {:?}", e));
                                    }
                                }
                                continue;
                            }

                            let handler_opt = {
                                let h_map = handlers.read().await;
                                h_map.get(&cmd.custom_payload).cloned()
                            };

                            if let Some(handler) = handler_opt {
                                logger.info(&format!(
                                    "Executing automatic Tele-Remote command: {} (Input: {})",
                                    cmd.custom_payload, cmd.input
                                ));
                                if let Err(e) = handler(cmd.input).await {
                                    logger.error(&format!("Tele-Remote command handler failed: {:?}", e));
                                }
                            } else {
                                logger.warning(&format!(
                                    "No handler registered for command payload: {}",
                                    cmd.custom_payload
                                ));
                            }
                        }
                        if !closed.load(Ordering::Relaxed) {
                            logger.logout(&format!(
                                "TeleClient session to {}:{} lost",
                                target_ip, target_port
                            ));
                        }
                    }
                    Err(e) => {
                        log_retry_warning(
                            &format!("TeleClient stream creation failed: {:?}", e),
                            &mut last_warn,
                            &mut suppressed_warns,
                        );
                    }
                }

                // Disconnect cleanup
                {
                    let mut tx_lock = tx_outbound_mutex.lock().await;
                    *tx_lock = None;
                }

                if !closed.load(Ordering::Relaxed) {
                    if stream_established && connected_at.elapsed() >= Duration::from_secs(5) {
                        attempt = 0;
                    }
                    let delay = backoff.get_next_delay(attempt);
                    attempt += 1;
                    tokio::time::sleep(delay).await;
                }
            }
        });

        if let Ok(mut th) = self.task_handle.lock() {
            *th = Some(handle);
        }
    }

    /// Gracefully closes the tele-remote client connection.
    pub async fn close(&self) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            self.logger.logout(&format!(
                "TeleClient closing session with {}:{}",
                self.target_ip, self.target_port
            ));
        }
        let mut tx_lock = self.tx_outbound.lock().await;
        *tx_lock = None;
        if let Ok(mut th) = self.task_handle.lock() {
            if let Some(handle) = th.take() {
                handle.abort();
            }
        }
    }
}
