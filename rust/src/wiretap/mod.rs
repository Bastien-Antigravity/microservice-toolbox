// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// High-performance WireTap transport telemetry engine for Rust using RwLock-backed
// bounded registries and cache-line aligned atomic counters. Aggregates inter-service
// and external network connections, enforces cardinality bounds, isolates per-reporter
// remote snapshots with TTL expiration, and flushes to web-interface with M2M auth.
//
// DATA FLOW:
// Hot path packet -> relaxed atomic check -> bitmask sampling -> relaxed fetch_add -> background HTTP flush
//
// KEY PARAMETERS:
// - ENABLED: AtomicBool global switch (default false; enabled via configure_from_config or set_enabled).
// - MAX_EDGES / MAX_CHANNELS_PER_EDGE: Hard cardinality bounds with _overflow bucket.
// - REPORTER_TTL_MS: Stale remote reporter expiration window (default 15s).
// -----------------------------------------------------------------------------

use crate::config::loader::AppConfig;
use crate::utils::logger::{Logger, ensure_safe_logger};
use chrono::SecondsFormat;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use std::cell::Cell;
use std::collections::HashMap;
use std::io::{BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub mod models;
pub use models::{
    AtomicChannelEntry, AtomicEdgeEntry, ChannelMetric, DEFAULT_REPORTER_TTL_MS,
    DEFAULT_STARTUP_WINDOW_MS, EdgeReport, IngestPayload, IngestResponse, MAX_CHANNELS_PER_EDGE,
    MAX_EDGES, MAX_PAYLOAD_SUMMARY_BYTES, MAX_REPORTERS, OVERFLOW_CHANNEL_NAME, ReporterHealth,
    sanitize_payload_summary,
};

// -----------------------------------------------------------------------------
// Global Telemetry State & Thread-Local Bitmask Sampling
// -----------------------------------------------------------------------------

static ENABLED: AtomicBool = AtomicBool::new(false);
static CONFIGURED_ENABLED: AtomicBool = AtomicBool::new(false);
static STARTUP_DEADLINE_MS: AtomicI64 = AtomicI64::new(0);
static OUTGOING_SEQ: AtomicU64 = AtomicU64::new(0);
static REPORTER_TTL_MS: AtomicI64 = AtomicI64::new(DEFAULT_REPORTER_TTL_MS);
static REPORTER_LAST_SUCCESS_MS: AtomicI64 = AtomicI64::new(0);
static REPORTER_LAST_ERROR_MS: AtomicI64 = AtomicI64::new(0);
static REPORTER_DROPPED_REPORTS: AtomicU64 = AtomicU64::new(0);
static REPORTER_LAST_LATENCY_MS: AtomicI64 = AtomicI64::new(0);

struct ReporterState {
    running: bool,
    stop: bool,
    wake_gen: u64,
    handle: Option<std::thread::JoinHandle<()>>,
}

fn reporter_ctl() -> &'static (Mutex<ReporterState>, Condvar) {
    static CTL: OnceLock<(Mutex<ReporterState>, Condvar)> = OnceLock::new();
    CTL.get_or_init(|| {
        (
            Mutex::new(ReporterState {
                running: false,
                stop: false,
                wake_gen: 0,
                handle: None,
            }),
            Condvar::new(),
        )
    })
}

fn toggle_mu() -> &'static Mutex<()> {
    static MU: OnceLock<Mutex<()>> = OnceLock::new();
    MU.get_or_init(|| Mutex::new(()))
}

fn mono_epoch() -> Instant {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    *EPOCH.get_or_init(Instant::now)
}

fn now_mono_ms() -> i64 {
    (mono_epoch().elapsed().as_millis() as i64).saturating_add(1)
}

fn wiretap_logger_lock() -> &'static RwLock<Arc<dyn Logger>> {
    static LOG: OnceLock<RwLock<Arc<dyn Logger>>> = OnceLock::new();
    LOG.get_or_init(|| RwLock::new(ensure_safe_logger(None)))
}

pub fn set_logger(logger: Arc<dyn Logger>) {
    if let Ok(mut guard) = wiretap_logger_lock().write() {
        *guard = ensure_safe_logger(Some(logger));
    }
}

fn get_logger() -> Arc<dyn Logger> {
    wiretap_logger_lock()
        .read()
        .map(|g| g.clone())
        .unwrap_or_else(|_| ensure_safe_logger(None))
}

fn wiretap_ca_file_lock() -> &'static RwLock<String> {
    static CA_FILE: OnceLock<RwLock<String>> = OnceLock::new();
    CA_FILE.get_or_init(|| RwLock::new(String::new()))
}

pub fn set_ca_file(path: &str) {
    if let Ok(mut guard) = wiretap_ca_file_lock().write() {
        *guard = path.trim().to_string();
    }
}

pub fn shutdown_reporter() {
    let (mu, cv) = reporter_ctl();
    let handle_opt = {
        let mut st = mu.lock().unwrap_or_else(|e| e.into_inner());
        if !st.running {
            return;
        }
        st.stop = true;
        st.running = false;
        cv.notify_all();
        st.handle.take()
    };
    if let Some(handle) = handle_opt {
        let _ = handle.join();
    }
}

