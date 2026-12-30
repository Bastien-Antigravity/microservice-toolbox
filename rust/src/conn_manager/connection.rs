// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Represents a resilient, auto-reconnecting SafeSocket-backed network connection
// with exponential backoff, partial-write non-replay guards, full-duplex I/O,
// and WireTap per-connection SAFESOCKET telemetry.
//
// DATA FLOW:
// 1. Input: Target Endpoint or AppConfig capability, outbound/inbound frame payloads.
// 2. Logic: Manages active TransportConn behind lock-free Arc cloning, enforces
//    partial-write non-replay semantics, and emits WireTap lifecycle/frame events.
// 3. Output: Reliable framed I/O over SafeSocket with bounded or infinite recovery.
//
// KEY PARAMETERS:
// - endpoint: Immutable destination coordinates refreshed from AppConfig on reconnect.
// - current_conn: Shared atomic-style RwLock slot holding the active TransportConn.
// -----------------------------------------------------------------------------

use crate::conn_manager::errors::Error;
use crate::conn_manager::manager::{NetworkManager, ReconnectMode};
use crate::conn_manager::safesock_ffi::{
    SafeSocketClientHandle, WriteStatus, normalize_transport_profile,
};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{Mutex, Notify};
use tokio::time::sleep;

//-----------------------------------------------------------------------------------------------

#[derive(Debug)]
pub struct TransportWriteError {
    pub bytes_written: usize,
    pub delivery_unknown: bool,
    pub error: Error,
}

pub type TransportFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub trait TransportConn: Send + Sync {
    fn write_frame<'a>(&'a self, data: &'a [u8]) -> TransportFuture<'a, Result<usize, TransportWriteError>>;
    fn read_frame<'a>(&'a self, max_length: usize) -> TransportFuture<'a, Result<Vec<u8>, Error>>;
    fn close_conn(&self);
    fn transport_kind(&self) -> &'static str;
}

//-----------------------------------------------------------------------------------------------

pub struct SafeSocketTransportConn {
    handle: Arc<SafeSocketClientHandle>,
}

impl SafeSocketTransportConn {
    pub fn new(handle: SafeSocketClientHandle) -> Self {
        Self {
            handle: Arc::new(handle),
        }
    }
}

impl TransportConn for SafeSocketTransportConn {
    fn write_frame<'a>(&'a self, data: &'a [u8]) -> TransportFuture<'a, Result<usize, TransportWriteError>> {
        let handle = self.handle.clone();
        let payload = data.to_vec();
        Box::pin(async move {
            let res = tokio::task::spawn_blocking(move || handle.send_with_outcome(&payload)).await;
            match res {
                Ok(Ok(n)) => Ok(n),
                Ok(Err(ffi_err)) => Err(TransportWriteError {
                    bytes_written: ffi_err.bytes_written,
                    delivery_unknown: ffi_err.status == WriteStatus::DeliveryUnknown,
                    error: if ffi_err.status == WriteStatus::DeliveryUnknown {
                        Error::DeliveryUnknown(ffi_err.message)
                    } else {
                        Error::WriteFailed(ffi_err.message)
                    },
                }),
                Err(join_err) => Err(TransportWriteError {
                    bytes_written: 0,
                    delivery_unknown: false,
                    error: Error::WriteFailed(format!("SafeSocket send task failed: {}", join_err)),
                }),
            }
        })
    }

    fn read_frame<'a>(&'a self, max_length: usize) -> TransportFuture<'a, Result<Vec<u8>, Error>> {
        let handle = self.handle.clone();
        Box::pin(async move {
            let res = tokio::task::spawn_blocking(move || handle.receive(max_length)).await;
            match res {
                Ok(Ok(buf)) => Ok(buf),
                Ok(Err(msg)) => Err(Error::Io(std::io::Error::other(msg))),
                Err(join_err) => Err(Error::Io(std::io::Error::other(format!(
                    "SafeSocket receive task failed: {}",
                    join_err
                )))),
            }
        })
    }

    fn close_conn(&self) {
        self.handle.close();
    }

    fn transport_kind(&self) -> &'static str {
        "SAFESOCKET"
    }
}

