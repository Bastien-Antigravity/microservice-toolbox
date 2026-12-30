//! ESSENTIAL PROCESS:
//! Publishes validated ServiceSpec payloads to web-interface over HTTP
//! (/api/v1/register) with bounded timeouts, exponential backoff plus jitter,
//! periodic 30-second re-registration heartbeats, and LifecycleManager shutdown hooks.
//!
//! FAILURE POLICY:
//! Fail-Fast on missing web_interface capability or invalid ServiceSpec metadata;
//! Retry-Backoff (500ms -> 30s with jitter) on transient transport errors.
//!
//! DATA FLOW:
//! 1. AppConfig + capability + ServiceSpec -> Synchronous validation via build_spec_from_config
//! 2. JSON payload -> POST /api/v1/register over bounded TcpStream (3s connect / 3s read)
//! 3. Accepted HTTP 200/201 -> 30s heartbeat loop terminated cleanly via AtomicBool stop_flag
//!
//! KEY PARAMETERS:
//! - app_config: Active AppConfig resolving web_interface listen address.
//! - logger: Optional Universal Logger for registration and retry telemetry.
//! - lm: Optional LifecycleManager registering graceful background cancellation.

use crate::config::loader::AppConfig;
use crate::spec::builder::build_spec_from_config;
use crate::spec::models::ServiceSpec;
use crate::utils::logger::Logger;
use rand::Rng;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

//-----------------------------------------------------------------------------------------------
fn delay_with_jitter(delay: Duration, max_delay: Duration) -> Duration {
    let half_ms = (delay.as_millis() as u64) / 2;
    if half_ms == 0 {
        return std::cmp::min(delay, max_delay);
    }
    let jitter_ms = rand::thread_rng().gen_range(0..=half_ms);
    std::cmp::min(delay + Duration::from_millis(jitter_ms), max_delay)
}

//-----------------------------------------------------------------------------------------------
fn resolve_spec_m2m_token(app_config: &AppConfig, capability: &str) -> Option<String> {
    let raw = if !capability.trim().is_empty() {
        app_config
            .get_value(&format!("local.{}.m2m_token", capability.trim()))
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    } else {
        None
    }
    .or_else(|| {
        app_config
            .get_value("local.m2m_token")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    })
    .or_else(|| {
        std::env::var("BASTIEN_M2M_TOKEN")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    })?;

    if raw.starts_with("${") {
        return None;
    }
    if raw.starts_with("ENC(") && raw.ends_with(')') {
        return app_config.decrypt_secret(&raw).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    }
    Some(raw)
}

//-----------------------------------------------------------------------------------------------
async fn send_register_post(web_addr: &str, payload: &str, m2m_token: Option<&str>) -> Result<bool, std::io::Error> {
    let auth_header = match m2m_token {
        Some(tok) if !tok.is_empty() => format!("Authorization: Bearer {}\r\n", tok),
        _ => String::new(),
    };
    let request = format!(
        "POST /api/v1/register HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\n{}Content-Length: {}\r\nConnection: close\r\n\r\n{}",
        web_addr,
        auth_header,
        payload.len(),
        payload
    );

    let mut stream = tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(web_addr))
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "connect timeout"))??;
    stream.write_all(request.as_bytes()).await?;
    let mut resp = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(3), stream.read_to_end(&mut resp)).await;
    let resp_str = String::from_utf8_lossy(&resp);
    Ok(resp_str.contains(" 200 ") || resp_str.contains(" 201 "))
}

//-----------------------------------------------------------------------------------------------
/// Synchronously publishes a service specification to web-interface.
/// FAIL-FAST: Returns error immediately if web_interface or specification validation fails.
pub async fn publish_service_spec_sync(
    app_config: &AppConfig,
    logger: Option<Arc<dyn Logger>>,
    capability: &str,
    base: ServiceSpec,
) -> Result<(), Box<dyn std::error::Error>> {
    let web_addr = match app_config.get_listen_addr("web_interface") {
        Ok(addr) if !addr.trim().is_empty() => addr,
        Ok(_) => {
            if let Some(l) = &logger {
                l.critical("spec: capability 'web_interface' resolved to empty address (FAIL-FAST)");
            }
            return Err("spec: capability 'web_interface' resolved to empty address (FAIL-FAST)".into());
        }
        Err(e) => {
            if let Some(l) = &logger {
                l.critical(&format!("spec: capability 'web_interface' is unresolvable: {} (FAIL-FAST)", e));
            }
            return Err(format!("spec: capability 'web_interface' is unresolvable: {} (FAIL-FAST)", e).into());
        }
    };

    let spec = build_spec_from_config(app_config, capability, base)?;
    let payload = serde_json::to_string(&spec)?;
    let m2m_token = resolve_spec_m2m_token(app_config, capability);

    let mut delay = Duration::from_millis(500);
    let max_delay = Duration::from_secs(30);

    loop {
        match send_register_post(&web_addr, &payload, m2m_token.as_deref()).await {
            Ok(true) => {
                if let Some(l) = &logger {
                    l.info(&format!("spec: Successfully published '{}' to {}", spec.name, web_addr));
                }
                return Ok(());
            }
            Ok(false) => {
                if let Some(l) = &logger {
                    l.warning(&format!("spec: Registration for '{}' was not accepted cleanly. Retrying...", spec.name));
                }
            }
            Err(e) => {
                if let Some(l) = &logger {
                    l.debug(&format!("spec: Waiting for web-interface at {} ({}). Retrying in {:?}...", web_addr, e, delay));
                }
            }
        }

        tokio::time::sleep(delay_with_jitter(delay, max_delay)).await;
        delay = std::cmp::min(delay * 2, max_delay);
    }
}