pub fn reporter_health() -> ReporterHealth {
    ReporterHealth {
        last_success_ms: REPORTER_LAST_SUCCESS_MS.load(Ordering::Relaxed),
        last_error_ms: REPORTER_LAST_ERROR_MS.load(Ordering::Relaxed),
        dropped_reports: REPORTER_DROPPED_REPORTS.load(Ordering::Relaxed),
        last_latency_ms: REPORTER_LAST_LATENCY_MS.load(Ordering::Relaxed),
    }
}

fn boot_nonce() -> &'static str {
    static NONCE: OnceLock<String> = OnceLock::new();
    NONCE.get_or_init(|| format!("{:08x}", rand::random::<u32>()))
}

fn build_instance_id(service_id: &str) -> String {
    let host = std::env::var("HOSTNAME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "local".to_string());
    format!("{}@{}:{}:{}", service_id, host.trim(), std::process::id(), boot_nonce())
}

fn get_instance_id_lock() -> &'static RwLock<String> {
    static INST_ID: OnceLock<RwLock<String>> = OnceLock::new();
    INST_ID.get_or_init(|| RwLock::new(build_instance_id("unknown_service")))
}

pub fn set_instance_id(id: &str) {
    let trimmed = id.trim();
    let val = if trimmed.is_empty() {
        build_instance_id(&get_local_service())
    } else {
        trimmed.to_string()
    };
    if let Ok(mut lock) = get_instance_id_lock().write() {
        *lock = val;
    }
}

pub fn get_instance_id() -> String {
    get_instance_id_lock()
        .read()
        .map(|l| {
            if l.is_empty() {
                build_instance_id(&get_local_service())
            } else {
                l.clone()
            }
        })
        .unwrap_or_else(|_| build_instance_id(&get_local_service()))
}

struct RemoteReporterState {
    last_seen_ms: i64,
    last_seq: u64,
    last_timestamp: String,
    edges: Vec<EdgeReport>,
}

fn get_remote_reporters() -> &'static RwLock<HashMap<String, RemoteReporterState>> {
    static REMOTES: OnceLock<RwLock<HashMap<String, RemoteReporterState>>> = OnceLock::new();
    REMOTES.get_or_init(|| RwLock::new(HashMap::new()))
}

fn get_auth_token_lock() -> &'static RwLock<String> {
    static AUTH_TOKEN: OnceLock<RwLock<String>> = OnceLock::new();
    AUTH_TOKEN.get_or_init(|| RwLock::new(String::new()))
}

pub fn set_reporter_ttl(ttl: Duration) {
    let ms = ttl.as_millis() as i64;
    REPORTER_TTL_MS.store(ms.max(0), Ordering::Relaxed);
}

pub fn set_auth_token(token: &str) {
    if let Ok(mut lock) = get_auth_token_lock().write() {
        *lock = token.trim().to_string();
    }
}

pub fn get_auth_token() -> String {
    get_auth_token_lock()
        .read()
        .map(|l| l.clone())
        .unwrap_or_default()
}

thread_local! {
    static SAMPLE_COUNTER: Cell<u32> = const { Cell::new(0) };
}

#[inline(always)]
pub fn should_sample(mask: u32) -> bool {
    if mask == 0 {
        return true;
    }
    SAMPLE_COUNTER.with(|c| {
        let val = c.get().wrapping_add(1);
        c.set(val);
        (val & mask) == 0
    })
}

#[inline(always)]
pub fn is_enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

pub fn set_enabled(on: bool) {
    let _guard = toggle_mu().lock().unwrap_or_else(|e| e.into_inner());
    STARTUP_DEADLINE_MS.store(0, Ordering::Relaxed);
    ENABLED.store(on, Ordering::Relaxed);
}

type EdgeMap = RwLock<HashMap<String, Arc<AtomicEdgeEntry>>>;

fn get_edges_registry() -> &'static EdgeMap {
    static EDGES: OnceLock<EdgeMap> = OnceLock::new();
    EDGES.get_or_init(|| RwLock::new(HashMap::new()))
}

fn get_hub_url() -> &'static RwLock<String> {
    static HUB_URL: OnceLock<RwLock<String>> = OnceLock::new();
    HUB_URL.get_or_init(|| RwLock::new(String::new()))
}

fn get_local_service_lock() -> &'static RwLock<String> {
    static LOCAL_SERVICE: OnceLock<RwLock<String>> = OnceLock::new();
    LOCAL_SERVICE.get_or_init(|| RwLock::new("unknown_service".to_string()))
}

pub fn set_local_service_name(service_name: &str) {
    let norm = normalize_service_id(service_name);
    let effective = if norm.is_empty() {
        "unknown_service".to_string()
    } else {
        norm
    };
    if let Ok(mut lock) = get_local_service_lock().write() {
        *lock = effective.clone();
    }
    if let Ok(mut lock) = get_instance_id_lock().write() {
        *lock = build_instance_id(&effective);
    }
}

pub fn set_local_service(service_name: &str) {
    set_local_service_name(service_name);
}

pub fn get_local_service_name() -> String {
    get_local_service_lock()
        .read()
        .map(|l| {
            if l.is_empty() {
                "unknown_service".to_string()
            } else {
                l.clone()
            }
        })
        .unwrap_or_else(|_| "unknown_service".to_string())
}

pub fn get_local_service() -> String {
    get_local_service_name()
}

pub fn set_web_hub_url(url: &str) {
    if let Ok(mut lock) = get_hub_url().write() {
        *lock = url.trim().trim_end_matches('/').to_string();
    }
}

pub fn get_web_hub_url() -> String {
    get_hub_url().read().map(|l| l.clone()).unwrap_or_default()
}