//-----------------------------------------------------------------------------------------------

pub struct RawTcpTransportConn {
    reader: Mutex<Option<OwnedReadHalf>>,
    writer: Mutex<Option<OwnedWriteHalf>>,
    closed: AtomicBool,
    close_notify: Notify,
}

impl RawTcpTransportConn {
    pub fn new(stream: TcpStream) -> Self {
        let (r, w) = stream.into_split();
        Self {
            reader: Mutex::new(Some(r)),
            writer: Mutex::new(Some(w)),
            closed: AtomicBool::new(false),
            close_notify: Notify::new(),
        }
    }
}

impl TransportConn for RawTcpTransportConn {
    fn write_frame<'a>(&'a self, data: &'a [u8]) -> TransportFuture<'a, Result<usize, TransportWriteError>> {
        Box::pin(async move {
            if self.closed.load(Ordering::Acquire) {
                return Err(TransportWriteError {
                    bytes_written: 0,
                    delivery_unknown: false,
                    error: Error::NoConnection("Raw TCP stream is closed".to_string()),
                });
            }
            let mut guard = self.writer.lock().await;
            let Some(writer) = guard.as_mut() else {
                return Err(TransportWriteError {
                    bytes_written: 0,
                    delivery_unknown: false,
                    error: Error::NoConnection("Raw TCP stream is closed".to_string()),
                });
            };
            let mut written = 0usize;
            while written < data.len() {
                match writer.write(&data[written..]).await {
                    Ok(0) => {
                        return Err(TransportWriteError {
                            bytes_written: written,
                            delivery_unknown: written > 0,
                            error: Error::Io(std::io::Error::new(
                                std::io::ErrorKind::WriteZero,
                                "failed to write whole buffer",
                            )),
                        });
                    }
                    Ok(n) => written += n,
                    Err(e) => {
                        return Err(TransportWriteError {
                            bytes_written: written,
                            delivery_unknown: written > 0,
                            error: Error::Io(e),
                        });
                    }
                }
            }
            Ok(written)
        })
    }

    fn read_frame<'a>(&'a self, max_length: usize) -> TransportFuture<'a, Result<Vec<u8>, Error>> {
        Box::pin(async move {
            if self.closed.load(Ordering::Acquire) {
                return Err(Error::NoConnection("Raw TCP stream is closed".to_string()));
            }
            let mut guard = self.reader.lock().await;
            let Some(reader) = guard.as_mut() else {
                return Err(Error::NoConnection("Raw TCP stream is closed".to_string()));
            };
            let mut buf = vec![0u8; max_length];
            let n = tokio::select! {
                biased;
                _ = self.close_notify.notified() => {
                    *guard = None;
                    return Err(Error::NoConnection("Raw TCP stream closed".to_string()));
                }
                res = reader.read(&mut buf) => res.map_err(Error::Io)?,
            };
            if n == 0 {
                return Err(Error::Io(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "peer closed TCP connection",
                )));
            }
            buf.truncate(n);
            Ok(buf)
        })
    }

    fn close_conn(&self) {
        self.closed.store(true, Ordering::Release);
        self.close_notify.notify_waiters();
        if let Ok(mut w) = self.writer.try_lock() {
            *w = None;
        }
        if let Ok(mut r) = self.reader.try_lock() {
            *r = None;
        }
    }

    fn transport_kind(&self) -> &'static str {
        "TCP"
    }
}

//-----------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Endpoint {
    pub ip: String,
    pub port: String,
    pub public_ip: String,
    pub profile: String,
    pub address: String,
    pub wiretap_framing: String,
}

