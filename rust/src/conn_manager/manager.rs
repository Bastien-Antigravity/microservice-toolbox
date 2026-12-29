// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Manages polyglot inter-service network connections backed by SafeSocket (with
// X.509 TLS/mTLS parity via AppConfig), exponential backoff, and custom dialers.
//
// DATA FLOW:
// 1. Input: Target Endpoint or AppConfig capability name and ConnectionMode.
// 2. Logic: Establishes framed SafeSocket links (or explicit raw/mock dialer)
//    applying unified retry limits and LocalTLSConfig from AppConfig.
// 3. Output: Thread-safe ManagedConnection with full-duplex I/O and auto-recovery.
//
// KEY PARAMETERS:
// - max_retries: Total dial attempts (-1 for infinite; default -1 for config-bound managers).
// - connect_timeout: Per-attempt handshake/connect timeout duration.
// -----------------------------------------------------------------------------

use crate::conn_manager::connection::{
    Endpoint, ManagedConnection, RawTcpTransportConn, SafeSocketTransportConn, TransportConn,
};
use crate::conn_manager::errors::Error;
use crate::conn_manager::safesock_ffi::{SafeSocketClientHandle, SafeSocketDialConfig};
use crate::utils::logger::{Logger, ensure_safe_logger};
use rand::Rng;
use std::sync::Arc;
use tokio::net::TcpStream;
use tokio::time::{Duration, sleep};

//-----------------------------------------------------------------------------------------------

/// OnErrorHandler is a callback triggered on every connection attempt failure.
pub type OnErrorHandler =
    Arc<dyn Fn(isize, &(dyn std::error::Error + Send + Sync), &str, &str) + Send + Sync>;

/// TransportDialer allows injecting mock or custom transports (e.g., partial-write tests).
pub type TransportDialer =
    Arc<dyn Fn(&Endpoint) -> Result<Arc<dyn TransportConn>, Error> + Send + Sync>;

/// ConnectionMode defines how the manager handles the initial connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionMode {
    /// ModeBlocking blocks until connection is successful (or MaxRetries reached).
    Blocking,
    /// ModeNonBlocking returns immediately and retries in the background.
    NonBlocking,
    /// ModeIndefinite blocks indefinitely until connection is successful.
    Indefinite,
}

/// ReconnectMode defines how operational I/O (write/receive) recovers when disconnected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconnectMode {
    /// Attempt one immediate dial and schedule asynchronous background recovery while returning an error immediately.
    Background,
    /// Block the caller with backoff/jitter until reconnected, max_retries is exhausted, or close() cancels recovery.
    Blocking,
}

/// NetworkManager handles reliable connection establishment with retries.
pub struct NetworkManager {
    pub max_retries: isize, // Supports -1 for infinite retries
    pub base_delay: Duration,
    pub max_delay: Duration,
    pub connect_timeout: Duration,
    pub backoff: f64,
    pub jitter: f64, // 0.0 to 1.0
    pub on_error: OptionalHandler,
    pub logger: Arc<dyn Logger>,
    pub app_config: Option<Arc<std::sync::Mutex<crate::config::loader::AppConfig>>>,
    pub dialer: Option<TransportDialer>,
    pub use_raw_tcp: bool,
    pub reconnect_mode: Option<ReconnectMode>,
}

pub struct OptionalHandler(pub Option<OnErrorHandler>);

//-----------------------------------------------------------------------------------------------

impl NetworkManager {
    pub fn new(
        max_retries: isize,
        base_delay_ms: u64,
        max_delay_ms: u64,
        connect_timeout_ms: u64,
        backoff: f64,
        jitter: f64,
    ) -> Self {
        Self::new_with_all(
            max_retries,
            base_delay_ms,
            max_delay_ms,
            connect_timeout_ms,
            backoff,
            jitter,
            None,
            None,
        )
    }

    // NOTE: This constructor exceeds the Clippy limit of 7 arguments.
    // We intentionally allow this to maintain 1:1 API parity with Go and Python.
    #[allow(clippy::too_many_arguments)]
    pub fn new_with_all(
        max_retries: isize,
        base_delay_ms: u64,
        max_delay_ms: u64,
        connect_timeout_ms: u64,
        backoff: f64,
        jitter: f64,
        on_error: Option<OnErrorHandler>,
        logger: Option<Arc<dyn Logger>>,
    ) -> Self {
        Self {
            max_retries,
            base_delay: Duration::from_millis(base_delay_ms),
            max_delay: Duration::from_millis(max_delay_ms),
            connect_timeout: Duration::from_millis(connect_timeout_ms),
            backoff,
            jitter,
            on_error: OptionalHandler(on_error),
            logger: ensure_safe_logger(logger),
            app_config: None,
            dialer: None,
            use_raw_tcp: false,
            reconnect_mode: None,
        }
    }