// -----------------------------------------------------------------------------
// Configuration & Background Reporter
// -----------------------------------------------------------------------------

fn yaml_scalar_to_string(v: &serde_yml::Value) -> String {
    match v {
        serde_yml::Value::String(s) => s.trim().to_string(),
        serde_yml::Value::Bool(b) => b.to_string(),
        serde_yml::Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

/// Initializes WireTap from validated AppConfig and starts the 2s background ingestion reporter.
/// Zero silent fallback: reads web_interface address and wiretap_enabled strictly from AppConfig.
pub fn configure_from_config(service_name: &str, app_config: &AppConfig) {
    set_local_service(service_name);
    set_logger(app_config.logger.clone());

    let local_tls = app_config.get_local_tls_config("web_interface");
    if !local_tls.ca_file.is_empty() {
        set_ca_file(&local_tls.ca_file);
    }

    let raw_enabled = app_config
        .get_local("wiretap_enabled")
        .map(yaml_scalar_to_string)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            app_config
                .get_value("common.wiretap_enabled")
                .map(yaml_scalar_to_string)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_default();

    let target_enabled = raw_enabled.trim().eq_ignore_ascii_case("true");
    CONFIGURED_ENABLED.store(target_enabled, Ordering::Relaxed);

    let mut eff_window_ms = DEFAULT_STARTUP_WINDOW_MS;
    if let Some(raw_win) = app_config
        .get_local("wiretap_startup_window_ms")
        .map(yaml_scalar_to_string)
        .filter(|s| !s.is_empty())
    {
        match raw_win.parse::<i64>() {
            Ok(parsed) if parsed >= 0 => {
                eff_window_ms = parsed;
            }
            _ => {
                get_logger().warning(&format!(
                    "WireTap: invalid local.wiretap_startup_window_ms '{}'; keeping default {}ms",
                    raw_win, eff_window_ms
                ));
            }
        }
    }

    let custom_hub = app_config
        .get_local("wiretap_hub_url")
        .map(yaml_scalar_to_string)
        .filter(|s| !s.is_empty());
    if let Some(hub) = custom_hub {
        set_web_hub_url(&hub);
    } else if let Ok(web_addr) = app_config.get_listen_addr("web_interface") {
        let trimmed = web_addr.trim();
        if !trimmed.is_empty() {
            let low = trimmed.to_ascii_lowercase();
            if low.starts_with("http://") || low.starts_with("https://") {
                set_web_hub_url(trimmed);
            } else {
                set_web_hub_url(&format!("http://{}", trimmed));
            }
        }
    }

    let raw_tok = app_config
        .get_local("wiretap_token")
        .map(yaml_scalar_to_string)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::env::var("BASTIEN_M2M_TOKEN")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_default();
    if !raw_tok.is_empty() {
        let resolved = if raw_tok.starts_with("ENC(") {
            app_config.decrypt_secret(&raw_tok).unwrap_or_default()
        } else {
            raw_tok
        };
        if !resolved.is_empty() {
            set_auth_token(&resolved);
        }
    }

    if get_local_service() == "web_interface" {
        set_enabled(target_enabled);
    } else {
        {
            let _guard = toggle_mu().lock().unwrap_or_else(|e| e.into_inner());
            CONFIGURED_ENABLED.store(target_enabled, Ordering::Relaxed);
            if target_enabled {
                STARTUP_DEADLINE_MS.store(0, Ordering::Relaxed);
                ENABLED.store(true, Ordering::Relaxed);
            } else if eff_window_ms > 0 {
                ENABLED.store(true, Ordering::Relaxed);
                STARTUP_DEADLINE_MS.store(now_mono_ms().saturating_add(eff_window_ms), Ordering::Relaxed);
            } else {
                STARTUP_DEADLINE_MS.store(0, Ordering::Relaxed);
                ENABLED.store(false, Ordering::Relaxed);
            }
        }
        let (mu, cv) = reporter_ctl();
        let mut st = mu.lock().unwrap_or_else(|e| e.into_inner());
        if !st.running {
            st.stop = false;
            st.running = true;
            if let Ok(handle) = std::thread::Builder::new()
                .name("wiretap-reporter".to_string())
                .spawn(reporter_loop)
            {
                st.handle = Some(handle);
            } else {
                st.running = false;
            }
        } else {
            st.wake_gen = st.wake_gen.wrapping_add(1);
            cv.notify_all();
        }
    }
}

fn build_https_client_config() -> Option<Arc<ClientConfig>> {
    static TLS_CACHE: OnceLock<Mutex<Option<(String, Arc<ClientConfig>)>>> = OnceLock::new();
    let ca_file = wiretap_ca_file_lock()
        .read()
        .map(|g| g.clone())
        .unwrap_or_default();
    let cache = TLS_CACHE.get_or_init(|| Mutex::new(None));
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((ref cached_ca, ref cfg)) = *guard
        && *cached_ca == ca_file
    {
        return Some(cfg.clone());
    }

    let mut roots = RootCertStore::empty();
    let native = rustls_native_certs::load_native_certs();
    for cert in native.certs {
        let _ = roots.add(cert);
    }
    if !ca_file.is_empty()
        && let Ok(file) = std::fs::File::open(ca_file.trim())
    {
        let mut reader = BufReader::new(file);
        for cert in rustls_pemfile::certs(&mut reader).flatten() {
            let _ = roots.add(cert);
        }
    }
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .ok()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let arc_cfg = Arc::new(cfg);
    *guard = Some((ca_file, arc_cfg.clone()));
    Some(arc_cfg)
}

fn post_ingest_once(hub_url: &str, body_json: &str) -> Option<IngestResponse> {
    let trimmed = hub_url.trim().trim_end_matches('/');
    let low = trimmed.to_ascii_lowercase();
    let is_https = low.starts_with("https://");
    let rest = if is_https {
        &trimmed[8..]
    } else if low.starts_with("http://") {
        &trimmed[7..]
    } else {
        trimmed
    };
    let (host_port_raw, base_path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if host_port_raw.is_empty() {
        return None;
    }

    let (host_only, connect_addr) = if host_port_raw.starts_with('[') {
        if let Some(end_b) = host_port_raw.find(']') {
            let h = &host_port_raw[1..end_b];
            let has_port = host_port_raw[end_b + 1..].starts_with(':');
            let addr = if has_port {
                host_port_raw.to_string()
            } else {
                format!("{}:{}", host_port_raw, if is_https { 443 } else { 80 })
            };
            (h.to_string(), addr)
        } else {
            return None;
        }
    } else if let Some((h, _p)) = host_port_raw.rsplit_once(':') {
        (h.to_string(), host_port_raw.to_string())
    } else {
        (
            host_port_raw.to_string(),
            format!("{}:{}", host_port_raw, if is_https { 443 } else { 80 }),
        )
    };

    let path = format!("{}/api/v1/system/wiretap/ingest", base_path.trim_end_matches('/'));
    let auth_tok = get_auth_token();
    let auth_hdr = if auth_tok.is_empty() {
        String::new()
    } else {
        format!("Authorization: Bearer {}\r\n", auth_tok)
    };
    let request = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nX-Bastien-Service: {}\r\n{}Content-Length: {}\r\nConnection: close\r\n\r\n{}",
        path,
        host_port_raw,
        get_local_service(),
        auth_hdr,
        body_json.len(),
        body_json
    );

    let mut stream = TcpStream::connect(&connect_addr).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1500)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(1500)));

    let mut raw_resp = String::new();
    if is_https {
        let tls_cfg = build_https_client_config()?;
        let server_name = ServerName::try_from(host_only).ok()?;
        let conn = ClientConnection::new(tls_cfg, server_name).ok()?;
        let mut tls_stream = StreamOwned::new(conn, stream);
        tls_stream.write_all(request.as_bytes()).ok()?;
        tls_stream.flush().ok()?;
        let _ = tls_stream.read_to_string(&mut raw_resp);
    } else {
        stream.write_all(request.as_bytes()).ok()?;
        let _ = stream.read_to_string(&mut raw_resp);
    }

    let body_start = raw_resp.find("\r\n\r\n").map(|i| i + 4)?;
    serde_json::from_str::<IngestResponse>(raw_resp[body_start..].trim()).ok()
}