impl Endpoint {
    pub fn new(ip: String, port: String, public_ip: String, profile: String) -> Self {
        let address = if port.is_empty() {
            ip.clone()
        } else {
            let trimmed = ip.trim_start_matches('[').trim_end_matches(']');
            if trimmed.contains(':') {
                format!("[{}]:{}", trimmed, port)
            } else {
                format!("{}:{}", trimmed, port)
            }
        };
        let wiretap_framing = format!("SafeSocket/TCP ({})", normalize_transport_profile(&profile));
        Self {
            ip,
            port,
            public_ip,
            profile,
            address,
            wiretap_framing,
        }
    }
}

//-----------------------------------------------------------------------------------------------

#[derive(Clone)]
/// ManagedConnection wraps a SafeSocket (or explicit custom/raw) transport and handles
/// automated recovery, full-duplex read/write separation, and WireTap telemetry.
pub struct ManagedConnection {
    pub endpoint: Arc<RwLock<Arc<Endpoint>>>,
    pub nm: Arc<NetworkManager>,
    pub app_config: Option<Arc<std::sync::Mutex<crate::config::loader::AppConfig>>>,
    pub capability: Option<String>,
    current_conn: Arc<RwLock<Option<Arc<dyn TransportConn>>>>,
    closed: Arc<AtomicBool>,
    close_notify: Arc<Notify>,
    dial_mu: Arc<Mutex<()>>,
    reconnecting: Arc<Mutex<()>>,
    write_mu: Arc<Mutex<()>>,
    read_mu: Arc<Mutex<()>>,
    reconnecting_bg: Arc<AtomicBool>,
    bg_task: Arc<std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>>,
    warn_state: Arc<std::sync::Mutex<(Option<Instant>, u64)>>,
}

impl ManagedConnection {
    pub fn new(ip: String, port: String, nm: Arc<NetworkManager>) -> Self {
        Self::new_with_endpoint(Endpoint::new(ip, port, String::new(), "auto".to_string()), nm)
    }

    pub fn new_with_endpoint(ep: Endpoint, nm: Arc<NetworkManager>) -> Self {
        let app_config = nm.app_config.clone();
        Self {
            endpoint: Arc::new(RwLock::new(Arc::new(ep))),
            nm,
            app_config,
            capability: None,
            current_conn: Arc::new(RwLock::new(None)),
            closed: Arc::new(AtomicBool::new(false)),
            close_notify: Arc::new(Notify::new()),
            dial_mu: Arc::new(Mutex::new(())),
            reconnecting: Arc::new(Mutex::new(())),
            write_mu: Arc::new(Mutex::new(())),
            read_mu: Arc::new(Mutex::new(())),
            reconnecting_bg: Arc::new(AtomicBool::new(false)),
            bg_task: Arc::new(std::sync::Mutex::new(None)),
            warn_state: Arc::new(std::sync::Mutex::new((None, 0))),
        }
    }

    pub async fn update_endpoint(&self, new_ip: String, new_port: String) {
        self.swap_endpoint(new_ip, new_port);
    }

    pub fn swap_endpoint(&self, new_ip: String, new_port: String) {
        let mut ep_guard = self.endpoint.write().unwrap();
        let next = Endpoint::new(new_ip, new_port, ep_guard.public_ip.clone(), ep_guard.profile.clone());
        *ep_guard = Arc::new(next);
    }

    pub async fn get_endpoint(&self) -> (String, String) {
        let ep = self.endpoint.read().unwrap().clone();
        (ep.ip.clone(), ep.port.clone())
    }

    pub async fn endpoint(&self) -> Endpoint {
        (**self.endpoint.read().unwrap()).clone()
    }

    pub fn current_endpoint(&self) -> Arc<Endpoint> {
        let mut ep = self.endpoint.read().unwrap().clone();
        if let (Some(ac), Some(cap)) = (&self.app_config, &self.capability)
            && let Ok(guard) = ac.lock()
            && let Ok(new_addr) = guard.get_listen_addr(cap)
            && new_addr != ep.address
        {
            let parts: Vec<&str> = new_addr.rsplitn(2, ':').collect();
            if parts.len() == 2 {
                drop(guard);
                self.swap_endpoint(parts[1].to_string(), parts[0].to_string());
                ep = self.endpoint.read().unwrap().clone();
            }
        }
        ep
    }