    /// Explicitly selects ReconnectMode::Background or ReconnectMode::Blocking for operational I/O recovery.
    pub fn with_reconnect_mode(mut self, mode: ReconnectMode) -> Self {
        self.reconnect_mode = Some(mode);
        self
    }

    /// Returns the effective operational reconnect behavior: explicit reconnect_mode if set,
    /// otherwise Background for max_retries == -1 and Blocking for finite max_retries >= 0.
    pub fn effective_reconnect_mode(&self) -> ReconnectMode {
        if let Some(mode) = self.reconnect_mode {
            return mode;
        }
        if self.max_retries == -1 {
            ReconnectMode::Background
        } else {
            ReconnectMode::Blocking
        }
    }

    /// Opts into raw unframed TCP mode explicitly (default transport is authoritative SafeSocket).
    pub fn with_raw_tcp(mut self) -> Self {
        self.use_raw_tcp = true;
        self
    }

    /// Installs a custom transport dialer (e.g. for deterministic tests).
    pub fn with_dialer(mut self, dialer: TransportDialer) -> Self {
        self.dialer = Some(dialer);
        self
    }

    pub async fn establish_connection_endpoint(
        &self,
        ep: &Endpoint,
    ) -> Result<Arc<dyn TransportConn>, Error> {
        if let Some(ref custom) = self.dialer {
            return custom(ep);
        }

        if self.use_raw_tcp {
            match tokio::time::timeout(self.connect_timeout, TcpStream::connect(&ep.address)).await {
                Ok(Ok(stream)) => return Ok(Arc::new(RawTcpTransportConn::new(stream))),
                Ok(Err(e)) => return Err(Error::Io(e)),
                Err(_) => {
                    return Err(Error::Io(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "Connect timeout",
                    )));
                }
            }
        }

        let mut dial_cfg = SafeSocketDialConfig {
            profile: ep.profile.clone(),
            address: ep.address.clone(),
            public_ip: ep.public_ip.clone(),
            handshake_timeout_ms: self.connect_timeout.as_millis().min(i32::MAX as u128) as i32,
            ..Default::default()
        };

        if let Some(ref ac_arc) = self.app_config
            && let Ok(ac) = ac_arc.lock()
        {
            let svc_name = ac.get_service_name();
            let local_tls = ac.get_local_tls_config(&svc_name);
            dial_cfg.cert_file = local_tls.cert_file;
            dial_cfg.key_file = local_tls.key_file;
            dial_cfg.ca_file = local_tls.ca_file;
            dial_cfg.verify_client = local_tls.verify_client;
            if let Some(mode_val) = ac.get_local("tls.mode").and_then(|v| v.as_str()) {
                dial_cfg.tls_mode = mode_val.trim().to_string();
            }
        }