fn maybe_expire_startup_window() {
    if STARTUP_DEADLINE_MS.load(Ordering::Relaxed) <= 0 {
        return;
    }
    let _guard = toggle_mu().lock().unwrap_or_else(|e| e.into_inner());
    let deadline = STARTUP_DEADLINE_MS.load(Ordering::Relaxed);
    if deadline > 0 && now_mono_ms() >= deadline {
        STARTUP_DEADLINE_MS.store(0, Ordering::Relaxed);
        ENABLED.store(CONFIGURED_ENABLED.load(Ordering::Relaxed), Ordering::Relaxed);
    }
}

fn next_reporter_wait() -> Duration {
    let deadline = STARTUP_DEADLINE_MS.load(Ordering::Relaxed);
    if deadline <= 0 {
        return Duration::from_secs(2);
    }
    let rem_ms = deadline - now_mono_ms();
    if rem_ms <= 0 {
        return Duration::from_millis(10);
    }
    Duration::from_millis((rem_ms as u64).clamp(20, 2000))
}

fn reporter_loop() {
    let (mu, cv) = reporter_ctl();
    let mut last_warn: Option<Instant> = None;
    let mut suppressed_failures: u64 = 0;

    loop {
        let wait_dur = next_reporter_wait();
        {
            let st = mu.lock().unwrap_or_else(|e| e.into_inner());
            if st.stop {
                break;
            }
            let seen_gen = st.wake_gen;
            let (st_after, _) = cv
                .wait_timeout_while(st, wait_dur, |s| !s.stop && s.wake_gen == seen_gen)
                .unwrap_or_else(|e| e.into_inner());
            if st_after.stop {
                break;
            }
            if st_after.wake_gen != seen_gen {
                continue;
            }
        }
        let hub = get_web_hub_url();
        if hub.is_empty() {
            maybe_expire_startup_window();
            continue;
        }

        let current_edges = if is_enabled() {
            local_edges_snapshot()
        } else {
            Vec::new()
        };
        let svc_id = get_local_service();
        let seq_num = OUTGOING_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
        let payload = IngestPayload {
            reporter: svc_id.clone(),
            service_id: Some(svc_id),
            instance_id: Some(get_instance_id()),
            seq: Some(seq_num),
            timestamp: chrono::Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
            enabled: is_enabled(),
            edges: current_edges,
        };

        let start = Instant::now();
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let mut synced_from_hub = false;
        let push_ok = if let Ok(body_json) = serde_json::to_string(&payload) {
            if let Some(resp) = post_ingest_once(&hub, &body_json) {
                REPORTER_LAST_LATENCY_MS.store(start.elapsed().as_millis() as i64, Ordering::Relaxed);
                REPORTER_LAST_SUCCESS_MS.store(now_ms, Ordering::Relaxed);
                last_warn = None;
                suppressed_failures = 0;
                if !resp.status.is_empty() {
                    synced_from_hub = true;
                    set_enabled(resp.enabled);
                }
                true
            } else {
                false
            }
        } else {
            false
        };

        if !synced_from_hub {
            maybe_expire_startup_window();
        }

        if !push_ok {
            REPORTER_DROPPED_REPORTS.fetch_add(1, Ordering::Relaxed);
            REPORTER_LAST_ERROR_MS.store(now_ms, Ordering::Relaxed);
            let now = Instant::now();
            let should_warn = last_warn
                .map(|prev| now.duration_since(prev) >= Duration::from_secs(60))
                .unwrap_or(true);
            if should_warn {
                let log = get_logger();
                if suppressed_failures > 0 {
                    log.warning(&format!(
                        "WireTap background ingest push to {} failed (suppressed {} intermediate failures)",
                        hub, suppressed_failures
                    ));
                } else {
                    log.warning(&format!("WireTap background ingest push to {} failed", hub));
                }
                suppressed_failures = 0;
                last_warn = Some(now);
            } else {
                suppressed_failures += 1;
            }
        }
    }
}

