// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Loads layered configuration from local YAML, environment variables, and distributed config server.
//
// DATA FLOW:
// YAML File / Env Vars / Remote Server -> Config Parsing -> AppConfig Instance
//
// KEY PARAMETERS:
// - profile: Configuration profile (standalone, test, staging, production).
// - data: In-memory configuration key-value tree.
// -----------------------------------------------------------------------------

use serde_yml::Value;
use std::fs;
use std::ffi::{CStr, CString, c_char};
use std::sync::{Arc, Mutex, OnceLock};
use crate::config::args::ToolboxArgs;
use crate::config::merger::deep_merge;
use crate::config::tls_and_ports::{extract_local_tls_config, validate_unique_ports_impl};
use crate::utils::logger::{Logger, ensure_safe_logger};

pub use crate::config::tls_and_ports::LocalTLSConfig;

#[cfg(feature = "unilog")]
use crate::utils::logger::UniLogger;

#[cfg(feature = "unilog")]
use unilog_rs::LogLevel;

// Static callback registry — routes C callbacks to Rust closures.
// One AppConfig per process is the standard microservice pattern.
type CbBox = Box<dyn Fn(serde_json::Value) + Send + Sync>;
static LIVE_CB: OnceLock<Mutex<Vec<(usize, CbBox)>>> = OnceLock::new();
static REG_CB: OnceLock<Mutex<Vec<(usize, CbBox)>>> = OnceLock::new();