//-----------------------------------------------------------------------------------------------
/// Spawns a background task to publish service specification to web-interface.
/// FAIL-FAST: Validates web_interface reachability and specification synchronously before spawning.
pub fn publish_service_spec(
    app_config: &AppConfig,
    logger: Option<Arc<dyn Logger>>,
    capability: &str,
    base: ServiceSpec,
) -> Result<(), Box<dyn std::error::Error>> {
    publish_service_spec_internal(app_config, logger, capability, base, None)
}

//-----------------------------------------------------------------------------------------------
fn publish_service_spec_internal(
    app_config: &AppConfig,
    logger: Option<Arc<dyn Logger>>,
    capability: &str,
    base: ServiceSpec,
    stop_flag: Option<Arc<std::sync::atomic::AtomicBool>>,
) -> Result<(), Box<dyn std::error::Error>> {
    // 1. Validate fail-fast condition on web_interface immediately
    let web_addr = match app_config.get_listen_addr("web_interface") {
        Ok(addr) if !addr.trim().is_empty() => addr,
        Ok(_) => return Err("spec: capability 'web_interface' resolved to empty address (FAIL-FAST)".into()),
        Err(e) => return Err(format!("spec: capability 'web_interface' is unresolvable: {} (FAIL-FAST)", e).into()),
    };

    // 2. Validate and build specification synchronously (FAIL-FAST)
    let spec = build_spec_from_config(app_config, capability, base)?;
    let m2m_token = resolve_spec_m2m_token(app_config, capability);

    tokio::spawn(async move {
        let payload = match serde_json::to_string(&spec) {
            Ok(p) => p,
            Err(_) => return,
        };

        let mut delay = Duration::from_millis(500);
        let max_delay = Duration::from_secs(30);
        let mut is_first = true;

        loop {
            if let Some(ref flag) = stop_flag {
                if flag.load(std::sync::atomic::Ordering::Relaxed) {
                    return;
                }
            }

            let success = matches!(send_register_post(&web_addr, &payload, m2m_token.as_deref()).await, Ok(true));
            if success {
                if let Some(l) = &logger {
                    if is_first {
                        l.info(&format!("spec: Successfully published '{}' to {}", spec.name, web_addr));
                        is_first = false;
                    } else {
                        l.debug(&format!("spec: Heartbeat for '{}' accepted by {}", spec.name, web_addr));
                    }
                }
                for _ in 0..30 {
                    if let Some(ref flag) = stop_flag {
                        if flag.load(std::sync::atomic::Ordering::Relaxed) {
                            return;
                        }
                    }
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
                delay = Duration::from_millis(500);
            } else {
                tokio::time::sleep(delay_with_jitter(delay, max_delay)).await;
                delay = std::cmp::min(delay * 2, max_delay);
            }
        }
    });

    Ok(())
}

//-----------------------------------------------------------------------------------------------
/// Dynamic registration alias adhering to fleet standards.
pub fn publish(
    app_config: &AppConfig,
    logger: Option<Arc<dyn Logger>>,
    capability: &str,
    base: ServiceSpec,
) -> Result<(), Box<dyn std::error::Error>> {
    publish_service_spec(app_config, logger, capability, base)
}

//-----------------------------------------------------------------------------------------------
/// Dynamic registration with lifecycle integration alias adhering to fleet standards.
pub fn publish_with_lifecycle(
    app_config: &AppConfig,
    logger: Option<Arc<dyn Logger>>,
    lm: Option<&crate::lifecycle::manager::LifecycleManager>,
    capability: &str,
    base: ServiceSpec,
) -> Result<(), Box<dyn std::error::Error>> {
    let stop_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    if let Some(lifecycle) = lm {
        let flag_clone = stop_flag.clone();
        lifecycle.register_background(&format!("OpenMFEPublisher_{}", capability), move || {
            let f = flag_clone.clone();
            async move {
                f.store(true, std::sync::atomic::Ordering::Relaxed);
                Ok(())
            }
        });
    }
    publish_service_spec_internal(app_config, logger, capability, base, Some(stop_flag))
}