        let dial_timeout = self.connect_timeout + Duration::from_millis(500);
        let fut = tokio::task::spawn_blocking(move || SafeSocketClientHandle::connect(&dial_cfg));
        match tokio::time::timeout(dial_timeout, fut).await {
            Ok(Ok(Ok(handle))) => Ok(Arc::new(SafeSocketTransportConn::new(handle))),
            Ok(Ok(Err(msg))) => Err(Error::Io(std::io::Error::other(msg))),
            Ok(Err(join_err)) => Err(Error::Io(std::io::Error::other(format!(
                "SafeSocket dial task failed: {}",
                join_err
            )))),
            Err(_) => Err(Error::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "SafeSocket connect timeout",
            ))),
        }
    }

    pub async fn establish_connection(&self, address: &str) -> Result<Arc<dyn TransportConn>, Error> {
        let ep = Endpoint::new(address.to_string(), String::new(), String::new(), "auto".to_string());
        self.establish_connection_endpoint(&ep).await
    }

    pub async fn establish_connection_raw(
        &self,
        ip: &str,
        port: &str,
    ) -> Result<Arc<dyn TransportConn>, Error> {
        let ep = Endpoint::new(ip.to_string(), port.to_string(), String::new(), "auto".to_string());
        self.establish_connection_endpoint(&ep).await
    }

    pub fn get_next_delay(&self, attempt: isize) -> Duration {
        let clamped_attempt = attempt.max(0) as i32;
        let mut current_delay = self.base_delay.as_secs_f64() * self.backoff.powi(clamped_attempt);
        if current_delay > self.max_delay.as_secs_f64() {
            current_delay = self.max_delay.as_secs_f64();
        }

        if self.jitter > 0.0 && current_delay > 0.0 {
            let jitter_val = rand::thread_rng().gen_range(0.0..(self.jitter * current_delay));
            current_delay += jitter_val;
            if current_delay > self.max_delay.as_secs_f64() {
                current_delay = self.max_delay.as_secs_f64();
            }
        }

        Duration::from_secs_f64(current_delay.max(0.0))
    }

    pub async fn connect_with_retry(
        self: Arc<Self>,
        ip: String,
        port: String,
    ) -> Result<ManagedConnection, Error> {
        let mc = ManagedConnection::new(ip, port, self.clone());

        let mut last_error = None;
        let mut last_warn: Option<std::time::Instant> = None;
        let mut suppressed_warns: u64 = 0;
        let mut i: isize = 0;

        while self.max_retries == -1 || i < self.max_retries {
            let attempt = i + 1;
            let ep = mc.current_endpoint();

            match self.establish_connection_endpoint(&ep).await {
                Ok(conn) => {
                    mc.set_transport(conn);
                    self.logger.logon(&format!("ManagedConnection: Connected to {}", ep.address));
                    return Ok(mc);
                }
                Err(e) => {
                    if let OptionalHandler(Some(ref hook)) = self.on_error {
                        hook(
                            attempt,
                            &e,
                            "NetworkManager",
                            &format!("Initial connection failure to {}", ep.address),
                        );
                    }

                    let sleep_duration = self.get_next_delay(i);
                    let now = std::time::Instant::now();
                    let should_warn = attempt == 1
                        || last_warn
                            .map(|prev| now.duration_since(prev) >= Duration::from_secs(30))
                            .unwrap_or(true);
                    if should_warn {
                        if suppressed_warns > 0 {
                            self.logger.warning(&format!(
                                "ManagedConnection: Initial connection to {} failed: {}. Retrying in {:?}... (suppressed {} intermediate retries)",
                                ep.address, e, sleep_duration, suppressed_warns
                            ));
                        } else {
                            self.logger.warning(&format!(
                                "ManagedConnection: Initial connection to {} failed: {}. Retrying in {:?}...",
                                ep.address, e, sleep_duration
                            ));
                        }
                        suppressed_warns = 0;
                        last_warn = Some(now);
                    } else {
                        suppressed_warns += 1;
                        self.logger.debug(&format!(
                            "ManagedConnection: Initial connection to {} failed: {}. Retrying in {:?}...",
                            ep.address, e, sleep_duration
                        ));
                    }
                    last_error = Some(e);
                    sleep(sleep_duration).await;
                    i += 1;
                }
            }
        }

        let ep = mc.current_endpoint();
        self.logger.error(&format!(
            "ManagedConnection: Failed to connect to {} after {} attempts (last error: {:?})",
            ep.address, self.max_retries, last_error
        ));
        Err(Error::MaxRetriesReached(format!(
            "Failed to connect to {} after {} attempts. Last error: {:?}",
            ep.address, self.max_retries, last_error
        )))
    }

    pub async fn connect_blocking(
        self: Arc<Self>,
        ip: String,
        port: String,
    ) -> ManagedConnection {
        let mc = ManagedConnection::new(ip.clone(), port.clone(), self.clone());
        if let Err(e) = mc.reconnect().await
            && let OptionalHandler(Some(ref handler)) = self.on_error
        {
            handler(1, &e, "NetworkManager", &format!("Failed to connect to {}:{}", ip, port));
        }
        mc
    }

    pub fn connect_non_blocking(self: Arc<Self>, ip: String, port: String) -> ManagedConnection {
        let mc = ManagedConnection::new(ip, port, self);
        let mc_clone = mc.clone();

        tokio::spawn(async move {
            if let Err(e) = mc_clone.reconnect().await {
                let (cur_ip, cur_port) = mc_clone.get_endpoint().await;
                if let OptionalHandler(Some(ref handler)) = mc_clone.nm.on_error {
                    handler(
                        1,
                        &e,
                        "NetworkManager",
                        &format!("Failed to connect to {}:{}", cur_ip, cur_port),
                    );
                }
            }
        });

        mc
    }

    pub async fn connect(
        self: Arc<Self>,
        ip: String,
        port: String,
        mode: ConnectionMode,
    ) -> ManagedConnection {
        match mode {
            ConnectionMode::Blocking => {
                match self.clone().connect_with_retry(ip.clone(), port.clone()).await {
                    Ok(mc) => mc,
                    Err(_) => ManagedConnection::new(ip, port, self.clone()),
                }
            }
            ConnectionMode::NonBlocking => self.connect_non_blocking(ip, port),
            ConnectionMode::Indefinite => {
                let mc = ManagedConnection::new(ip.clone(), port.clone(), self.clone());
                if let Err(e) = mc.reconnect_with_limit(-1).await
                    && let OptionalHandler(Some(ref handler)) = self.on_error
                {
                    handler(1, &e, "NetworkManager", &format!("Failed to connect to {}:{}", ip, port));
                }
                mc
            }
        }
    }

    pub async fn connect_capability(
        self: Arc<Self>,
        capability: &str,
        mode: ConnectionMode,
    ) -> Result<ManagedConnection, Error> {
        let ac = self.app_config.as_ref().ok_or_else(|| {
            Error::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("NetworkManager: AppConfig is None, cannot resolve capability '{}'", capability),
            ))
        })?;

        let (ip, port, public_ip, profile) = {
            let ac_guard = ac.lock().unwrap();
            let addr = ac_guard.get_listen_addr(capability).map_err(|e| {
                Error::Io(std::io::Error::new(std::io::ErrorKind::NotFound, e))
            })?;
            let parts: Vec<&str> = addr.rsplitn(2, ':').collect();
            if parts.len() != 2 {
                return Err(Error::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("Invalid address '{}' for capability '{}'", addr, capability),
                )));
            }
            let cap_profile = ac_guard
                .get_value(&format!("capabilities.{}.profile", capability))
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let transport_profile = match cap_profile {
                Some(p) => p,
                None => {
                    let p = ac_guard.profile.as_str();
                    if matches!(p, "" | "standalone" | "test" | "staging" | "production" | "default") {
                        "auto".to_string()
                    } else {
                        p.to_string()
                    }
                }
            };
            (
                parts[1].to_string(),
                parts[0].to_string(),
                ac_guard.get_public_ip(),
                transport_profile,
            )
        };

        let ep = Endpoint::new(ip, port, public_ip, profile);
        let mut mc = ManagedConnection::new_with_endpoint(ep, self.clone());
        mc.app_config = Some(ac.clone());
        mc.capability = Some(capability.to_string());

        match mode {
            ConnectionMode::NonBlocking => {
                let mc_clone = mc.clone();
                tokio::spawn(async move {
                    let _ = mc_clone.reconnect().await;
                });
                Ok(mc)
            }
            _ => {
                mc.reconnect().await?;
                Ok(mc)
            }
        }
    }
}