// -----------------------------------------------------------------------------
// Canonical Service Normalization (100% parity with Go, Python & C++)
// -----------------------------------------------------------------------------

pub fn normalize_service_id(raw: &str) -> String {
    let s = raw.trim().to_lowercase().replace('-', "_");
    match s.as_str() {
        "09_rag_engine" | "rag_service" | "obsidian_rag" => "rag_engine".to_string(),
        "08_squad_agent" | "squad_agent" => "agent_squad".to_string(),
        "nats_server" | "nats_broker" => "nats".to_string(),
        "postgres" | "postgresql" | "timescaledb" => "timescale_db".to_string(),
        "vector_db" => "chromadb".to_string(),
        _ => s,
    }
}

// -----------------------------------------------------------------------------
// Hot-Path Event Recording (Optimized with Relaxed Atomics)
// -----------------------------------------------------------------------------

pub fn record_event(
    source: &str,
    target: &str,
    protocol: &str,
    framing: &str,
    channel: &str,
    category: &str,
    direction: &str,
    payload_summary: Option<&str>,
    bytes_count: u64,
    latency_ms: f64,
    is_err: bool,
    is_external: bool,
) {
    record_event_with_conn_delta(
        source,
        target,
        protocol,
        framing,
        channel,
        category,
        direction,
        payload_summary,
        bytes_count,
        latency_ms,
        is_err,
        is_external,
        0,
    );
}

pub fn record_event_with_conn_delta(
    source: &str,
    target: &str,
    protocol: &str,
    framing: &str,
    channel: &str,
    category: &str,
    direction: &str,
    payload_summary: Option<&str>,
    bytes_count: u64,
    latency_ms: f64,
    is_err: bool,
    is_external: bool,
    conn_delta: i64,
) {
    if !is_enabled() {
        return;
    }

    let src_norm = normalize_service_id(source);
    let tgt_norm = normalize_service_id(target);
    if src_norm.is_empty() || tgt_norm.is_empty() {
        return;
    }

    let proto_upper = if protocol.trim().is_empty() {
        "TCP".to_string()
    } else {
        protocol.trim().to_uppercase()
    };

    let ch_name = if channel.trim().is_empty() {
        format!("{}:default", proto_upper.to_lowercase())
    } else {
        channel.to_string()
    };

    let cat_name = if category.is_empty() { "data" } else { category };
    let dir_name = if direction.is_empty() { "outbound" } else { direction };
    let frame_format = if framing.is_empty() { "raw" } else { framing };

    let edge_key = format!("{}|{}|{}", src_norm, tgt_norm, proto_upper);
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);

    let edge_arc = {
        let registry = get_edges_registry();
        let read_guard = registry.read().unwrap();
        if let Some(edge) = read_guard.get(&edge_key) {
            edge.clone()
        } else {
            drop(read_guard);
            let mut write_guard = registry.write().unwrap();
            if let Some(edge) = write_guard.get(&edge_key) {
                edge.clone()
            } else {
                if write_guard.len() >= MAX_EDGES {
                    let oldest_inactive = write_guard
                        .iter()
                        .filter(|(_, e)| e.active_conns.load(Ordering::Relaxed) == 0)
                        .min_by_key(|(_, e)| e.last_seen_ms.load(Ordering::Relaxed))
                        .map(|(k, _)| k.clone());
                    if let Some(evict_key) = oldest_inactive {
                        write_guard.remove(&evict_key);
                    } else {
                        return;
                    }
                }
                let created = Arc::new(AtomicEdgeEntry::new(
                    src_norm,
                    tgt_norm,
                    proto_upper,
                    frame_format.to_string(),
                ));
                write_guard.insert(edge_key, created.clone());
                created
            }
        }
    };

    if !framing.is_empty() && framing != "raw" {
        let needs_update = edge_arc
            .framing
            .read()
            .map(|fg| *fg != framing)
            .unwrap_or(false);
        if needs_update {
            if let Ok(mut fguard) = edge_arc.framing.write() {
                if *fguard != framing {
                    *fguard = framing.to_string();
                }
            }
        }
    }

    if is_external {
        edge_arc.is_external.store(true, Ordering::Relaxed);
    }

    if conn_delta != 0 {
        let new_c = edge_arc.active_conns.fetch_add(conn_delta, Ordering::Relaxed) + conn_delta;
        if new_c < 0 {
            edge_arc.active_conns.store(0, Ordering::Relaxed);
        }
    } else if edge_arc.active_conns.load(Ordering::Relaxed) == 0 {
        edge_arc.active_conns.store(1, Ordering::Relaxed);
    }

    edge_arc.total_frames.fetch_add(1, Ordering::Relaxed);
    if bytes_count > 0 {
        edge_arc.total_bytes.fetch_add(bytes_count, Ordering::Relaxed);
    }
    if is_err {
        edge_arc.total_errors.fetch_add(1, Ordering::Relaxed);
    }
    edge_arc.last_seen_ms.store(now_ms, Ordering::Relaxed);

    let ch_arc = {
        let ch_read = edge_arc.channels.read().unwrap();
        if let Some(ch) = ch_read.get(&ch_name) {
            ch.clone()
        } else {
            drop(ch_read);
            let mut ch_write = edge_arc.channels.write().unwrap();
            let effective_ch = if !ch_write.contains_key(&ch_name) && ch_write.len() >= MAX_CHANNELS_PER_EDGE {
                OVERFLOW_CHANNEL_NAME.to_string()
            } else {
                ch_name
            };
            ch_write
                .entry(effective_ch.clone())
                .or_insert_with(|| {
                    Arc::new(AtomicChannelEntry::new(
                        effective_ch,
                        cat_name.to_string(),
                        dir_name.to_string(),
                    ))
                })
                .clone()
        }
    };

    ch_arc.record(bytes_count, latency_ms, is_err, payload_summary, now_ms);
}