    pub async fn set_stream(&mut self, stream: TcpStream) {
        let conn: Arc<dyn TransportConn> = Arc::new(RawTcpTransportConn::new(stream));
        self.set_transport(conn);
    }

    pub fn set_transport(&self, conn: Arc<dyn TransportConn>) {
        let ep = self.endpoint.read().unwrap().clone();
        self.emit_connect_telemetry(&conn, &ep);
        let old = {
            let mut slot = self.current_conn.write().unwrap();
            slot.replace(conn)
        };
        if let Some(prev) = old {
            self.emit_disconnect_telemetry(&prev);
            prev.close_conn();
        }
    }

    pub fn is_connected(&self) -> bool {
        self.current_conn.read().unwrap().is_some()
    }

    fn load_conn(&self) -> Option<Arc<dyn TransportConn>> {
        self.current_conn.read().unwrap().clone()
    }

    fn wiretap_target(&self, ep: &Endpoint) -> String {
        if let Some(ref cap) = self.capability {
            return cap.clone();
        }
        ep.address.clone()
    }

    fn emit_connect_telemetry(&self, conn: &Arc<dyn TransportConn>, ep: &Endpoint) {
        if conn.transport_kind() != "SAFESOCKET" || !crate::wiretap::is_enabled() {
            return;
        }
        crate::wiretap::record_event_with_conn_delta(
            &crate::wiretap::get_local_service(),
            &self.wiretap_target(ep),
            "SAFESOCKET",
            &ep.wiretap_framing,
            "safesocket:lifecycle",
            "lifecycle",
            "outbound",
            Some("connect"),
            0,
            0.0,
            false,
            false,
            1,
        );
    }

    fn emit_disconnect_telemetry(&self, conn: &Arc<dyn TransportConn>) {
        if conn.transport_kind() != "SAFESOCKET" || !crate::wiretap::is_enabled() {
            return;
        }
        let ep = self.endpoint.read().unwrap().clone();
        crate::wiretap::record_event_with_conn_delta(
            &crate::wiretap::get_local_service(),
            &self.wiretap_target(&ep),
            "SAFESOCKET",
            &ep.wiretap_framing,
            "safesocket:lifecycle",
            "lifecycle",
            "outbound",
            Some("disconnect"),
            0,
            0.0,
            false,
            false,
            -1,
        );
    }

    fn emit_io_telemetry(
        &self,
        conn: &Arc<dyn TransportConn>,
        direction: &str,
        bytes: usize,
        is_err: bool,
    ) {
        if conn.transport_kind() != "SAFESOCKET" || !crate::wiretap::is_enabled() {
            return;
        }
        let ep = self.endpoint.read().unwrap().clone();
        let (channel, category) = if bytes == 0 {
            ("safesocket:heartbeat", "heartbeat")
        } else {
            ("safesocket:frame", "frame")
        };
        crate::wiretap::record_event_with_conn_delta(
            &crate::wiretap::get_local_service(),
            &self.wiretap_target(&ep),
            "SAFESOCKET",
            &ep.wiretap_framing,
            channel,
            category,
            direction,
            Some(direction),
            bytes as u64,
            0.0,
            is_err,
            false,
            0,
        );
    }

    fn invalidate_conn(&self, failed: &Arc<dyn TransportConn>) {
        let removed = {
            let mut slot = self.current_conn.write().unwrap();
            if let Some(ref existing) = *slot
                && Arc::ptr_eq(existing, failed)
            {
                slot.take()
            } else {
                None
            }
        };
        if let Some(old) = removed {
            self.emit_disconnect_telemetry(&old);
            if !self.closed.load(Ordering::Acquire) {
                let ep = self.endpoint.read().unwrap().clone();
                self.nm.logger.logout(&format!(
                    "ManagedConnection: Session to {} lost",
                    ep.address
                ));
            }
            old.close_conn();
        }
    }