//-----------------------------------------------------------------------------------------------
// Strategies

impl NetworkManager {
    /// NewWithConfig creates a manager configured with AppConfig capability resolution.
    /// Defaults to infinite retries (-1) for 1:1 parity with Go NewNetworkManager & Python.
    pub fn new_with_config(
        ac: Arc<std::sync::Mutex<crate::config::loader::AppConfig>>,
        logger: Option<Arc<dyn Logger>>,
    ) -> Arc<Self> {
        let resolved_logger = match logger {
            Some(l) => ensure_safe_logger(Some(l)),
            None => ac
                .lock()
                .map(|g| g.logger.clone())
                .unwrap_or_else(|_| ensure_safe_logger(None)),
        };
        Arc::new(Self {
            max_retries: -1,
            base_delay: Duration::from_millis(200),
            max_delay: Duration::from_millis(5000),
            connect_timeout: Duration::from_millis(2000),
            backoff: 2.0,
            jitter: 0.2,
            on_error: OptionalHandler(None),
            logger: resolved_logger,
            app_config: Some(ac),
            dialer: None,
            use_raw_tcp: false,
            reconnect_mode: None,
        })
    }

    /// NewCriticalStrategy creates a manager configured for critical services:
    /// Infinite retries, aggressive backoff.
    pub fn new_critical(logger: Option<Arc<dyn Logger>>) -> Arc<Self> {
        new_network_manager_with_all(-1, 200, 10000, 5000, 2.0, 0.2, None, logger)
    }

    /// NewStandardStrategy creates a manager for standard services:
    /// Limited retries, moderate backoff.
    pub fn new_standard(logger: Option<Arc<dyn Logger>>) -> Arc<Self> {
        new_network_manager_with_all(10, 500, 30000, 5000, 1.5, 0.1, None, logger)
    }

    /// NewPerformanceStrategy creates a manager for high-performance services:
    /// Short timeouts, low delay, background reconnection.
    pub fn new_performance(logger: Option<Arc<dyn Logger>>) -> Arc<Self> {
        new_network_manager_with_all(-1, 100, 2000, 1000, 1.2, 0.1, None, logger)
    }
}

pub fn new_network_manager(
    max_retries: isize,
    base_delay_ms: u64,
    max_delay_ms: u64,
    connect_timeout_ms: u64,
    backoff: f64,
    jitter: f64,
) -> Arc<NetworkManager> {
    Arc::new(NetworkManager::new(
        max_retries,
        base_delay_ms,
        max_delay_ms,
        connect_timeout_ms,
        backoff,
        jitter,
    ))
}

#[allow(clippy::too_many_arguments)]
pub fn new_network_manager_with_all(
    max_retries: isize,
    base_delay_ms: u64,
    max_delay_ms: u64,
    connect_timeout_ms: u64,
    backoff: f64,
    jitter: f64,
    on_error: Option<OnErrorHandler>,
    logger: Option<Arc<dyn Logger>>,
) -> Arc<NetworkManager> {
    Arc::new(NetworkManager::new_with_all(
        max_retries,
        base_delay_ms,
        max_delay_ms,
        connect_timeout_ms,
        backoff,
        jitter,
        on_error,
        logger,
    ))
}