// -----------------------------------------------------------------------------
// Snapshot Generation & Per-Reporter Aggregation
// -----------------------------------------------------------------------------

fn format_iso(ms: i64) -> String {
    if ms <= 0 {
        return String::new();
    }
    let secs = ms / 1000;
    if let Some(dt) = chrono::DateTime::from_timestamp(secs, 0) {
        dt.to_rfc3339_opts(SecondsFormat::Secs, true)
    } else {
        String::new()
    }
}

fn local_edges_snapshot() -> Vec<EdgeReport> {
    let registry = get_edges_registry();
    let read_guard = registry.read().unwrap();
    let mut reports = Vec::with_capacity(read_guard.len());

    for edge in read_guard.values() {
        let ch_guard = edge.channels.read().unwrap();
        let mut ch_list = Vec::with_capacity(ch_guard.len());

        for ce in ch_guard.values() {
            let lat_samples = ce.lat_samples.load(Ordering::Relaxed);
            let avg_lat = if lat_samples > 0 {
                (ce.total_lat_us.load(Ordering::Relaxed) as f64 / lat_samples as f64) / 1000.0
            } else {
                0.0
            };

            let last_p = ce
                .last_payload
                .read()
                .ok()
                .and_then(|p| p.clone())
                .filter(|s| !s.is_empty());

            ch_list.push(ChannelMetric {
                channel: ce.channel.clone(),
                category: ce.category.clone(),
                direction: ce.direction.clone(),
                frames: ce.frames.load(Ordering::Relaxed),
                bytes: ce.bytes.load(Ordering::Relaxed),
                errors: ce.errors.load(Ordering::Relaxed),
                avg_latency_ms: avg_lat,
                last_seen: format_iso(ce.last_seen_ms.load(Ordering::Relaxed)),
                last_payload: last_p,
            });
        }

        ch_list.sort_by(|a, b| a.channel.cmp(&b.channel));
        let framing = edge.framing.read().map(|f| f.clone()).unwrap_or_default();

        reports.push(EdgeReport {
            source: edge.source.clone(),
            target: edge.target.clone(),
            protocol: edge.protocol.clone(),
            framing,
            active_conns: edge.active_conns.load(Ordering::Relaxed),
            total_frames: edge.total_frames.load(Ordering::Relaxed),
            total_bytes: edge.total_bytes.load(Ordering::Relaxed),
            total_errors: edge.total_errors.load(Ordering::Relaxed),
            last_seen: format_iso(edge.last_seen_ms.load(Ordering::Relaxed)),
            is_external: edge.is_external.load(Ordering::Relaxed),
            channels: ch_list,
        });
    }

    reports
}

struct ChAccum {
    metric: ChannelMetric,
    lat_weight: u64,
    lat_sum: f64,
}

struct EdgeAccum {
    report: EdgeReport,
    channels: HashMap<String, ChAccum>,
}

