// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Establishes and manages resilient connections to NATS message brokers.
//
// DATA FLOW:
// NatsConfig -> Connection Pool -> NATS Client Instance
//
// KEY PARAMETERS:
// - servers: Connection addresses for broker failover.
// -----------------------------------------------------------------------------

use std::sync::Arc;
use std::time::Duration;
use rand::Rng;
use crate::utils::logger::{Logger, ensure_safe_logger};
use crate::messaging::config::NatsConfig;

//-----------------------------------------------------------------------------------------------

/// Computes bounded exponential reconnect delay with 20% jitter for NATS broker recovery.
pub fn compute_reconnect_delay(base_secs: u64, attempts: usize) -> Duration {
    let base_ms = if base_secs > 0 { base_secs * 1000 } else { 1000 };
    let exp = attempts.saturating_sub(1).min(6) as u32;
    let raw_ms = base_ms.saturating_mul(1u64 << exp).min(10_000);
    let jitter_cap = (raw_ms / 5).max(1);
    let jitter_ms = rand::thread_rng().gen_range(0..=jitter_cap);
    Duration::from_millis(raw_ms + jitter_ms)
}

/// Establishes an asynchronous connection to the NATS server and configures event logging.
pub async fn connect(
    cfg: &NatsConfig,
    logger: Option<Arc<dyn Logger>>,
) -> Result<async_nats::Client, async_nats::Error> {
    let log = ensure_safe_logger(logger);

    if cfg.servers.is_empty() {
        return Err(async_nats::Error::from(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "no nats servers configured",
        )));
    }

    let log_disconnect = log.clone();
    let log_reconnect = log.clone();
    let client_id = cfg.client_id.clone();
    let client_id_reconnect = cfg.client_id.clone();

    let connect_timeout_secs = if cfg.connect_timeout_secs > 0 { cfg.connect_timeout_secs } else { 5 };
    let reconnect_wait_secs = if cfg.reconnect_wait_secs > 0 { cfg.reconnect_wait_secs } else { 1 };
    let ping_interval_secs = if cfg.ping_interval_secs > 0 { cfg.ping_interval_secs } else { 30 };
    let max_reconnects = if cfg.disable_reconnect {
        Some(0)
    } else if cfg.max_reconnects == 0 {
        None
    } else {
        Some(cfg.max_reconnects)
    };

    // Configure connection options with standard callbacks and properties
    let mut connect_opts = async_nats::ConnectOptions::new()
        .name(&cfg.client_id)
        .connection_timeout(Duration::from_secs(connect_timeout_secs))
        .ping_interval(Duration::from_secs(ping_interval_secs))
        .max_reconnects(max_reconnects)
        .retry_on_initial_connect()
        .reconnect_delay_callback(move |attempts| {
            let delay = compute_reconnect_delay(reconnect_wait_secs, attempts);
            log_disconnect.warning(&format!(
                "[{}] NATS disconnected, attempting reconnect (attempt {}, backoff {:?})...",
                client_id, attempts, delay
            ));
            delay
        })
        .event_callback(move |event| {
            let log_reconnect = log_reconnect.clone();
            let client_id_reconnect = client_id_reconnect.clone();
            async move {
                match event {
                    async_nats::Event::Connected => {
                        log_reconnect.logon(&format!("[{}] NATS session re-established", client_id_reconnect));
                    }
                    async_nats::Event::Disconnected => {
                        log_reconnect.warning(&format!("[{}] NATS disconnected", client_id_reconnect));
                    }
                    async_nats::Event::Closed => {
                        log_reconnect.logout(&format!("[{}] NATS connection closed", client_id_reconnect));
                    }
                    async_nats::Event::ClientError(err) => {
                        log_reconnect.error(&format!("[{}] NATS client error: {}", client_id_reconnect, err));
                    }
                    _ => {}
                }
            }
        });

    // Configure TLS options if present or if tls:// scheme is requested
    if let Some(tls) = &cfg.tls {
        if tls.enabled {
            connect_opts = connect_opts.require_tls(true);
        }
        if let Some(ca) = &tls.ca_file {
            if !ca.is_empty() {
                connect_opts = connect_opts.add_root_certificates(std::path::PathBuf::from(ca));
            }
        }
        if let (Some(cert), Some(key)) = (&tls.cert_file, &tls.key_file) {
            if !cert.is_empty() && !key.is_empty() {
                connect_opts = connect_opts.add_client_certificate(
                    std::path::PathBuf::from(cert),
                    std::path::PathBuf::from(key),
                );
            }
        }
    } else if cfg.servers.iter().any(|s| s.starts_with("tls://")) {
        connect_opts = connect_opts.require_tls(true);
    }

    let client = connect_opts.connect(&cfg.servers[..]).await?;

    log.logon(&format!("[{}] NATS session established at {:?}", cfg.client_id, cfg.servers));
    Ok(client)
}