fn get_live_cb() -> &'static Mutex<Vec<(usize, CbBox)>> {
    LIVE_CB.get_or_init(|| Mutex::new(Vec::new()))
}
fn get_reg_cb() -> &'static Mutex<Vec<(usize, CbBox)>> {
    REG_CB.get_or_init(|| Mutex::new(Vec::new()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigMode {
    LocalOnly,
    RemoteOptional,
    RemoteRequired,
}

impl ConfigMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            ConfigMode::LocalOnly => "LOCAL_ONLY",
            ConfigMode::RemoteOptional => "REMOTE_OPTIONAL",
            ConfigMode::RemoteRequired => "REMOTE_REQUIRED",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "LOCAL_ONLY" => Ok(ConfigMode::LocalOnly),
            "REMOTE_OPTIONAL" => Ok(ConfigMode::RemoteOptional),
            "REMOTE_REQUIRED" => Ok(ConfigMode::RemoteRequired),
            _ => Err(format!(
                "invalid config_mode '{}': expected LOCAL_ONLY, REMOTE_OPTIONAL, or REMOTE_REQUIRED",
                raw
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteSyncState {
    Connected,
    Degraded,
    Disabled,
}

impl RemoteSyncState {
    pub fn as_str(&self) -> &'static str {
        match self {
            RemoteSyncState::Connected => "CONNECTED",
            RemoteSyncState::Degraded => "DEGRADED",
            RemoteSyncState::Disabled => "DISABLED",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigStatus {
    pub ready: bool,
    pub mode: ConfigMode,
    pub remote_sync: RemoteSyncState,
    pub last_sync: String,
    pub source: String,
}

impl Default for ConfigStatus {
    fn default() -> Self {
        Self {
            ready: true,
            mode: ConfigMode::LocalOnly,
            remote_sync: RemoteSyncState::Disabled,
            last_sync: String::new(),
            source: "in_memory".to_string(),
        }
    }
}

fn is_local_only_profile(profile: &str) -> bool {
    matches!(
        profile.trim().to_ascii_lowercase().as_str(),
        "" | "standalone" | "test" | "empty" | "local" | "default"
    )
}

pub struct AppConfig {
    pub profile: String,
    pub data: Value,
    pub cli_args: ToolboxArgs,
    pub logger: Arc<dyn Logger>,
    status: ConfigStatus,
    cli_override_target: Option<String>,
    cli_cap_overrides: std::collections::HashMap<String, String>,
    _handle: Option<usize>,
    _live_cb: Option<Box<dyn Fn(serde_json::Value) + Send + Sync>>,
    _reg_cb: Option<Box<dyn Fn(serde_json::Value) + Send + Sync>>,
}

/// Initializes a configuration loader following the Microservice Toolbox 'Hierarchy of Truth'.
pub fn load_config(profile: &str) -> Result<AppConfig, Box<dyn std::error::Error>> {
    AppConfig::load_config(profile, None)
}

/// Semantic helper to match Go LoadConfigWithLogger().
pub fn load_config_with_logger(profile: &str, logger: Option<Arc<dyn Logger>>) -> Result<AppConfig, Box<dyn std::error::Error>> {
    AppConfig::load_config(profile, logger)
}

fn should_fail_missing_ffi_bridge(
    profile: &str,
    explicit_ffi_configured: bool,
    ffi_loaded: bool,
    allow_native: bool,
) -> bool {
    matches!(profile, "production" | "staging")
        && (explicit_ffi_configured || ffi_loaded)
        && !allow_native
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            profile: "default".to_string(),
            data: Value::Mapping(serde_yml::Mapping::new()),
            cli_args: ToolboxArgs::default(),
            logger: ensure_safe_logger(None),
            status: ConfigStatus::default(),
            cli_override_target: None,
            cli_cap_overrides: std::collections::HashMap::new(),
            _handle: None,
            _live_cb: None,
            _reg_cb: None,
        }
    }
}

impl AppConfig {
    /// Returns the observable configuration authority mode and remote synchronization state.
    pub fn status(&self) -> ConfigStatus {
        self.status.clone()
    }

    /// Creates an AppConfig wrapping explicit yaml value data.
    pub fn from_value(data: Value) -> Self {
        Self {
            profile: "default".to_string(),
            data,
            cli_args: ToolboxArgs::default(),
            logger: ensure_safe_logger(None),
            status: ConfigStatus::default(),
            cli_override_target: None,
            cli_cap_overrides: std::collections::HashMap::new(),
            _handle: None,
            _live_cb: None,
            _reg_cb: None,
        }
    }

    /// Loads and merges configuration data based on the provided profile.
    pub fn load_config(profile: &str, logger: Option<Arc<dyn Logger>>) -> Result<Self, Box<dyn std::error::Error>> {
        let cli_args = ToolboxArgs::parse_cli_args();
        let mut actual_profile = profile.to_string();
        if let Some(p) = &cli_args.profile {
            actual_profile = p.clone();
        }
        
        let final_logger = match logger {
            Some(l) => l,
            None => {
                #[cfg(feature = "unilog")]
                {
                    let app_name = cli_args.name.as_deref().unwrap_or("rust-app");
                    let is_docker = std::env::var("DOCKER_ENV").as_deref() == Ok("true");
                    let logger_profile = std::env::var("LOGGER_PROFILE")
                        .ok()
                        .filter(|v| !v.trim().is_empty())
                        .unwrap_or_else(|| if is_docker { "cloud".to_string() } else { "standard".to_string() });
                    let use_local_notif = matches!(app_name, "notif-server" | "notif_server");
                    match unilog_rs::UniLog::new(
                        app_name,
                        &actual_profile,
                        &logger_profile,
                        LogLevel::Info,
                        use_local_notif,
                        0,
                    ) {
                        Ok(unilog) => Arc::new(UniLogger::new(unilog)),
                        Err(e) => {
                            return Err(format!("Failed to bootstrap UniLogger: {}", e).into());
                        }
                    }
                }
                #[cfg(not(feature = "unilog"))]
                {
                    ensure_safe_logger(None)
                }
            }
        };

        let mut ac = AppConfig {
            profile: actual_profile.clone(),
            data: Value::Mapping(serde_yml::Mapping::new()),
            cli_args,
            logger: final_logger,
            status: ConfigStatus::default(),
            cli_override_target: None,
            cli_cap_overrides: std::collections::HashMap::new(),
            _handle: None,
            _live_cb: None,
            _reg_cb: None,
        };

        if ac.cli_args.docker_guard_suppressed {
            ac.logger.warning(
                "Toolbox (Rust): Running in Docker. Ignoring CLI network overrides to preserve network-aware resolution.",
            );
        }

        let explicit_mode = {
            let cli_hint = ac
                .cli_args
                .config_mode
                .clone()
                .unwrap_or_default()
                .trim()
                .to_string();
            let env_hint = std::env::var("CONFIG_MODE")
                .unwrap_or_default()
                .trim()
                .to_string();
            let raw_hint = if !cli_hint.is_empty() { cli_hint } else { env_hint };
            if raw_hint.is_empty() {
                None
            } else {
                Some(ConfigMode::parse(&raw_hint)?)
            }
        };

        // Build search candidates (matches distributed-config locality)
        let base_dir = crate::utils::helpers::get_base_dir();
        let filename_base = format!("{}.yaml", actual_profile);
        let mut candidates = vec![
            std::path::Path::new(&base_dir).join("config").join(&filename_base),
            std::path::Path::new(&base_dir).join(&filename_base),
            std::path::Path::new("config").join(&filename_base),
            std::path::Path::new(&filename_base).to_path_buf(),
        ];
        if matches!(
            actual_profile.as_str(),
            "test" | "staging" | "stage" | "production" | "prod" | "devel" | "dev" | "development"
        ) {
            candidates.push(std::path::Path::new(&base_dir).join("config").join("standalone.yaml"));
            candidates.push(std::path::Path::new(&base_dir).join("standalone.yaml"));
            candidates.push(std::path::Path::new("config").join("standalone.yaml"));
            candidates.push(std::path::Path::new("standalone.yaml").to_path_buf());
        }

        let mut found_path = None;
        if let Ok(custom_path) = std::env::var("CONFIG_PATH") {
            let trimmed = custom_path.trim().to_string();
            if !trimmed.is_empty() {
                if !std::path::Path::new(&trimmed).exists() {
                    return Err(format!("Explicit CONFIG_PATH '{}' does not exist", trimmed).into());
                }
                found_path = Some(trimmed);
            }
        }
        if found_path.is_none()
            && let Ok(custom_path) = std::env::var("SHARED_CONFIG_PATH")
        {
            let trimmed = custom_path.trim().to_string();
            if !trimmed.is_empty() {
                if !std::path::Path::new(&trimmed).exists() {
                    return Err(
                        format!("Explicit SHARED_CONFIG_PATH '{}' does not exist", trimmed).into(),
                    );
                }
                found_path = Some(trimmed);
            }
        }
        if let Some(ref conf_path) = ac.cli_args.conf
            && !conf_path.trim().is_empty()
            && !std::path::Path::new(conf_path).exists()
        {
            return Err(format!("Explicit --conf file '{}' does not exist", conf_path).into());
        }
        if found_path.is_none() {
            for path in &candidates {
                if path.exists() {
                    found_path = Some(path.to_string_lossy().to_string());
                    break;
                }
            }
        }

        // Phase 1/2: Initialize Bridge Layer first; fall back to native file load only when allowed
        let explicit_ffi_configured = std::env::var("LIBDISTCONF_PATH")
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false);
        let ffi_lib = if explicit_mode == Some(ConfigMode::LocalOnly) {
            None
        } else {
            crate::config::ffi::get_lib()
        };
        let mut ffi_init_err = String::new();
        if let Some(lib) = ffi_lib {
            let profile_c = CString::new(actual_profile.clone()).unwrap();
            let handle = (lib.dist_conf_new)(profile_c.as_ptr());
            if handle != 0 {
                ac._handle = Some(handle);
                ac.logger.info(&format!("libdistconf session initialized (handle: {})", handle));
                ac.sync_from_bridge();
            } else {
                unsafe {
                    let err_ptr = (lib.dist_conf_get_last_error)();
                    if !err_ptr.is_null() {
                        let detail = CStr::from_ptr(err_ptr).to_string_lossy().trim().to_string();
                        if !detail.is_empty() {
                            ffi_init_err = detail;
                        }
                    }
                }
            }
        }
        if ac._handle.is_none() {
            if explicit_mode == Some(ConfigMode::RemoteRequired) {
                let detail_suffix = if ffi_init_err.is_empty() {
                    String::new()
                } else {
                    format!(": {}", ffi_init_err)
                };
                return Err(format!(
                    "CONFIG_MODE=REMOTE_REQUIRED requires libdistconf and live config-server sync for profile '{}'{}",
                    actual_profile, detail_suffix
                )
                .into());
            }
            let allow_native = matches!(
                explicit_mode,
                Some(ConfigMode::LocalOnly) | Some(ConfigMode::RemoteOptional)
            );
            if should_fail_missing_ffi_bridge(
                &actual_profile,
                explicit_ffi_configured,
                ffi_lib.is_some(),
                allow_native,
            ) {
                let detail_suffix = if ffi_init_err.is_empty() {
                    String::new()
                } else {
                    format!(": {}", ffi_init_err)
                };
                return Err(format!(
                    "libdistconf FFI bridge initialization failed for profile '{}'{} (set CONFIG_MODE=REMOTE_OPTIONAL or CONFIG_MODE=LOCAL_ONLY for explicit offline diagnostics)",
                    actual_profile, detail_suffix
                )
                .into());
            }
            if matches!(actual_profile.as_str(), "production" | "staging") {
                ac.logger.warning(&format!(
                    "libdistconf FFI library unavailable; loading profile '{}' in local-YAML offline mode (remote config-server sync disabled)",
                    actual_profile
                ));
            }
            if let Some(path) = &found_path {
                ac.load_from_file(path)?;
            } else if ac.cli_args.conf.is_none() {
                return Err(format!("Config file not found for profile '{}'", actual_profile).into());
            }
        }

        // Phase 3: Override Layer (Ecosystem Parity)
        ac.logger.info("Applying Local File as Hard Override (Ecosystem Parity).");
        let conf_override = ac.cli_args.conf.clone();
        if let Some(conf_path) = conf_override {
            ac.apply_file_override(&conf_path, true)?;
        } else if let Some(path) = found_path {
            ac.apply_file_override(&path, false)?;
        } else {
            // Final fallback to profile.yaml in CWD if nothing found
            ac.apply_file_override(&format!("{}.yaml", actual_profile), false)?;
        }

        ac.apply_cli_overrides()?;
        
        // Synchronize name to common.name
        if let Some(name) = &ac.cli_args.name {
            let _ = ac.set_value("common.name", Value::String(name.clone()));
        }
        
        // If --key flag provided, set it as ENV override for the Private Key (decryption engine)
        if let Some(key) = &ac.cli_args.key {
            unsafe {
                std::env::set_var("BASTIEN_PRIVATE_KEY_PATH", key);
            }
        }

        ac.load_public_key();
        
        ac.validate_unique_ports()?;

        let resolved_mode = match explicit_mode {
            Some(m) => m,
            None => {
                let local_mode = ac
                    .get_local("config_mode")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if !local_mode.trim().is_empty() {
                    ConfigMode::parse(local_mode.trim())?
                } else if is_local_only_profile(&actual_profile) {
                    ConfigMode::LocalOnly
                } else {
                    ConfigMode::RemoteOptional
                }
            }
        };

        match resolved_mode {
            ConfigMode::LocalOnly => {
                ac.status = ConfigStatus {
                    ready: true,
                    mode: ConfigMode::LocalOnly,
                    remote_sync: RemoteSyncState::Disabled,
                    last_sync: String::new(),
                    source: "local_yaml".to_string(),
                };
            }
            ConfigMode::RemoteOptional => {
                let remote_ok = if let (Some(handle), Some(lib)) = (ac._handle, crate::config::ffi::get_lib())
                    && !is_local_only_profile(&actual_profile)
                {
                    (lib.dist_conf_sync)(handle) != 0
                } else {
                    false
                };
                if remote_ok {
                    ac.status = ConfigStatus {
                        ready: true,
                        mode: ConfigMode::RemoteOptional,
                        remote_sync: RemoteSyncState::Connected,
                        last_sync: chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
                        source: "distributed_config_remote".to_string(),
                    };
                } else {
                    ac.status = ConfigStatus {
                        ready: true,
                        mode: ConfigMode::RemoteOptional,
                        remote_sync: RemoteSyncState::Degraded,
                        last_sync: String::new(),
                        source: "local_yaml_degraded".to_string(),
                    };
                }
            }
            ConfigMode::RemoteRequired => {
                if is_local_only_profile(&actual_profile) {
                    return Err(format!(
                        "CONFIG_MODE=REMOTE_REQUIRED cannot operate on local-only profile '{}'",
                        actual_profile
                    )
                    .into());
                }
                let Some(handle) = ac._handle else {
                    return Err(format!(
                        "CONFIG_MODE=REMOTE_REQUIRED lacks active libdistconf session for profile '{}'",
                        actual_profile
                    )
                    .into());
                };
                let Some(lib) = crate::config::ffi::get_lib() else {
                    return Err("CONFIG_MODE=REMOTE_REQUIRED lacks libdistconf library".into());
                };
                if (lib.dist_conf_sync)(handle) == 0 {
                    return Err(format!(
                        "CONFIG_MODE=REMOTE_REQUIRED failed remote config-server synchronization for profile '{}'",
                        actual_profile
                    )
                    .into());
                }
                ac.status = ConfigStatus {
                    ready: true,
                    mode: ConfigMode::RemoteRequired,
                    remote_sync: RemoteSyncState::Connected,
                    last_sync: chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
                    source: "distributed_config_remote".to_string(),
                };
            }
        }

        Ok(ac)
    }

    fn load_public_key(&mut self) {
        let mut path = std::env::var("BASTIEN_PUBLIC_KEY_PATH").unwrap_or_default().trim().to_string();
        if path.is_empty() {
            let svc_name = self.get_service_name();
            if !svc_name.is_empty() {
                let pub_dir = std::env::var("BASTIEN_PUBLIC_KEYS_DIR")
                    .ok()
                    .map(|v| v.trim().to_string())
                    .filter(|v| !v.is_empty())
                    .unwrap_or_else(|| "/etc/bastien/pubkeys".to_string());
                let slug = svc_name.trim().to_lowercase().replace('_', "-");
                for ext in [".pub", ".pem"] {
                    let cand = format!("{}/{}{}", pub_dir.trim_end_matches('/'), slug, ext);
                    if std::path::Path::new(&cand).is_file() {
                        path = cand;
                        break;
                    }
                }
            }
        }
        if path.is_empty() {
            let is_prod = self.profile.eq_ignore_ascii_case("production")
                || std::env::var("APP_ENV")
                    .map(|v| v.trim().eq_ignore_ascii_case("production"))
                    .unwrap_or(false);
            path = "/etc/bastien/public.pem".to_string();
            if !std::path::Path::new(&path).exists() {
                if !is_prod && std::path::Path::new("./public.pem").exists() {
                    path = "./public.pem".to_string();
                } else {
                    return;
                }
            }
        }

        if let Ok(content) = fs::read_to_string(&path) {
            let _ = self.set_value("common.public_key", Value::String(content.trim().to_string()));
            self.logger.info(&format!("Public Key Loaded from {}", path));
        }
    }

    /// Explicitly decrypts a single ENC(...) ciphertext string.
    /// Uses the hardened distributed-config engine for cross-language consistency.
    pub fn decrypt_secret(&self, ciphertext: &str) -> Result<String, String> {
        Self::decrypt_secret_by_handle(self._handle, ciphertext)
    }

    pub(crate) fn decrypt_secret_by_handle(handle_opt: Option<usize>, ciphertext: &str) -> Result<String, String> {
        if !ciphertext.starts_with("ENC(") || !ciphertext.ends_with(")") {
            return Ok(ciphertext.to_string());
        }

        if let Some(handle) = handle_opt
            && let Some(lib) = crate::config::ffi::get_lib() {
                let cipher_c = CString::new(ciphertext).map_err(|e| e.to_string())?;
                let ptr = unsafe { (lib.dist_conf_decrypt)(handle, cipher_c.as_ptr()) };
                if !ptr.is_null() && let Some(decrypted) = unsafe { crate::config::ffi::to_rust_string(ptr as *mut c_char) } {
                    return Ok(decrypted);
                }

                let err_ptr = unsafe { (lib.dist_conf_get_last_error)() };
                if !err_ptr.is_null() {
                    let c_str = unsafe { CStr::from_ptr(err_ptr) };
                    return Err(c_str.to_string_lossy().into_owned());
                }
                return Err("Unknown decryption error".to_string());
        }

        Err("Decryption not available (no bridge)".to_string())
    }

    fn load_from_file(&mut self, filename: &str) -> Result<(), String> {
        if let Some(file_data) = self.read_and_expand_yaml(filename, true)? {
            deep_merge(&mut self.data, &file_data);
        }
        Ok(())
    }

    fn apply_file_override(&mut self, filename: &str, must_exist: bool) -> Result<(), String> {
        if std::path::Path::new(filename).exists() {
            let _ = self.read_and_expand_yaml(filename, must_exist)?;
        } else if must_exist {
            return Err(format!("Explicit override file '{}' does not exist", filename));
        }

        if let Some(handle) = self._handle
            && let Some(lib) = crate::config::ffi::get_lib() {
                let filename_c = CString::new(filename).unwrap();
                let ptr = (lib.dist_conf_apply_file_override)(handle, filename_c.as_ptr());
                if let Some(local_json) = unsafe { crate::config::ffi::to_rust_string(ptr) } {
                    if local_json != "{}" {
                        if let Ok(local_data) = serde_yml::from_str::<Value>(&local_json) {
                            if self.data.get("local").is_none() {
                                let _ = self.set_value("local", Value::Mapping(serde_yml::Mapping::new()));
                            }
                            if let Some(target_map) = self.data.get_mut("local").and_then(|v| v.as_mapping_mut())
                                && let Some(source_map) = local_data.as_mapping() {
                                    for (k, v) in source_map {
                                        target_map.insert(k.clone(), v.clone());
                                    }
                            }
                            self.logger.info(&format!("Standardized Local overrides merged via bridge: {}", filename));
                        }
                    }
                    self.sync_from_bridge(); // capture common/capabilities updates
                    return Ok(());
                }
        }

        // Native fallback if bridge is unavailable
        if let Some(file_data) = self.read_and_expand_yaml(filename, must_exist)? {
            if let Some(caps) = file_data.get("capabilities") {
                if self.data.get("capabilities").is_none() {
                    let _ = self.set_value("capabilities", Value::Mapping(serde_yml::Mapping::new()));
                }
                if let Some(target_map) = self.data.get_mut("capabilities").and_then(|v| v.as_mapping_mut())
                    && let Some(source_map) = caps.as_mapping() {
                        for (k, v) in source_map {
                            target_map.insert(k.clone(), v.clone());
                        }
                }
            }
            if let Some(priv_data) = file_data.get("local") {
                if self.data.get("local").is_none() {
                    let _ = self.set_value("local", Value::Mapping(serde_yml::Mapping::new()));
                }
                if let Some(target_map) = self.data.get_mut("local").and_then(|v| v.as_mapping_mut())
                    && let Some(source_map) = priv_data.as_mapping() {
                        for (k, v) in source_map {
                            target_map.insert(k.clone(), v.clone());
                        }
                }
            }
        }
        Ok(())
    }

    fn read_and_expand_yaml(&self, filename: &str, must_exist: bool) -> Result<Option<Value>, String> {
        let content = match fs::read_to_string(filename) {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !must_exist => return Ok(None),
            Err(e) => return Err(format!("Failed to read YAML file '{}': {}", filename, e)),
        };

        // Expand Environment Variables: ${VAR}, ${VAR:default}, or ${VAR:-default}
        static ENV_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        let re = ENV_RE.get_or_init(|| regex::Regex::new(r"\$\{([^}]+)\}").unwrap());
        let mut expanded = content.clone();

        for cap in re.captures_iter(&content) {
            let token = &cap[1];
            let parts: Vec<&str> = token.splitn(2, ':').collect();
            let var_name = parts[0];
            let default_val = parts.get(1).map(|v| v.strip_prefix('-').unwrap_or(v)).unwrap_or("");

            let final_val = std::env::var(var_name).unwrap_or_else(|_| default_val.to_string());
            expanded = expanded.replace(&cap[0], &final_val);
        }

        let parsed = serde_yml::from_str::<Value>(&expanded)
            .map_err(|e| format!("Failed to parse YAML file '{}': {}", filename, e))?;
        Ok(Some(parsed))
    }

    fn reapply_cli_mirror_overrides(&mut self) {
        if let Some(name) = self.cli_args.name.clone() {
            let _ = self.set_value("common.name", Value::String(name));
        }
        if let Some(target) = self.cli_override_target.clone() {
            for (field, val) in self.cli_cap_overrides.clone() {
                let _ = self.set_value(&format!("capabilities.{}.{}", target, field), Value::String(val));
            }
        }
    }

    fn apply_cli_overrides(&mut self) -> Result<(), String> {
        if let Some(name) = self.cli_args.name.clone() {
            let _ = self.set_value("common.name", Value::String(name));
        }

        let has_net_override = self.cli_args.host.is_some()
            || self.cli_args.port.is_some()
            || self.cli_args.grpc_host.is_some()
            || self.cli_args.grpc_port.is_some();
        if !has_net_override {
            return Ok(());
        }

        let target = self
            .cli_args
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                self.get_value("common.name")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
            .ok_or_else(|| {
                "CLI network overrides (--host/--port/--grpc_host/--grpc_port) require an explicit service name (--name or common.name)".to_string()
            })?;

        let mut updates = std::collections::HashMap::new();
        if let Some(host) = &self.cli_args.host {
            updates.insert("ip".to_string(), host.clone());
        }
        if let Some(p) = self.cli_args.port {
            updates.insert("port".to_string(), p.to_string());
        }
        if let Some(gh) = &self.cli_args.grpc_host {
            updates.insert("grpc_ip".to_string(), gh.clone());
        }
        if let Some(gp) = self.cli_args.grpc_port {
            updates.insert("grpc_port".to_string(), gp.to_string());
        }

        self.cli_override_target = Some(target.clone());
        self.cli_cap_overrides = updates.clone();
        self.reapply_cli_mirror_overrides();

        if let Some(handle) = self._handle
            && let Some(lib) = crate::config::ffi::get_lib()
        {
            for (field, val) in &updates {
                if let (Ok(caps_c), Ok(k_c), Ok(v_c)) = (
                    CString::new("capabilities"),
                    CString::new(format!("{}.{}", target, field)),
                    CString::new(val.as_str()),
                ) {
                    (lib.dist_conf_set)(handle, caps_c.as_ptr(), k_c.as_ptr(), v_c.as_ptr());
                }
                if let (Ok(tgt_c), Ok(f_c), Ok(v_c)) = (
                    CString::new(target.as_str()),
                    CString::new(field.as_str()),
                    CString::new(val.as_str()),
                ) {
                    (lib.dist_conf_set)(handle, tgt_c.as_ptr(), f_c.as_ptr(), v_c.as_ptr());
                }
            }
        }
        Ok(())
    }

    pub fn set_logger(&mut self, logger: Arc<dyn Logger>) {
        self.logger = ensure_safe_logger(Some(logger));
    }

    pub fn common(&self) -> &Value {
        self.data.get(Value::String("common".to_string())).unwrap_or(&Value::Null)
    }

    pub fn get_service_name(&self) -> String {
        self.common()
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("")
            .to_string()
    }

    pub fn get_version(&self) -> String {
        crate::version::get_version()
    }

    pub fn sync(&mut self) -> bool {
        if let Some(handle) = self._handle
            && let Some(lib) = crate::config::ffi::get_lib() {
                let res = (lib.dist_conf_sync)(handle);
                if res != 0 {
                    self.sync_from_bridge();
                    return true;
                }
        }
        false
    }

    pub fn get_public_ip(&self) -> String {
        self.common().get("public_ip").and_then(|v| v.as_str()).unwrap_or("").to_string()
    }

    pub fn get_local(&self, key: &str) -> Option<&Value> {
        self.get_value(&format!("local.{}", key))
    }

    /// Resolves service-private X.509 TLS/mTLS paths strictly from `local`.
    /// Precedence: `local.<service_key>.tls` (exact, then '-'/'_' normalized) -> `local.tls`.
    pub fn get_local_tls_config(&self, service_key: &str) -> LocalTLSConfig {
        let trimmed_key = service_key.trim();
        if !trimmed_key.is_empty() {
            let mut candidates = vec![format!("{}.tls", trimmed_key)];
            let under = trimmed_key.replace('-', "_");
            if under != trimmed_key {
                candidates.push(format!("{}.tls", under));
            }
            let dash = trimmed_key.replace('_', "-");
            if dash != trimmed_key {
                candidates.push(format!("{}.tls", dash));
            }

            for key in &candidates {
                let cfg = extract_local_tls_config(self.get_local(key));
                if !cfg.is_empty() {
                    return cfg;
                }
            }
        }

        extract_local_tls_config(self.get_local("tls"))
    }

    /// Resolves a capability block as JSON via CGO bridge or local YAML tree.
    pub fn get_capability(&self, capability: &str) -> Result<serde_json::Value, String> {
        if let Some(handle) = self._handle {
            return Self::get_capability_by_handle(handle, capability);
        }
        let val = self
            .get_value(&format!("capabilities.{}", capability))
            .ok_or_else(|| format!("capability {} not found", capability))?;
        let mut json_val = serde_json::to_value(val)
            .map_err(|e| format!("failed to serialize capability {}: {}", capability, e))?;
        let svc_name = self.get_service_name();
        if !svc_name.is_empty() && !self.is_own_capability(capability) {
            if let Some(obj) = json_val.as_object_mut() {
                if let Some(adv_ip) = obj.get("advertise_ip").and_then(|v| v.as_str()).map(|s| s.trim().to_string()) {
                    if Self::is_concrete_host(Some(adv_ip.as_str())) {
                        obj.insert("ip".to_string(), serde_json::Value::String(adv_ip.clone()));
                        for sub_key in ["grpc_ip", "rest_ip"] {
                            if let Some(existing) = obj.get(sub_key).and_then(|v| v.as_str()) {
                                let trimmed = existing.trim();
                                if trimmed == "0.0.0.0" || trimmed == "::" {
                                    obj.insert(sub_key.to_string(), serde_json::Value::String(adv_ip.clone()));
                                }
                            }
                        }
                    }
                }
                if let Some(adv_grpc) = obj.get("advertise_grpc_ip").and_then(|v| v.as_str()).map(|s| s.trim().to_string()) {
                    if Self::is_concrete_host(Some(adv_grpc.as_str())) {
                        obj.insert("grpc_ip".to_string(), serde_json::Value::String(adv_grpc));
                    }
                }
                if let Some(adv_rest) = obj.get("advertise_rest_ip").and_then(|v| v.as_str()).map(|s| s.trim().to_string()) {
                    if Self::is_concrete_host(Some(adv_rest.as_str())) {
                        obj.insert("rest_ip".to_string(), serde_json::Value::String(adv_rest));
                    }
                }
            }
        }
        Ok(json_val)
    }

    #[cfg(feature = "teleremote")]
    pub(crate) fn bridge_handle(&self) -> Option<usize> {
        self._handle
    }

    pub(crate) fn get_capability_by_handle(handle: usize, capability: &str) -> Result<serde_json::Value, String> {
        let lib = crate::config::ffi::get_lib()
            .ok_or_else(|| "distconf bridge not available".to_string())?;
        let cap_c = CString::new(capability).map_err(|e| e.to_string())?;
        let ptr = (lib.dist_conf_get_capability)(handle, cap_c.as_ptr());
        let json_str = unsafe { crate::config::ffi::to_rust_string(ptr) }
            .ok_or_else(|| Self::get_bridge_error(lib, &format!("capability {} not found", capability)))?;
        serde_json::from_str(&json_str)
            .map_err(|e| format!("failed to parse capability {} JSON: {}", capability, e))
    }

    /// Unmarshals the 'local' (local) configuration section into a target type.
    /// Parity with Go's UnmarshalLocal.
    pub fn unmarshal_local<T: serde::de::DeserializeOwned>(&self) -> Result<T, String> {
        let priv_val = self.data.get(Value::String("local".to_string()))
            .ok_or_else(|| "No local configuration found".to_string())?;
        serde_yml::from_value(priv_val.clone()).map_err(|e| e.to_string())
    }

    fn get_bridge_error(lib: &crate::config::ffi::DistConfLib, default_msg: &str) -> String {
        let err_ptr = unsafe { (lib.dist_conf_get_last_error)() };
        if !err_ptr.is_null() {
            let c_str = unsafe { CStr::from_ptr(err_ptr) };
            let msg = c_str.to_string_lossy().into_owned();
            if !msg.is_empty() {
                return msg;
            }
        }
        default_msg.to_string()
    }

    fn resolve_cli_override_addr(&self, capability: &str, host_key: &str, port_key: &str) -> Option<Result<String, String>> {
        let target = self.cli_override_target.as_deref()?;
        if capability != target {
            return None;
        }
        if !self.cli_cap_overrides.contains_key(host_key) && !self.cli_cap_overrides.contains_key(port_key) {
            return None;
        }
        Some(self.get_addr(capability, host_key, port_key))
    }

    pub fn get_listen_addr(&self, capability: &str) -> Result<String, String> {
        if let Some(res) = self.resolve_cli_override_addr(capability, "ip", "port") {
            return res;
        }
        if let Some(handle) = self._handle
            && let Some(lib) = crate::config::ffi::get_lib() {
                let cap_c = CString::new(capability).map_err(|e| e.to_string())?;
                let ptr = (lib.dist_conf_get_address)(handle, cap_c.as_ptr());
                return unsafe { crate::config::ffi::to_rust_string(ptr) }
                    .ok_or_else(|| Self::get_bridge_error(lib, &format!("capability {} not found", capability)));
        }
        self.get_addr(capability, "ip", "port")
    }

    pub fn get_grpc_listen_addr(&self, capability: &str) -> Result<String, String> {
        if let Some(res) = self.resolve_cli_override_addr(capability, "grpc_ip", "grpc_port") {
            return res;
        }
        if let Some(handle) = self._handle
            && let Some(lib) = crate::config::ffi::get_lib() {
                let cap_c = CString::new(capability).map_err(|e| e.to_string())?;
                let ptr = (lib.dist_conf_get_grpc_address)(handle, cap_c.as_ptr());
                return unsafe { crate::config::ffi::to_rust_string(ptr) }
                    .ok_or_else(|| Self::get_bridge_error(lib, &format!("gRPC capability {} not found", capability)));
        }
        self.get_addr(capability, "grpc_ip", "grpc_port")
    }

    /// Resolves the REST Management address for a capability.
    pub fn get_rest_addr(&self, capability: &str) -> Result<String, String> {
        if let Some(handle) = self._handle
            && let Some(lib) = crate::config::ffi::get_lib() {
                let cap_c = CString::new(capability).map_err(|e| e.to_string())?;
                let ptr = (lib.dist_conf_get_rest_address)(handle, cap_c.as_ptr());
                return unsafe { crate::config::ffi::to_rust_string(ptr) }
                    .ok_or_else(|| Self::get_bridge_error(lib, &format!("REST capability {} not found", capability)));
        }
        self.get_addr(capability, "rest_ip", "rest_port")
    }

    fn is_own_capability(&self, capability: &str) -> bool {
        let svc = self.get_service_name();
        if svc.is_empty() {
            return false;
        }
        let norm_svc = svc.trim().to_lowercase().replace('-', "_");
        let norm_cap = capability.trim().to_lowercase().replace('-', "_");
        norm_svc == norm_cap
    }

    fn is_concrete_host(val: Option<&str>) -> bool {
        match val {
            Some(s) => {
                let t = s.trim();
                !t.is_empty() && !t.contains("${")
            }
            None => false,
        }
    }

    fn get_addr(&self, capability: &str, host_key: &str, port_key: &str) -> Result<String, String> {
        let cap_path = format!("capabilities.{}", capability);
        let cap = self.get_value(&cap_path).ok_or_else(|| format!("capability {} not found", capability))?;

        let read_host = |key: &str| -> Option<&str> {
            cap.get(key).and_then(|v| v.as_str()).map(|s| s.trim()).filter(|s| !s.is_empty())
        };

        let host_opt: Option<&str> = if self.is_own_capability(capability) {
            let bind_key = format!("bind_{}", host_key);
            if let Some(v) = read_host(&bind_key).filter(|v| Self::is_concrete_host(Some(*v))) {
                Some(v)
            } else if host_key != "ip" && !Self::is_concrete_host(read_host(host_key)) {
                read_host("bind_ip").filter(|v| Self::is_concrete_host(Some(*v)))
            } else {
                None
            }
        } else {
            let adv_key = format!("advertise_{}", host_key);
            if let Some(v) = read_host(&adv_key).filter(|v| Self::is_concrete_host(Some(*v))) {
                Some(v)
            } else if host_key == "ip" {
                read_host("advertise_ip").filter(|v| Self::is_concrete_host(Some(*v)))
            } else {
                let direct = read_host(host_key);
                let direct_is_wildcard = matches!(direct, Some("0.0.0.0") | Some("::"));
                if !Self::is_concrete_host(direct) || direct_is_wildcard {
                    read_host("advertise_ip").filter(|v| Self::is_concrete_host(Some(*v)))
                } else {
                    None
                }
            }
        };

        let host = host_opt
            .or_else(|| read_host(host_key))
            .or_else(|| if host_key != "ip" { read_host("ip") } else { None })
            .ok_or_else(|| format!("host key {} (or 'ip') missing in capability {}", host_key, capability))?;
        let port = match cap.get(port_key) {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            _ => return Err(format!("port key {} missing or invalid in capability {}", port_key, capability)),
        };
        Ok(format!("{}:{}", host, port))
    }

    pub fn deep_merge(dst: &mut Value, src: &Value) {
        deep_merge(dst, src);
    }

    fn set_value(&mut self, path: &str, value: Value) -> Result<(), Box<dyn std::error::Error>> {
        let mut current = &mut self.data;
        let parts: Vec<&str> = path.split('.').collect();
        for part in parts.iter().take(parts.len() - 1) {
            let key = Value::String(part.to_string());
            if !current.is_mapping() {
                *current = Value::Mapping(serde_yml::Mapping::new());
            }
            
            let map = current.as_mapping_mut().unwrap();
            if !map.contains_key(&key) {
                map.insert(key.clone(), Value::Mapping(serde_yml::Mapping::new()));
            }
            current = map.get_mut(&key).unwrap();
        }
        
        if let Some(map) = current.as_mapping_mut() {
            map.insert(Value::String(parts.last().unwrap().to_string()), value);
        } else {
            *current = Value::Mapping(serde_yml::Mapping::new());
            current.as_mapping_mut().unwrap().insert(Value::String(parts.last().unwrap().to_string()), value);
        }
        Ok(())
    }

    pub fn get_value(&self, path: &str) -> Option<&Value> {
        let parts: Vec<&str> = path.split('.').collect();
        let mut current = &self.data;
        for part in parts {
            if let Some(map) = current.as_mapping() {
                current = map.get(Value::String(part.to_string()))?;
            } else {
                return None;
            }
        }
        Some(current)
    }

    fn sync_from_bridge(&mut self) {
        if let Some(handle) = self._handle
            && let Some(lib) = crate::config::ffi::get_lib()
        {
            let ptr = (lib.dist_conf_get_full_config)(handle);
            if let Some(json_str) = unsafe { crate::config::ffi::to_rust_string(ptr) }
                && let Ok(val) = serde_json::from_str::<serde_json::Value>(&json_str)
                && let Ok(mut yml_val) = serde_yml::from_str::<Value>(&val.to_string())
            {
                let preserved_local = self.data.get("local").cloned();
                if let Some(local_v) = preserved_local
                    && let Some(root_map) = yml_val.as_mapping_mut()
                {
                    let local_key = Value::String("local".to_string());
                    if let Some(existing_local) = root_map.get_mut(&local_key) {
                        deep_merge(existing_local, &local_v);
                    } else {
                        root_map.insert(local_key, local_v);
                    }
                }
                self.data = yml_val;
                self.reapply_cli_mirror_overrides();
            }
        }
    }

    pub fn get_config(&self, section: &str, key: &str) -> Option<String> {
        if let Some(handle) = self._handle
            && let Some(lib) = crate::config::ffi::get_lib()
        {
            let section_c = CString::new(section).ok()?;
            let key_c = CString::new(key).ok()?;
            let ptr = (lib.dist_conf_get)(handle, section_c.as_ptr(), key_c.as_ptr());
            return unsafe { crate::config::ffi::to_rust_string(ptr) };
        }
        self.get_value(&format!("{}.{}", section, key))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
    }

    /// Explicit C ABI v1 lookup distinguishing missing key (`Ok(None)`) from FFI errors (`Err(...)`).
    pub fn lookup(&self, section: &str, key: &str) -> Result<Option<String>, String> {
        if let Some(handle) = self._handle
            && let Some(lib) = crate::config::ffi::get_lib()
        {
            let section_c = CString::new(section).map_err(|e| e.to_string())?;
            let key_c = CString::new(key).map_err(|e| e.to_string())?;
            let ptr = (lib.dist_conf_get)(handle, section_c.as_ptr(), key_c.as_ptr());
            if let Some(val) = unsafe { crate::config::ffi::to_rust_string(ptr) } {
                return Ok(Some(val));
            }
            if let Some(ref code_fn) = lib.dist_conf_get_last_error_code {
                let code = unsafe { code_fn() };
                if code == crate::config::ffi::DISTCONF_ERR_KEY_NOT_FOUND || code == 0 {
                    return Ok(None);
                }
                return Err(Self::get_bridge_error(
                    lib,
                    &format!("distconf lookup({}.{}) failed with code {}", section, key, code),
                ));
            }
            return Ok(None);
        }

        let path = if section.trim().is_empty() {
            key.to_string()
        } else {
            format!("{}.{}", section, key)
        };
        Ok(self.get_value(&path).map(|v| match v {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            other => serde_yml::to_string(other).unwrap_or_default().trim().to_string(),
        }))
    }

    pub fn on_live_conf_update<F>(&self, cb: F)
    where F: Fn(serde_json::Value) + Send + Sync + 'static {
        if let Some(handle) = self._handle
            && let Some(lib) = crate::config::ffi::get_lib() {
                extern "C" fn internal_cb(cb_handle: usize, json_ptr: *const std::os::raw::c_char) {
                    if !json_ptr.is_null() {
                        let json_str = unsafe { std::ffi::CStr::from_ptr(json_ptr).to_string_lossy() };
                        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&json_str)
                            && let Ok(guard) = get_live_cb().lock() {
                                for (registered_handle, cb) in guard.iter() {
                                    if *registered_handle == cb_handle {
                                        cb(val.clone());
                                    }
                                }
                        }
                    }
                }

                let should_register = {
                    let mut guard = get_live_cb().lock().unwrap();
                    let already_registered = guard.iter().any(|(h, _)| *h == handle);
                    guard.push((handle, Box::new(cb)));
                    !already_registered
                };

                if should_register {
                    (lib.dist_conf_on_live_conf_update)(handle, internal_cb);
                }
        }
    }

    pub fn on_registry_update<F>(&mut self, cb: F)
    where F: Fn(serde_json::Value) + Send + Sync + 'static {
        if let Some(handle) = self._handle
            && let Some(lib) = crate::config::ffi::get_lib() {
                extern "C" fn internal_reg_cb(cb_handle: usize, json_ptr: *const std::os::raw::c_char) {
                    if !json_ptr.is_null() {
                        let json_str = unsafe { std::ffi::CStr::from_ptr(json_ptr).to_string_lossy() };
                        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&json_str)
                            && let Ok(guard) = get_reg_cb().lock()
                        {
                            for (registered_handle, cb) in guard.iter() {
                                if *registered_handle == cb_handle {
                                    cb(val.clone());
                                }
                            }
                        }
                    }
                }

                let should_register = {
                    let mut guard = get_reg_cb().lock().unwrap();
                    let already_registered = guard.iter().any(|(h, _)| *h == handle);
                    guard.push((handle, Box::new(cb)));
                    !already_registered
                };

                if should_register {
                    (lib.dist_conf_on_registry_update)(handle, internal_reg_cb);
                }
        }
    }

    pub fn share_config(&self, payload: &serde_json::Value) -> bool {
        if let Some(handle) = self._handle
            && let Some(lib) = crate::config::ffi::get_lib() {
                let json_data = CString::new(payload.to_string()).unwrap();
                return (lib.dist_conf_share_config)(handle, json_data.as_ptr()) != 0;
        }
        false
    }

    pub fn validate_unique_ports(&self) -> Result<(), String> {
        validate_unique_ports_impl(self)
    }
}