    async fn dial_once(&self) -> Result<(), Error> {
        let _dial_guard = self.dial_mu.lock().await;
        if self.closed.load(Ordering::Acquire) {
            return Err(Error::NoConnection("ManagedConnection is closed".to_string()));
        }
        if self.load_conn().is_some() {
            return Ok(());
        }
        let ep = self.current_endpoint();
        let conn = self.nm.establish_connection_endpoint(&ep).await?;
        if self.closed.load(Ordering::Acquire) {
            conn.close_conn();
            return Err(Error::NoConnection("ManagedConnection is closed".to_string()));
        }
        if let Ok(mut ws) = self.warn_state.lock() {
            *ws = (None, 0);
        }
        self.nm.logger.logon(&format!("ManagedConnection: Connected to {}", ep.address));
        self.emit_connect_telemetry(&conn, &ep);
        let old = {
            let mut slot = self.current_conn.write().unwrap();
            slot.replace(conn)
        };
        if let Some(prev) = old {
            self.emit_disconnect_telemetry(&prev);
            prev.close_conn();
        }
        if self.closed.load(Ordering::Acquire) {
            let swapped = self.current_conn.write().unwrap().take();
            if let Some(c) = swapped {
                self.emit_disconnect_telemetry(&c);
                c.close_conn();
            }
            return Err(Error::NoConnection("ManagedConnection is closed".to_string()));
        }
        Ok(())
    }