fn merge_batch_into(merged: &mut HashMap<String, EdgeAccum>, batch: &[EdgeReport]) {
    for rep in batch {
        let key = format!("{}|{}|{}", rep.source, rep.target, rep.protocol);
        let acc = merged.entry(key).or_insert_with(|| EdgeAccum {
            report: EdgeReport {
                source: rep.source.clone(),
                target: rep.target.clone(),
                protocol: rep.protocol.clone(),
                framing: rep.framing.clone(),
                active_conns: 0,
                total_frames: 0,
                total_bytes: 0,
                total_errors: 0,
                last_seen: rep.last_seen.clone(),
                is_external: rep.is_external,
                channels: Vec::new(),
            },
            channels: HashMap::new(),
        });

        if !rep.framing.is_empty() && (acc.report.framing.is_empty() || acc.report.framing == "raw") {
            acc.report.framing = rep.framing.clone();
        }
        if rep.is_external {
            acc.report.is_external = true;
        }
        if rep.active_conns > 0 {
            acc.report.active_conns += rep.active_conns;
        }
        acc.report.total_frames += rep.total_frames;
        acc.report.total_bytes += rep.total_bytes;
        acc.report.total_errors += rep.total_errors;
        if rep.last_seen > acc.report.last_seen {
            acc.report.last_seen = rep.last_seen.clone();
        }

        for ch in &rep.channels {
            if ch.channel.is_empty() {
                continue;
            }
            let non_overflow_count = acc.channels.len()
                - usize::from(acc.channels.contains_key(OVERFLOW_CHANNEL_NAME));
            let effective_ch = if ch.channel != OVERFLOW_CHANNEL_NAME
                && !acc.channels.contains_key(&ch.channel)
                && non_overflow_count >= MAX_CHANNELS_PER_EDGE
            {
                OVERFLOW_CHANNEL_NAME.to_string()
            } else {
                ch.channel.clone()
            };
            let c_acc = acc.channels.entry(effective_ch.clone()).or_insert_with(|| ChAccum {
                metric: ChannelMetric {
                    channel: effective_ch,
                    category: ch.category.clone(),
                    direction: ch.direction.clone(),
                    frames: 0,
                    bytes: 0,
                    errors: 0,
                    avg_latency_ms: 0.0,
                    last_seen: ch.last_seen.clone(),
                    last_payload: ch.last_payload.clone(),
                },
                lat_weight: 0,
                lat_sum: 0.0,
            });
            c_acc.metric.frames += ch.frames;
            c_acc.metric.bytes += ch.bytes;
            c_acc.metric.errors += ch.errors;
            if ch.avg_latency_ms > 0.0 {
                let w = if ch.frames > 0 { ch.frames } else { 1 };
                c_acc.lat_sum += ch.avg_latency_ms * (w as f64);
                c_acc.lat_weight += w;
            }
            if ch.last_seen >= c_acc.metric.last_seen {
                if !ch.last_seen.is_empty() {
                    c_acc.metric.last_seen = ch.last_seen.clone();
                }
                if ch.last_payload.as_deref().is_some_and(|p| !p.is_empty()) {
                    c_acc.metric.last_payload = ch.last_payload.clone();
                }
            }
        }
    }
}

pub fn snapshot() -> Vec<EdgeReport> {
    let mut merged: HashMap<String, EdgeAccum> = HashMap::new();
    let local = local_edges_snapshot();
    merge_batch_into(&mut merged, &local);

    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let ttl_ms = REPORTER_TTL_MS.load(Ordering::Relaxed);

    if let Ok(remotes) = get_remote_reporters().read() {
        for st in remotes.values() {
            if ttl_ms > 0 && now_ms - st.last_seen_ms > ttl_ms {
                continue;
            }
            merge_batch_into(&mut merged, &st.edges);
        }
    }

    let mut reports = Vec::with_capacity(merged.len());
    for (_, mut acc) in merged {
        let mut ch_list = Vec::with_capacity(acc.channels.len());
        for (_, mut c_acc) in acc.channels {
            if c_acc.lat_weight > 0 {
                c_acc.metric.avg_latency_ms = c_acc.lat_sum / (c_acc.lat_weight as f64);
            }
            ch_list.push(c_acc.metric);
        }
        ch_list.sort_by(|a, b| a.channel.cmp(&b.channel));
        acc.report.channels = ch_list;
        reports.push(acc.report);
    }

    reports.sort_by(|a, b| {
        a.source
            .cmp(&b.source)
            .then_with(|| a.target.cmp(&b.target))
            .then_with(|| a.protocol.cmp(&b.protocol))
    });

    reports
}