//-----------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conn_manager::connection::{TransportFuture, TransportWriteError};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct PartialWriteMockConn {
        writes: Arc<AtomicUsize>,
        closed: Arc<AtomicUsize>,
    }

    impl TransportConn for PartialWriteMockConn {
        fn write_frame<'a>(
            &'a self,
            _data: &'a [u8],
        ) -> TransportFuture<'a, Result<usize, TransportWriteError>> {
            let writes = self.writes.clone();
            Box::pin(async move {
                writes.fetch_add(1, Ordering::SeqCst);
                Err(TransportWriteError {
                    bytes_written: 3,
                    delivery_unknown: true,
                    error: Error::Io(std::io::Error::new(
                        std::io::ErrorKind::BrokenPipe,
                        "mid-frame broken pipe",
                    )),
                })
            })
        }

        fn read_frame<'a>(&'a self, _max_length: usize) -> TransportFuture<'a, Result<Vec<u8>, Error>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn close_conn(&self) {
            self.closed.fetch_add(1, Ordering::SeqCst);
        }

        fn transport_kind(&self) -> &'static str {
            "SAFESOCKET"
        }
    }

    #[tokio::test]
    async fn test_connect_non_blocking_returns_immediately() {
        let nm = new_network_manager(5, 100, 1000, 500, 2.0, 0.0);
        let start = std::time::Instant::now();
        let _mc = nm.connect_non_blocking("127.0.0.1".to_string(), "9999".to_string());
        let elapsed = start.elapsed();
        assert!(elapsed.as_millis() < 100, "connect_non_blocking took too long: {:?}", elapsed);
    }

    #[tokio::test]
    async fn test_on_error_unified_hook() {
        let retry_count = Arc::new(AtomicUsize::new(0));
        let last_attempt = Arc::new(AtomicUsize::new(0));

        let rc_clone = retry_count.clone();
        let la_clone = last_attempt.clone();

        let on_error = Arc::new(
            move |attempt, _err: &(dyn std::error::Error + Send + Sync), _src: &str, _msg: &str| {
                rc_clone.fetch_add(1, Ordering::SeqCst);
                la_clone.store(attempt as usize, Ordering::SeqCst);
            },
        );

        let nm = new_network_manager_with_all(2, 10, 100, 50, 1.0, 0.0, Some(on_error), None);
        let _result = nm
            .clone()
            .connect_with_retry("127.0.0.1".to_string(), "9999".to_string())
            .await;

        assert_eq!(retry_count.load(Ordering::SeqCst), 2);
        assert_eq!(last_attempt.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn test_strategies_presets() {
        let nm_crit = NetworkManager::new_critical(None);
        assert_eq!(nm_crit.max_retries, -1);
        assert_eq!(nm_crit.jitter, 0.2);

        let nm_std = NetworkManager::new_standard(None);
        assert_eq!(nm_std.max_retries, 10);

        let nm_perf = NetworkManager::new_performance(None);
        assert_eq!(nm_perf.base_delay.as_millis(), 100);
    }

    #[tokio::test]
    async fn test_unified_connect() {
        let nm = new_network_manager(2, 10, 50, 50, 1.0, 0.0);
        let ip = "127.0.0.1".to_string();
        let port = "9999".to_string();

        // Test NonBlocking
        let start = std::time::Instant::now();
        let _mc = nm
            .clone()
            .connect(ip.clone(), port.clone(), ConnectionMode::NonBlocking)
            .await;
        let elapsed = start.elapsed();
        assert!(elapsed.as_millis() < 50, "connect(Mode::NonBlocking) took too long: {:?}", elapsed);

        // Test Indefinite
        let error_count = Arc::new(AtomicUsize::new(0));
        let ec_clone = error_count.clone();

        let on_error = Arc::new(
            move |_attempt, _err: &(dyn std::error::Error + Send + Sync), _src: &str, _msg: &str| {
                ec_clone.fetch_add(1, Ordering::SeqCst);
            },
        );

        let nm_indef = new_network_manager_with_all(2, 10, 50, 50, 1.0, 0.0, Some(on_error), None);

        tokio::spawn(async move {
            nm_indef.connect(ip, port, ConnectionMode::Indefinite).await;
        });

        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(error_count.load(Ordering::SeqCst) > 2);
    }

    #[tokio::test]
    async fn test_managed_connection_reconnect_max_retries() {
        let dial_count = Arc::new(AtomicUsize::new(0));
        let dc_clone = dial_count.clone();
        let error_count = Arc::new(AtomicUsize::new(0));
        let ec_clone = error_count.clone();

        let on_error = Arc::new(
            move |_attempt, _err: &(dyn std::error::Error + Send + Sync), _src: &str, _msg: &str| {
                ec_clone.fetch_add(1, Ordering::SeqCst);
            },
        );

        let dialer: TransportDialer = Arc::new(move |_ep| {
            dc_clone.fetch_add(1, Ordering::SeqCst);
            Err(Error::Io(std::io::Error::new(
                std::io::ErrorKind::ConnectionRefused,
                "refused",
            )))
        });

        let nm = Arc::new(
            NetworkManager::new_with_all(2, 10, 50, 50, 1.0, 0.0, Some(on_error), None)
                .with_dialer(dialer),
        );

        let mc = nm
            .clone()
            .connect("127.0.0.1".to_string(), "9999".to_string(), ConnectionMode::Blocking)
            .await;

        let res = mc.write(b"hello").await;
        assert!(res.is_err());
        match res.unwrap_err() {
            Error::MaxRetriesReached(_) => {}
            other => panic!("Expected MaxRetriesReached error, got {:?}", other),
        }

        // Exact attempt parity with Go: 2 dial attempts on Blocking connect + 2 dial attempts on write = 4 total dials.
        assert_eq!(dial_count.load(Ordering::SeqCst), 4);
        assert_eq!(error_count.load(Ordering::SeqCst), 4);
    }

    #[tokio::test]
    async fn test_partial_write_does_not_replay_corrupted_frame() {
        let writes = Arc::new(AtomicUsize::new(0));
        let closed = Arc::new(AtomicUsize::new(0));
        let dials = Arc::new(AtomicUsize::new(0));

        let w_clone = writes.clone();
        let c_clone = closed.clone();
        let d_clone = dials.clone();

        let dialer: TransportDialer = Arc::new(move |_ep| {
            d_clone.fetch_add(1, Ordering::SeqCst);
            Ok(Arc::new(PartialWriteMockConn {
                writes: w_clone.clone(),
                closed: c_clone.clone(),
            }))
        });

        let nm = Arc::new(NetworkManager::new(3, 10, 50, 100, 1.0, 0.0).with_dialer(dialer));
        let mc = nm
            .connect_with_retry("127.0.0.1".to_string(), "9090".to_string())
            .await
            .expect("initial connect");

        let err = mc.write(b"framed-payload").await.expect_err("partial write must fail");
        assert!(err.to_string().contains("partial write"));
        assert_eq!(writes.load(Ordering::SeqCst), 1, "must NOT replay after partial write");
        assert_eq!(dials.load(Ordering::SeqCst), 1, "must NOT auto-redial after partial write");
        assert!(closed.load(Ordering::SeqCst) >= 1, "corrupted socket must be closed");
        assert!(!mc.is_connected(), "socket must be invalidated");
    }

    #[tokio::test]
    async fn test_connect_capability_resolution() {
        let yaml_str = r#"
common:
  name: test-app
  public_ip: "198.51.100.1"
capabilities:
  log-server:
    ip: "127.0.0.1"
    port: "8080"
"#;
        let data: serde_yml::Value = serde_yml::from_str(yaml_str).unwrap();
        let ac = Arc::new(std::sync::Mutex::new(crate::config::loader::AppConfig::from_value(data)));
        let nm = NetworkManager::new_with_config(ac, None);
        assert_eq!(nm.max_retries, -1, "new_with_config must default to infinite retries (-1)");

        let mc_res = nm.connect_capability("log-server", ConnectionMode::NonBlocking).await;
        assert!(mc_res.is_ok());
        let mc = mc_res.unwrap();
        let (ip, port) = mc.get_endpoint().await;
        assert_eq!(ip, "127.0.0.1");
        assert_eq!(port, "8080");
        assert_eq!(mc.capability, Some("log-server".to_string()));
        mc.close().await;
    }

    struct DuplexMockConn {
        fail_recv: bool,
        block_recv: bool,
        payload: Vec<u8>,
        recv_calls: Arc<AtomicUsize>,
        write_calls: Arc<AtomicUsize>,
        closed: Arc<AtomicUsize>,
        recv_entered: Arc<tokio::sync::Notify>,
        close_notify: Arc<tokio::sync::Notify>,
    }

    impl TransportConn for DuplexMockConn {
        fn write_frame<'a>(
            &'a self,
            data: &'a [u8],
        ) -> TransportFuture<'a, Result<usize, TransportWriteError>> {
            let writes = self.write_calls.clone();
            let len = data.len();
            Box::pin(async move {
                writes.fetch_add(1, Ordering::SeqCst);
                Ok(len)
            })
        }

        fn read_frame<'a>(&'a self, _max_length: usize) -> TransportFuture<'a, Result<Vec<u8>, Error>> {
            let calls = self.recv_calls.clone();
            let fail = self.fail_recv;
            let block = self.block_recv;
            let payload = self.payload.clone();
            let entered = self.recv_entered.clone();
            let notify = self.close_notify.clone();
            Box::pin(async move {
                calls.fetch_add(1, Ordering::SeqCst);
                if block {
                    entered.notify_one();
                    notify.notified().await;
                    return Err(Error::NoConnection("mock closed".to_string()));
                }
                if fail {
                    return Err(Error::Io(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "remote EOF",
                    )));
                }
                Ok(payload)
            })
        }

        fn close_conn(&self) {
            self.closed.fetch_add(1, Ordering::SeqCst);
            self.close_notify.notify_waiters();
        }

        fn transport_kind(&self) -> &'static str {
            "SAFESOCKET"
        }
    }

    #[tokio::test]
    async fn test_receive_failure_invalidates_and_reconnects_without_stale_reuse() {
        let dials = Arc::new(AtomicUsize::new(0));
        let recv1 = Arc::new(AtomicUsize::new(0));
        let closed1 = Arc::new(AtomicUsize::new(0));

        let d_clone = dials.clone();
        let r1 = recv1.clone();
        let c1 = closed1.clone();

        let dialer: TransportDialer = Arc::new(move |_ep| {
            let idx = d_clone.fetch_add(1, Ordering::SeqCst);
            if idx == 0 {
                Ok(Arc::new(DuplexMockConn {
                    fail_recv: true,
                    block_recv: false,
                    payload: Vec::new(),
                    recv_calls: r1.clone(),
                    write_calls: Arc::new(AtomicUsize::new(0)),
                    closed: c1.clone(),
                    recv_entered: Arc::new(tokio::sync::Notify::new()),
                    close_notify: Arc::new(tokio::sync::Notify::new()),
                }))
            } else {
                Ok(Arc::new(DuplexMockConn {
                    fail_recv: false,
                    block_recv: false,
                    payload: b"recovered-rust".to_vec(),
                    recv_calls: Arc::new(AtomicUsize::new(0)),
                    write_calls: Arc::new(AtomicUsize::new(0)),
                    closed: Arc::new(AtomicUsize::new(0)),
                    recv_entered: Arc::new(tokio::sync::Notify::new()),
                    close_notify: Arc::new(tokio::sync::Notify::new()),
                }))
            }
        });

        let nm = Arc::new(NetworkManager::new(3, 5, 20, 50, 1.0, 0.0).with_dialer(dialer));
        let mc = nm
            .connect_with_retry("127.0.0.1".to_string(), "9300".to_string())
            .await
            .expect("initial connect");

        // Receive fails -> returns original EOF error without silent retry, closes & invalidates conn1
        let err = mc.receive(4096).await.expect_err("expected EOF");
        assert!(err.to_string().contains("remote EOF"));
        assert_eq!(closed1.load(Ordering::SeqCst), 1);
        assert!(!mc.is_connected());
        assert_eq!(dials.load(Ordering::SeqCst), 1);

        // Next receive reconnects onto conn2 without touching stale conn1 again
        let frame = mc.receive(4096).await.expect("expected recovered frame");
        assert_eq!(frame, b"recovered-rust");
        assert_eq!(dials.load(Ordering::SeqCst), 2);
        assert_eq!(recv1.load(Ordering::SeqCst), 1);
        mc.close().await;
    }

    #[tokio::test]
    async fn test_concurrent_receive_write_and_close_interrupts_blocked_receive() {
        let entered = Arc::new(tokio::sync::Notify::new());
        let writes = Arc::new(AtomicUsize::new(0));
        let closed = Arc::new(AtomicUsize::new(0));

        let e_clone = entered.clone();
        let w_clone = writes.clone();
        let c_clone = closed.clone();

        let dialer: TransportDialer = Arc::new(move |_ep| {
            Ok(Arc::new(DuplexMockConn {
                fail_recv: false,
                block_recv: true,
                payload: Vec::new(),
                recv_calls: Arc::new(AtomicUsize::new(0)),
                write_calls: w_clone.clone(),
                closed: c_clone.clone(),
                recv_entered: e_clone.clone(),
                close_notify: Arc::new(tokio::sync::Notify::new()),
            }))
        });

        let nm = Arc::new(NetworkManager::new(2, 5, 20, 50, 1.0, 0.0).with_dialer(dialer));
        let mc = nm
            .connect_with_retry("127.0.0.1".to_string(), "9301".to_string())
            .await
            .expect("initial connect");

        let mc_reader = mc.clone();
        let reader_handle = tokio::spawn(async move { mc_reader.receive(4096).await });
        entered.notified().await;

        // Concurrent write succeeds while receive is blocked
        let n = mc.write(b"duplex-ok").await.expect("concurrent write");
        assert_eq!(n, 9);
        assert_eq!(writes.load(Ordering::SeqCst), 1);

        let start = std::time::Instant::now();
        mc.close().await;
        let res = tokio::time::timeout(Duration::from_millis(400), reader_handle)
            .await
            .expect("close must interrupt blocked receive")
            .expect("join ok");
        assert!(res.is_err());
        assert!(start.elapsed() < Duration::from_millis(300));
        assert!(closed.load(Ordering::SeqCst) >= 1);
        assert!(!mc.is_connected());
    }

    #[tokio::test]
    async fn test_reconnect_mode_blocking_vs_background_and_close_cancellation() {
        // 1. Explicit Blocking with max_retries == -1 waits until recovered
        let attempts = Arc::new(AtomicUsize::new(0));
        let a_clone = attempts.clone();
        let dialer: TransportDialer = Arc::new(move |_ep| {
            if a_clone.fetch_add(1, Ordering::SeqCst) < 2 {
                return Err(Error::Io(std::io::Error::new(
                    std::io::ErrorKind::ConnectionRefused,
                    "starting",
                )));
            }
            Ok(Arc::new(DuplexMockConn {
                fail_recv: false,
                block_recv: false,
                payload: b"ok".to_vec(),
                recv_calls: Arc::new(AtomicUsize::new(0)),
                write_calls: Arc::new(AtomicUsize::new(0)),
                closed: Arc::new(AtomicUsize::new(0)),
                recv_entered: Arc::new(tokio::sync::Notify::new()),
                close_notify: Arc::new(tokio::sync::Notify::new()),
            }))
        });

        let nm_blk = Arc::new(
            NetworkManager::new(-1, 10, 20, 50, 1.0, 0.0)
                .with_reconnect_mode(ReconnectMode::Blocking)
                .with_dialer(dialer),
        );
        assert_eq!(nm_blk.effective_reconnect_mode(), ReconnectMode::Blocking);
        let mc_blk = ManagedConnection::new("127.0.0.1".to_string(), "9302".to_string(), nm_blk);
        let n = mc_blk.write(b"ready").await.expect("blocking write should recover");
        assert_eq!(n, 5);
        assert_eq!(attempts.load(Ordering::SeqCst), 3);
        mc_blk.close().await;

        // 2. Blocking mode cancels immediately on close() during long retry sleep
        let first_dial = Arc::new(tokio::sync::Notify::new());
        let fd_clone = first_dial.clone();
        let offline_dialer: TransportDialer = Arc::new(move |_ep| {
            fd_clone.notify_one();
            Err(Error::Io(std::io::Error::new(
                std::io::ErrorKind::ConnectionRefused,
                "offline",
            )))
        });
        let nm_cancel = Arc::new(
            NetworkManager::new(-1, 2000, 2000, 50, 1.0, 0.0)
                .with_reconnect_mode(ReconnectMode::Blocking)
                .with_dialer(offline_dialer),
        );
        let mc_cancel = ManagedConnection::new("127.0.0.1".to_string(), "9303".to_string(), nm_cancel);
        let mc_writer = mc_cancel.clone();
        let writer = tokio::spawn(async move { mc_writer.write(b"cancel").await });
        first_dial.notified().await;
        tokio::time::sleep(Duration::from_millis(15)).await;

        let c_start = std::time::Instant::now();
        mc_cancel.close().await;
        let w_res = tokio::time::timeout(Duration::from_millis(400), writer)
            .await
            .expect("close must cancel blocking sleep")
            .expect("join ok");
        assert!(w_res.is_err());
        assert!(c_start.elapsed() < Duration::from_millis(300));

        // 3. Default Background with max_retries == -1 fast-fails write & receive without blocking
        let bg_dials = Arc::new(AtomicUsize::new(0));
        let bg_d_clone = bg_dials.clone();
        let bg_dialer: TransportDialer = Arc::new(move |_ep| {
            bg_d_clone.fetch_add(1, Ordering::SeqCst);
            Err(Error::Io(std::io::Error::new(
                std::io::ErrorKind::ConnectionRefused,
                "offline",
            )))
        });
        let nm_bg = Arc::new(
            NetworkManager::new(2, 10, 20, 50, 1.0, 0.0)
                .with_reconnect_mode(ReconnectMode::Background)
                .with_dialer(bg_dialer),
        );
        assert_eq!(nm_bg.effective_reconnect_mode(), ReconnectMode::Background);
        let mc_bg = ManagedConnection::new("127.0.0.1".to_string(), "9304".to_string(), nm_bg);
        let bg_start = std::time::Instant::now();
        assert!(mc_bg.receive(1024).await.is_err());
        assert!(bg_start.elapsed() < Duration::from_millis(150));
        tokio::time::sleep(Duration::from_millis(100)).await;
        // 1 immediate dial_once + 2 bounded background retries = 3 total dials
        assert_eq!(bg_dials.load(Ordering::SeqCst), 3);
        mc_bg.close().await;
    }
}