impl Drop for AppConfig {
    fn drop(&mut self) {
        if let Some(handle) = self._handle {
            if let Ok(mut guard) = get_live_cb().lock() {
                guard.retain(|(h, _)| *h != handle);
            }
            if let Ok(mut guard) = get_reg_cb().lock() {
                guard.retain(|(h, _)| *h != handle);
            }
            if let Some(lib) = crate::config::ffi::get_lib() {
                (lib.dist_conf_close)(handle);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_MUTEX: Mutex<()> = Mutex::new(());

    #[test]
    fn test_config_deep_merge() {
        let mut dst = serde_yml::from_str::<Value>("a: 1\nb:\n  c: 2").unwrap();
        let src = serde_yml::from_str::<Value>("b:\n  d: 3\ne: 4").unwrap();
        AppConfig::deep_merge(&mut dst, &src);
        assert_eq!(dst.get("a").unwrap().as_u64().unwrap(), 1);
        assert_eq!(dst.get("e").unwrap().as_u64().unwrap(), 4);
        assert_eq!(dst.get("b").unwrap().get("c").unwrap().as_u64().unwrap(), 2);
        assert_eq!(dst.get("b").unwrap().get("d").unwrap().as_u64().unwrap(), 3);
    }

    #[test]
    fn test_decrypt_plaintext_passthrough() {
        // Without a bridge, non-ENC strings should pass through
        let ac = AppConfig {
            profile: "test".to_string(),
            data: Value::Mapping(serde_yml::Mapping::new()),
            cli_args: ToolboxArgs::default(),
            logger: ensure_safe_logger(None),
            status: ConfigStatus::default(),
            cli_override_target: None,
            cli_cap_overrides: std::collections::HashMap::new(),
            _handle: None,
            _live_cb: None,
            _reg_cb: None,
        };

        assert_eq!(ac.decrypt_secret("normal_pass").unwrap(), "normal_pass");
        assert_eq!(ac.decrypt_secret("").unwrap(), "");
        // Missing closing paren — not a valid ENC block, should pass through
        assert_eq!(ac.decrypt_secret("ENC(no-close").unwrap(), "ENC(no-close");
        // Not starting with ENC( — should pass through
        assert_eq!(ac.decrypt_secret("not-ENC(data)").unwrap(), "not-ENC(data)");
    }

    #[test]
    fn test_decrypt_enc_block_errors_without_bridge() {
        let ac = AppConfig {
            profile: "test".to_string(),
            data: Value::Mapping(serde_yml::Mapping::new()),
            cli_args: ToolboxArgs::default(),
            logger: ensure_safe_logger(None),
            status: ConfigStatus::default(),
            cli_override_target: None,
            cli_cap_overrides: std::collections::HashMap::new(),
            _handle: None,
            _live_cb: None,
            _reg_cb: None,
        };

        // Valid ENC() block but no bridge → must return Err
        let result = ac.decrypt_secret("ENC(dummy)");
        assert!(result.is_err());
    }

    #[test]
    fn test_get_local() {
        let yaml_str = "local:\n  local_setting: value_xyz\n  nested:\n    val: 123\n    key: nested_value";
        let data = serde_yml::from_str::<Value>(yaml_str).unwrap();

        let ac = AppConfig {
            profile: "test".to_string(),
            data,
            cli_args: ToolboxArgs::default(),
            logger: ensure_safe_logger(None),
            status: ConfigStatus::default(),
            cli_override_target: None,
            cli_cap_overrides: std::collections::HashMap::new(),
            _handle: None,
            _live_cb: None,
            _reg_cb: None,
        };

        assert_eq!(ac.get_local("local_setting").unwrap().as_str().unwrap(), "value_xyz");
        assert_eq!(ac.get_local("nested.val").unwrap().as_u64().unwrap(), 123);
        assert_eq!(ac.get_local("nested.key").unwrap().as_str().unwrap(), "nested_value");
        assert!(ac.get_local("missing").is_none());
    }

    #[test]
    fn test_unmarshal_local() -> Result<(), String> {
        let _lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join("rust_toolbox_unmarshal_local");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let yaml_path = dir.join("unmarshal.yaml");
        let yaml_str = "local:\n  local_setting: value_xyz\n  item_count: 5";
        std::fs::write(&yaml_path, yaml_str).map_err(|e| e.to_string())?;
        unsafe {
            std::env::set_var("CONFIG_PATH", &yaml_path);
        }

        #[derive(serde::Deserialize)]
        struct MyConfig {
            local_setting: String,
            item_count: u64,
        }

        let load_res = AppConfig::load_config("unmarshal", None);
        unsafe {
            std::env::remove_var("CONFIG_PATH");
        }
        let _ = std::fs::remove_file(&yaml_path);

        let ac = load_res.map_err(|e| e.to_string())?;
        let cfg: MyConfig = ac.unmarshal_local()?;

        assert_eq!(cfg.local_setting, "value_xyz");
        assert_eq!(cfg.item_count, 5);
        Ok(())
    }

    #[test]
    fn test_get_local_empty() {
        let data = serde_yml::from_str::<Value>("common:\n  name: test").unwrap();

        let ac = AppConfig {
            profile: "test".to_string(),
            data,
            cli_args: ToolboxArgs::default(),
            logger: ensure_safe_logger(None),
            status: ConfigStatus::default(),
            cli_override_target: None,
            cli_cap_overrides: std::collections::HashMap::new(),
            _handle: None,
            _live_cb: None,
            _reg_cb: None,
        };

        assert!(ac.get_local("anything").is_none());
    }

    #[test]
    fn test_address_resolution() {
        let yaml_str = "capabilities:\n  svc:\n    ip: 1.2.3.4\n    port: '8080'\n    grpc_ip: 1.2.3.5\n    grpc_port: '8081'\n    rest_ip: 1.2.3.6\n    rest_port: '8082'\n  fallback:\n    ip: 1.2.3.7\n    port: '9090'\n    grpc_port: '9091'\n    rest_port: '9092'";
        let data = serde_yml::from_str::<Value>(yaml_str).unwrap();

        let ac = AppConfig {
            profile: "test".to_string(),
            data,
            cli_args: ToolboxArgs::default(),
            logger: ensure_safe_logger(None),
            status: ConfigStatus::default(),
            cli_override_target: None,
            cli_cap_overrides: std::collections::HashMap::new(),
            _handle: None,
            _live_cb: None,
            _reg_cb: None,
        };

        assert_eq!(ac.get_listen_addr("svc").unwrap(), "1.2.3.4:8080");
        assert_eq!(ac.get_grpc_listen_addr("svc").unwrap(), "1.2.3.5:8081");
        assert_eq!(ac.get_rest_addr("svc").unwrap(), "1.2.3.6:8082");

        // Fallback to ip
        assert_eq!(ac.get_listen_addr("fallback").unwrap(), "1.2.3.7:9090");
        assert_eq!(ac.get_grpc_listen_addr("fallback").unwrap(), "1.2.3.7:9091");
        assert_eq!(ac.get_rest_addr("fallback").unwrap(), "1.2.3.7:9092");
    }

    #[test]
    fn test_grpc_missing_returns_error() {
        let yaml_str = "capabilities:\n  svc:\n    ip: 1.2.3.4\n    port: '8080'";
        let data = serde_yml::from_str::<Value>(yaml_str).unwrap();

        let ac = AppConfig {
            profile: "test".to_string(),
            data,
            cli_args: ToolboxArgs::default(),
            logger: ensure_safe_logger(None),
            status: ConfigStatus::default(),
            cli_override_target: None,
            cli_cap_overrides: std::collections::HashMap::new(),
            _handle: None,
            _live_cb: None,
            _reg_cb: None,
        };

        // No grpc_ip/grpc_port → must return error (no port+1 fallback)
        assert!(ac.get_grpc_listen_addr("svc").is_err());
    }

    #[test]
    fn test_set_logger() {
        let mut ac = AppConfig {
            profile: "test".to_string(),
            data: Value::Mapping(serde_yml::Mapping::new()),
            cli_args: ToolboxArgs::default(),
            logger: ensure_safe_logger(None),
            status: ConfigStatus::default(),
            cli_override_target: None,
            cli_cap_overrides: std::collections::HashMap::new(),
            _handle: None,
            _live_cb: None,
            _reg_cb: None,
        };

        let new_logger = ensure_safe_logger(None);
        ac.set_logger(new_logger);
        // Should not panic — logger is wrapped safely
    }

    #[test]
    fn test_cli_override_targets_single_capability() {
        let yaml_str = "common:\n  name: my-svc\ncapabilities:\n  my-svc:\n    ip: '0.0.0.0'\n    port: '9000'\n  other-svc:\n    ip: '0.0.0.0'\n    port: '9001'";
        let data = serde_yml::from_str::<Value>(yaml_str).unwrap();

        let mut ac = AppConfig {
            profile: "test".to_string(),
            data,
            cli_args: ToolboxArgs {
                name: Some("my-svc".to_string()),
                host: Some("10.0.0.1".to_string()),
                port: Some(5555),
                ..Default::default()
            },
            logger: ensure_safe_logger(None),
            status: ConfigStatus::default(),
            cli_override_target: None,
            cli_cap_overrides: std::collections::HashMap::new(),
            _handle: None,
            _live_cb: None,
            _reg_cb: None,
        };

        ac.apply_cli_overrides().expect("CLI override with explicit name must succeed");

        // Target capability (my-svc) should be overridden
        assert_eq!(ac.get_listen_addr("my-svc").unwrap(), "10.0.0.1:5555");
        // Other capability should NOT be affected
        assert_eq!(ac.get_listen_addr("other-svc").unwrap(), "0.0.0.0:9001");
    }

    #[test]
    fn test_load_config_from_file() {
        let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join("rust_toolbox_test");
        let _ = std::fs::create_dir_all(&dir);
        let yaml_str = "common:\n  name: file-test\ncapabilities:\n  svc:\n    ip: 5.6.7.8\n    port: '3000'\n    grpc_ip: 5.6.7.8\n    grpc_port: '3001'";
        let config_path = dir.join("file-test.yaml");
        std::fs::write(&config_path, yaml_str).unwrap();

        let old_dir = std::env::current_dir().unwrap();
        std::env::set_current_dir(&dir).unwrap();

        let result = load_config("file-test");
        std::env::set_current_dir(&old_dir).unwrap();
        let _ = std::fs::remove_file(&config_path);

        // If bridge is unavailable, falls back to file loading
        let ac = result.unwrap();
        assert_eq!(ac.profile, "file-test");
        assert_eq!(ac.get_listen_addr("svc").unwrap(), "5.6.7.8:3000");
        assert_eq!(ac.get_grpc_listen_addr("svc").unwrap(), "5.6.7.8:3001");
    }

    #[test]
    fn test_missing_file_returns_error() {
        let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join("rust_toolbox_missing");
        let _ = std::fs::create_dir_all(&dir);
        let old_dir = std::env::current_dir().unwrap();
        std::env::set_current_dir(&dir).unwrap();

        let result = load_config("nonexistent-profile");
        std::env::set_current_dir(&old_dir).unwrap();

        assert!(result.is_err(), "Missing profile without bridge must fail fast");
    }

    #[test]
    fn test_explicit_missing_config_path_and_malformed_yaml_fail_fast() {
        let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join("rust_toolbox_fail_fast");
        let _ = std::fs::create_dir_all(&dir);

        unsafe {
            std::env::set_var("CONFIG_PATH", dir.join("definitely_missing.yaml"));
        }
        let missing_res = load_config("standalone");
        unsafe {
            std::env::remove_var("CONFIG_PATH");
        }
        assert!(missing_res.is_err(), "Non-existent CONFIG_PATH must fail fast");

        let bad_yaml = dir.join("bad.yaml");
        std::fs::write(&bad_yaml, "capabilities:\n  svc:\n    ip: [unterminated").unwrap();
        unsafe {
            std::env::set_var("CONFIG_PATH", &bad_yaml);
        }
        let malformed_res = load_config("standalone");
        unsafe {
            std::env::remove_var("CONFIG_PATH");
        }
        let _ = std::fs::remove_file(&bad_yaml);
        assert!(malformed_res.is_err(), "Malformed YAML must fail fast");
    }

    #[test]
    fn test_port_validation_rejects_non_numeric_and_out_of_range() {
        let bad_alpha = "capabilities:\n  svc:\n    ip: '127.0.0.1'\n    port: 'not-a-port'";
        let ac_alpha = AppConfig::from_value(serde_yml::from_str::<Value>(bad_alpha).unwrap());
        assert!(ac_alpha.validate_unique_ports().is_err());

        let bad_range = "capabilities:\n  svc:\n    ip: '127.0.0.1'\n    port: '70000'";
        let ac_range = AppConfig::from_value(serde_yml::from_str::<Value>(bad_range).unwrap());
        assert!(ac_range.validate_unique_ports().is_err());
    }

    #[test]
    fn test_env_expansion() {
        let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let yaml_str = "local:\n  host: \"${TEST_HOST:localhost}\"\n  port: \"${TEST_PORT:8080}\"\n  ls_port: \"${LS_PORT:-9020}\"";
        let dir = std::env::temp_dir().join("rust_toolbox_env");
        let _ = std::fs::create_dir_all(&dir);
        let config_path = dir.join("env-test.yaml");
        std::fs::write(&config_path, yaml_str).unwrap();

        unsafe {
            std::env::set_var("TEST_HOST", "127.0.0.5");
            std::env::remove_var("TEST_PORT");
            std::env::remove_var("LS_PORT");
        }

        let old_dir = std::env::current_dir().unwrap();
        std::env::set_current_dir(&dir).unwrap();

        let ac = load_config("env-test").unwrap();
        std::env::set_current_dir(&old_dir).unwrap();
        let _ = std::fs::remove_file(&config_path);

        assert_eq!(ac.get_local("host").unwrap().as_str().unwrap(), "127.0.0.5");
        assert_eq!(ac.get_local("port").unwrap().as_str().unwrap(), "8080");
        assert_eq!(ac.get_local("ls_port").unwrap().as_str().unwrap(), "9020");
    }

    #[test]
    fn test_get_local_tls_config_precedence_and_normalization() {
        let yaml_str = r#"
capabilities:
  tele_remote:
    tls:
      cert_file: "/wrong/cap.crt"
      key_file: "/wrong/cap.key"
      ca_file: "/wrong/cap-ca.crt"
local:
  tls:
    cert_file: " /etc/tls/default.crt "
    key_file: " /etc/tls/default.key "
    ca_file: " /etc/tls/default-ca.crt "
  tele_remote:
    tls:
      cert_file: " /etc/tls/tr.crt "
      key_file: " /etc/tls/tr.key "
      ca_file: " /etc/tls/tr-ca.crt "
      verify_client: "false"
  custom-svc:
    tls:
      cert_file: "/etc/tls/custom.crt"
      key_file: "/etc/tls/custom.key"
      ca_file: "/etc/tls/custom-ca.crt"
      verify_client: true
"#;
        let data = serde_yml::from_str::<Value>(yaml_str).unwrap();
        let ac = AppConfig::from_value(data);

        // Exact match + dash-to-underscore normalization
        let tr_from_dash = ac.get_local_tls_config("tele-remote");
        assert_eq!(tr_from_dash.cert_file, "/etc/tls/tr.crt");
        assert_eq!(tr_from_dash.key_file, "/etc/tls/tr.key");
        assert_eq!(tr_from_dash.ca_file, "/etc/tls/tr-ca.crt");
        assert_eq!(tr_from_dash.verify_client, Some(false));
        assert!(!tr_from_dash.should_verify_client());

        // Underscore-to-dash normalization
        let custom_from_under = ac.get_local_tls_config("custom_svc");
        assert_eq!(custom_from_under.cert_file, "/etc/tls/custom.crt");
        assert_eq!(custom_from_under.verify_client, Some(true));
        assert!(custom_from_under.should_verify_client());

        // Fallback to local.tls (never reads capabilities)
        let fallback = ac.get_local_tls_config("unknown_service");
        assert_eq!(fallback.cert_file, "/etc/tls/default.crt");
        assert_eq!(fallback.key_file, "/etc/tls/default.key");
        assert_eq!(fallback.ca_file, "/etc/tls/default-ca.crt");
        assert_eq!(fallback.verify_client, None);
        assert!(fallback.should_verify_client());

        // Ignores capabilities entirely when local is empty
        let cap_only_yaml = r#"
capabilities:
  tele_remote:
    tls:
      cert_file: "/wrong/cap.crt"
      key_file: "/wrong/cap.key"
      ca_file: "/wrong/cap-ca.crt"
"#;
        let cap_only = AppConfig::from_value(serde_yml::from_str::<Value>(cap_only_yaml).unwrap());
        let empty = cap_only.get_local_tls_config("tele_remote");
        assert!(empty.is_empty());
        assert!(!empty.should_verify_client());
    }

    #[test]
    fn test_split_bind_and_advertise_host_discovery() {
        let own_yaml = r#"
common:
  name: notif-server
capabilities:
  notif_server:
    ip: "0.0.0.0"
    bind_ip: "0.0.0.0"
    advertise_ip: "100.64.0.22"
    port: "1026"
    grpc_port: "1027"
    rest_port: "1029"
"#;
        let own_ac = AppConfig::from_value(serde_yml::from_str::<Value>(own_yaml).unwrap());
        assert_eq!(own_ac.get_listen_addr("notif_server").unwrap(), "0.0.0.0:1026");
        assert_eq!(own_ac.get_grpc_listen_addr("notif_server").unwrap(), "0.0.0.0:1027");
        assert_eq!(own_ac.get_rest_addr("notif_server").unwrap(), "0.0.0.0:1029");

        let peer_yaml = r#"
common:
  name: log-server
capabilities:
  notif_server:
    ip: "0.0.0.0"
    bind_ip: "0.0.0.0"
    advertise_ip: "100.64.0.22"
    port: "1026"
    grpc_port: "1027"
    rest_port: "1029"
"#;
        let peer_ac = AppConfig::from_value(serde_yml::from_str::<Value>(peer_yaml).unwrap());
        assert_eq!(peer_ac.get_listen_addr("notif_server").unwrap(), "100.64.0.22:1026");
        assert_eq!(peer_ac.get_grpc_listen_addr("notif_server").unwrap(), "100.64.0.22:1027");
        assert_eq!(peer_ac.get_rest_addr("notif_server").unwrap(), "100.64.0.22:1029");
        let cap_json = peer_ac.get_capability("notif_server").unwrap();
        assert_eq!(cap_json["ip"].as_str().unwrap(), "100.64.0.22");
    }

    #[test]
    fn test_should_fail_missing_ffi_bridge_policy() {
        // Pure-Rust deployments without packaged libdistconf (e.g. musl log-server, Zone-1 CI)
        assert!(!should_fail_missing_ffi_bridge("production", false, false, false));
        assert!(!should_fail_missing_ffi_bridge("staging", false, false, false));

        // Explicit/configured FFI or loaded FFI that failed init must fail fast in prod/staging
        assert!(should_fail_missing_ffi_bridge("production", true, false, false));
        assert!(should_fail_missing_ffi_bridge("staging", false, true, false));

        // Explicit diagnostic override allows native fallback
        assert!(!should_fail_missing_ffi_bridge("production", true, true, true));

        // Non-production profiles allow native fallback
        assert!(!should_fail_missing_ffi_bridge("standalone", true, true, false));
        assert!(!should_fail_missing_ffi_bridge("test", true, true, false));
    }
}