fn normalize_remote_edges(incoming: &[EdgeReport], now_ms: i64) -> Vec<EdgeReport> {
    let now_iso = format_iso(now_ms);
    let mut normalized = Vec::with_capacity(incoming.len().min(MAX_EDGES));

    for rep in incoming {
        if normalized.len() >= MAX_EDGES {
            break;
        }
        let src_norm = normalize_service_id(&rep.source);
        let tgt_norm = normalize_service_id(&rep.target);
        let proto_upper = rep.protocol.trim().to_uppercase();
        if src_norm.is_empty() || tgt_norm.is_empty() || proto_upper.is_empty() {
            continue;
        }
        let framing = if rep.framing.is_empty() {
            "raw".to_string()
        } else {
            rep.framing.clone()
        };
        let active_conns = rep.active_conns.max(0);
        let edge_last_seen = if rep.last_seen.is_empty() {
            now_iso.clone()
        } else {
            rep.last_seen.clone()
        };

        let mut ch_map: HashMap<String, ChannelMetric> = HashMap::new();
        for ch in &rep.channels {
            if ch.channel.is_empty() {
                continue;
            }
            let ch_name = if !ch_map.contains_key(&ch.channel) && ch_map.len() >= MAX_CHANNELS_PER_EDGE {
                OVERFLOW_CHANNEL_NAME.to_string()
            } else {
                ch.channel.clone()
            };
            let sanitized_payload = ch
                .last_payload
                .as_deref()
                .filter(|p| !p.is_empty())
                .map(sanitize_payload_summary);
            let ch_last_seen = if ch.last_seen.is_empty() {
                now_iso.clone()
            } else {
                ch.last_seen.clone()
            };
            if let Some(existing) = ch_map.get_mut(&ch_name) {
                existing.frames += ch.frames;
                existing.bytes += ch.bytes;
                existing.errors += ch.errors;
                if ch.avg_latency_ms > 0.0 {
                    existing.avg_latency_ms = ch.avg_latency_ms;
                }
                existing.last_seen = ch_last_seen;
                if sanitized_payload.is_some() {
                    existing.last_payload = sanitized_payload;
                }
            } else {
                ch_map.insert(
                    ch_name.clone(),
                    ChannelMetric {
                        channel: ch_name,
                        category: ch.category.clone(),
                        direction: ch.direction.clone(),
                        frames: ch.frames,
                        bytes: ch.bytes,
                        errors: ch.errors,
                        avg_latency_ms: ch.avg_latency_ms,
                        last_seen: ch_last_seen,
                        last_payload: sanitized_payload,
                    },
                );
            }
        }
        let mut ch_list: Vec<ChannelMetric> = ch_map.into_values().collect();
        ch_list.sort_by(|a, b| a.channel.cmp(&b.channel));

        normalized.push(EdgeReport {
            source: src_norm,
            target: tgt_norm,
            protocol: proto_upper,
            framing,
            active_conns,
            total_frames: rep.total_frames,
            total_bytes: rep.total_bytes,
            total_errors: rep.total_errors,
            last_seen: edge_last_seen,
            is_external: rep.is_external,
            channels: ch_list,
        });
    }
    normalized
}

/// Replaces the authoritative snapshot for a single reporting process instance.
/// Keys by unique instance_id (falling back to service_id / reporter) and enforces MAX_REPORTERS.
pub fn merge_remote_payload(payload: IngestPayload) {
    if !is_enabled() {
        return;
    }
    let logical_service = payload
        .service_id
        .as_deref()
        .map(normalize_service_id)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| normalize_service_id(&payload.reporter));

    let instance_key = payload
        .instance_id
        .as_deref()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if !logical_service.is_empty() {
                logical_service.clone()
            } else {
                "_legacy_remote".to_string()
            }
        });

    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);

    let mut edges_in = payload.edges;
    if !logical_service.is_empty() {
        for e in &mut edges_in {
            if e.source.trim().is_empty() {
                e.source = logical_service.clone();
            }
        }
    }
    let normalized = normalize_remote_edges(&edges_in, now_ms);
    let ttl_ms = REPORTER_TTL_MS.load(Ordering::Relaxed);

    let incoming_seq = payload.seq.unwrap_or(0);
    let incoming_ts = payload.timestamp.clone();

    if let Ok(mut remotes) = get_remote_reporters().write() {
        if ttl_ms > 0 {
            remotes.retain(|_, st| now_ms - st.last_seen_ms <= ttl_ms);
        }
        if let Some(existing) = remotes.get(&instance_key) {
            if incoming_seq > 0 && existing.last_seq > 0 && incoming_seq < existing.last_seq {
                return;
            }
            if incoming_seq == 0
                && existing.last_seq == 0
                && !incoming_ts.is_empty()
                && !existing.last_timestamp.is_empty()
                && incoming_ts < existing.last_timestamp
            {
                return;
            }
        }
        if !remotes.contains_key(&instance_key) && remotes.len() >= MAX_REPORTERS {
            if let Some(oldest_key) = remotes
                .iter()
                .min_by_key(|(_, st)| st.last_seen_ms)
                .map(|(k, _)| k.clone())
            {
                remotes.remove(&oldest_key);
            }
        }
        remotes.insert(
            instance_key,
            RemoteReporterState {
                last_seen_ms: now_ms,
                last_seq: incoming_seq,
                last_timestamp: incoming_ts,
                edges: normalized,
            },
        );
    }
}

/// Merges a batch of remote EdgeReports pushed from an anonymous remote caller into
/// the "_legacy_remote" bucket, upserting each edge key faithfully (including active_conns == 0).
pub fn merge_remote_snapshot(incoming: &[EdgeReport]) {
    if !is_enabled() {
        return;
    }
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let normalized = normalize_remote_edges(incoming, now_ms);

    if let Ok(mut remotes) = get_remote_reporters().write() {
        let mut by_key: HashMap<String, EdgeReport> = HashMap::new();
        if let Some(existing) = remotes.get("_legacy_remote") {
            for e in &existing.edges {
                by_key.insert(format!("{}|{}|{}", e.source, e.target, e.protocol), e.clone());
            }
        }
        for e in normalized {
            by_key.insert(format!("{}|{}|{}", e.source, e.target, e.protocol), e);
        }
        let merged: Vec<EdgeReport> = by_key.into_values().take(MAX_EDGES).collect();
        remotes.insert(
            "_legacy_remote".to_string(),
            RemoteReporterState {
                last_seen_ms: now_ms,
                last_seq: 0,
                last_timestamp: String::new(),
                edges: merged,
            },
        );
    }
}

pub fn reset() {
    let registry = get_edges_registry();
    let mut write_guard = registry.write().unwrap();
    write_guard.clear();
    if let Ok(mut remotes) = get_remote_reporters().write() {
        remotes.clear();
    }
}