    pub(crate) fn trigger_background_reconnect(&self) {
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        if self
            .reconnecting_bg
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            let mc_clone = self.clone();
            let limit = self.nm.max_retries;
            let handle = tokio::spawn(async move {
                let _ = mc_clone.reconnect_with_limit(limit).await;
                mc_clone.reconnecting_bg.store(false, Ordering::Release);
            });
            if let Ok(mut guard) = self.bg_task.lock() {
                if self.closed.load(Ordering::Acquire) {
                    handle.abort();
                } else {
                    *guard = Some(handle);
                }
            }
        }
    }

    async fn ensure_connected(&self) -> Result<Arc<dyn TransportConn>, Error> {
        if let Some(conn) = self.load_conn() {
            return Ok(conn);
        }
        if self.nm.effective_reconnect_mode() == ReconnectMode::Background {
            if self.reconnecting_bg.load(Ordering::Acquire) {
                return Err(Error::NoConnection(
                    "ManagedConnection: background reconnect in progress".to_string(),
                ));
            }
            if let Err(e) = self.dial_once().await {
                self.trigger_background_reconnect();
                return Err(Error::NoConnection(format!("ManagedConnection: {}", e)));
            }
        } else {
            self.reconnect().await?;
        }
        if self.closed.load(Ordering::Acquire) {
            return Err(Error::NoConnection("ManagedConnection is closed".to_string()));
        }
        self.load_conn().ok_or_else(|| {
            Error::WriteFailed("ManagedConnection: stream is not connected".to_string())
        })
    }

    pub async fn write(&self, data: &[u8]) -> Result<usize, Error> {
        if self.closed.load(Ordering::Acquire) {
            return Err(Error::NoConnection("ManagedConnection is closed".to_string()));
        }

        let _write_guard = self.write_mu.lock().await;
        let conn = self.ensure_connected().await?;

        match conn.write_frame(data).await {
            Ok(n) => {
                self.emit_io_telemetry(&conn, "outbound", n, false);
                Ok(n)
            }
            Err(write_err) => {
                self.emit_io_telemetry(&conn, "outbound", write_err.bytes_written, true);
                if write_err.delivery_unknown || write_err.bytes_written > 0 {
                    self.nm.logger.error(&format!(
                        "ManagedConnection: Partial/uncertain write ({}/{} bytes) failed ({}). Closing stream without replay.",
                        write_err.bytes_written,
                        data.len(),
                        write_err.error
                    ));
                    self.invalidate_conn(&conn);
                    return Err(Error::DeliveryUnknown(format!(
                        "partial write ({}/{} bytes) cannot safely auto-retry: {}",
                        write_err.bytes_written,
                        data.len(),
                        write_err.error
                    )));
                }

                self.nm.logger.warning(&format!(
                    "ManagedConnection: Write failed ({}). Reconnecting...",
                    write_err.error
                ));
                self.invalidate_conn(&conn);

                if self.nm.effective_reconnect_mode() == ReconnectMode::Background {
                    if let Err(dial_err) = self.dial_once().await {
                        self.trigger_background_reconnect();
                        return Err(Error::WriteFailed(format!(
                            "base write error: {}; fast reconnect error: {}",
                            write_err.error, dial_err
                        )));
                    }
                } else {
                    self.reconnect().await?;
                }
                if self.closed.load(Ordering::Acquire) {
                    return Err(Error::NoConnection("ManagedConnection is closed".to_string()));
                }

                let retry_conn = self.load_conn().ok_or_else(|| {
                    Error::WriteFailed("ManagedConnection: stream is not connected after reconnect".to_string())
                })?;
                match retry_conn.write_frame(data).await {
                    Ok(n) => {
                        self.emit_io_telemetry(&retry_conn, "outbound", n, false);
                        Ok(n)
                    }
                    Err(retry_err) => {
                        self.emit_io_telemetry(&retry_conn, "outbound", retry_err.bytes_written, true);
                        self.invalidate_conn(&retry_conn);
                        if retry_err.delivery_unknown || retry_err.bytes_written > 0 {
                            self.nm.logger.error(&format!(
                                "ManagedConnection: Partial/uncertain retry write ({}/{} bytes) failed ({}). Closing stream without replay.",
                                retry_err.bytes_written,
                                data.len(),
                                retry_err.error
                            ));
                            return Err(Error::DeliveryUnknown(format!(
                                "partial retry write ({}/{} bytes) cannot safely auto-retry: {}",
                                retry_err.bytes_written,
                                data.len(),
                                retry_err.error
                            )));
                        }
                        Err(Error::WriteFailed(format!("Retry failed: {}", retry_err.error)))
                    }
                }
            }
        }
    }

    pub async fn receive(&self, max_length: usize) -> Result<Vec<u8>, Error> {
        if self.closed.load(Ordering::Acquire) {
            return Err(Error::NoConnection("ManagedConnection is closed".to_string()));
        }

        let _read_guard = self.read_mu.lock().await;
        let conn = self.ensure_connected().await?;

        match conn.read_frame(max_length).await {
            Ok(buf) => {
                self.emit_io_telemetry(&conn, "inbound", buf.len(), false);
                Ok(buf)
            }
            Err(e) => {
                self.emit_io_telemetry(&conn, "inbound", 0, true);
                if self.closed.load(Ordering::Acquire) {
                    return Err(Error::NoConnection("ManagedConnection is closed".to_string()));
                }
                self.invalidate_conn(&conn);
                Err(e)
            }
        }
    }

    fn sync_app_config(&self) {
        if let Some(ref ac) = self.app_config
            && let Ok(mut guard) = ac.lock()
        {
            let st = guard.status();
            if st.mode == crate::config::loader::ConfigMode::LocalOnly
                || st.remote_sync == crate::config::loader::RemoteSyncState::Disabled
            {
                return;
            }
            let _ = guard.sync();
        }
    }

    fn log_reconnect_failure(&self, attempt: isize, addr: &str, err: &Error, delay: Duration) {
        let now = Instant::now();
        let (should_warn, suppressed) = match self.warn_state.lock() {
            Ok(mut ws) => {
                let elapsed_ok = ws.0.map(|prev| now.duration_since(prev) >= Duration::from_secs(30)).unwrap_or(true);
                if attempt == 1 || elapsed_ok {
                    let prev_suppressed = ws.1;
                    *ws = (Some(now), 0);
                    (true, prev_suppressed)
                } else {
                    ws.1 += 1;
                    (false, 0)
                }
            }
            Err(_) => (attempt == 1, 0),
        };
        if should_warn {
            if suppressed > 0 {
                self.nm.logger.warning(&format!(
                    "ManagedConnection: Reconnect attempt {} to {} failed: {}. Retrying in {:?}... (suppressed {} intermediate retries)",
                    attempt, addr, err, delay, suppressed
                ));
            } else {
                self.nm.logger.warning(&format!(
                    "ManagedConnection: Reconnect attempt {} to {} failed: {}. Retrying in {:?}...",
                    attempt, addr, err, delay
                ));
            }
        } else {
            self.nm.logger.debug(&format!(
                "ManagedConnection: Reconnect attempt {} to {} failed: {}. Retrying in {:?}...",
                attempt, addr, err, delay
            ));
        }
    }

    pub async fn reconnect(&self) -> Result<(), Error> {
        self.reconnect_with_limit(self.nm.max_retries).await
    }

    pub async fn reconnect_with_limit(&self, max_retries: isize) -> Result<(), Error> {
        if self.closed.load(Ordering::Acquire) {
            return Err(Error::NoConnection("ManagedConnection is closed".to_string()));
        }

        let _reconn_guard = self.reconnecting.lock().await;
        if self.closed.load(Ordering::Acquire) {
            return Err(Error::NoConnection("ManagedConnection is closed".to_string()));
        }
        if self.load_conn().is_some() {
            return Ok(());
        }

        let mut i: isize = 0;
        let mut last_error: Option<Error> = None;

        while max_retries == -1 || i < max_retries {
            if self.closed.load(Ordering::Acquire) {
                return Err(Error::NoConnection("ManagedConnection is closed".to_string()));
            }

            let attempt = i + 1;
            let ep = self.current_endpoint();

            match self.dial_once().await {
                Ok(()) => return Ok(()),
                Err(e) => {
                    if let Some(ref handler) = self.nm.on_error.0 {
                        handler(
                            attempt,
                            &e,
                            "NetworkManager",
                            &format!("Failed to recover connection to {}", ep.address),
                        );
                    }
                    if attempt % 3 == 0 {
                        self.sync_app_config();
                    }
                    last_error = Some(e);
                    if max_retries != -1 && (i + 1) >= max_retries {
                        break;
                    }
                    let delay = self.nm.get_next_delay(i);
                    if let Some(ref err_ref) = last_error {
                        self.log_reconnect_failure(attempt, &ep.address, err_ref, delay);
                    }

                    tokio::select! {
                        biased;
                        _ = self.close_notify.notified() => {
                            return Err(Error::NoConnection("ManagedConnection closed during retry sleep".to_string()));
                        }
                        _ = sleep(delay) => {}
                    }
                    i += 1;
                }
            }
        }

        let ep = self.current_endpoint();
        self.nm.logger.error(&format!(
            "ManagedConnection: Reached max retries ({}) for {} (last error: {:?})",
            max_retries, ep.address, last_error
        ));
        Err(Error::MaxRetriesReached(format!(
            "Reached max retries {} for {} (last error: {:?})",
            max_retries, ep.address, last_error
        )))
    }

    pub async fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.close_notify.notify_waiters();
        if let Ok(mut guard) = self.bg_task.lock()
            && let Some(handle) = guard.take()
        {
            handle.abort();
        }
        let old = self.current_conn.write().unwrap().take();
        if let Some(c) = old {
            self.emit_disconnect_telemetry(&c);
            let ep = self.endpoint.read().unwrap().clone();
            self.nm.logger.logout(&format!("ManagedConnection: Disconnected from {}", ep.address));
            c.close_conn();
        }
    }
}
