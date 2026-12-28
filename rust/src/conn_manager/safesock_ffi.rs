// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Dynamic FFI bridge to libsafesocket for Rust conn_manager, providing framed
// SafeSocket connections with X.509 TLS/mTLS parity across Go, Python, Rust, and C++.
//
// DATA FLOW:
// 1. Input: Target Endpoint coordinates, LocalTLSConfig paths, and handshake timeout.
// 2. Logic: Dynamically resolves libsafesocket symbols via libloading, invokes
//    SafeSocket_CreateWithTLS (with fallback to SafeSocket_CreateExtended), and wraps
//    integer handles in an RAII atomic handle supporting non-blocking Close().
// 3. Output: Thread-safe SafeSocketClientHandle ready for framed send/receive I/O.
//
// KEY PARAMETERS:
// - LIBSAFESOCKET_PATH: Optional explicit path override for libsafesocket shared library.
// - handle: Atomic i32 handle swapped to -1 on close to interrupt concurrent I/O.
// -----------------------------------------------------------------------------

use libloading::{Library, Symbol};
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_uchar};
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI32, Ordering};

//-----------------------------------------------------------------------------------------------

type FnGetABIVersion = unsafe extern "C" fn() -> i32;
type FnCreateExtended = unsafe extern "C" fn(
    *const c_char,
    *const c_char,
    *const c_char,
    *const c_char,
    c_int,
    c_int,
    c_int,
    c_int,
) -> i32;

type FnCreateWithTLS = unsafe extern "C" fn(
    *const c_char,
    *const c_char,
    *const c_char,
    *const c_char,
    *const c_char,
    *const c_char,
    *const c_char,
    c_int,
    c_int,
    c_int,
    c_int,
    *const c_char,
    c_int,
) -> i32;

type FnClose = unsafe extern "C" fn(i32) -> i32;
type FnSend = unsafe extern "C" fn(i32, *const c_uchar, c_int) -> i32;
type FnSendEx = unsafe extern "C" fn(i32, *const c_uchar, c_int, *mut c_int, *mut c_int) -> i32;
type FnReceive = unsafe extern "C" fn(i32, *mut c_uchar, c_int) -> i32;
type FnReceiveAlloc = unsafe extern "C" fn(i32, *mut *mut c_uchar) -> i32;
type FnFreeBuffer = unsafe extern "C" fn(*mut c_uchar);
type FnGetError = unsafe extern "C" fn() -> *const c_char;
type FnSetTelemetry = unsafe extern "C" fn(c_int);

pub const SAFE_SOCKET_ABI_VERSION: i32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteStatus {
    Ok = 0,
    NotSent = 1,
    DeliveryUnknown = 2,
}

#[derive(Debug, Clone)]
pub struct FfiWriteError {
    pub status: WriteStatus,
    pub bytes_written: usize,
    pub message: String,
}

pub struct SafeSocketLib {
    _lib: Library,
    create_extended: Symbol<'static, FnCreateExtended>,
    create_with_tls: Option<Symbol<'static, FnCreateWithTLS>>,
    close: Symbol<'static, FnClose>,
    send: Symbol<'static, FnSend>,
    send_ex: Option<Symbol<'static, FnSendEx>>,
    receive: Symbol<'static, FnReceive>,
    receive_alloc: Option<Symbol<'static, FnReceiveAlloc>>,
    free_buffer: Option<Symbol<'static, FnFreeBuffer>>,
    get_error: Symbol<'static, FnGetError>,
    set_telemetry: Option<Symbol<'static, FnSetTelemetry>>,
}

static SAFESOCK_LIB: OnceLock<Option<SafeSocketLib>> = OnceLock::new();

//-----------------------------------------------------------------------------------------------

fn resolve_libsafesocket_path() -> Option<String> {
    if let Ok(explicit) = std::env::var("LIBSAFESOCKET_PATH") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() && Path::new(trimmed).exists() {
            return Some(trimmed.to_string());
        }
    }

    let lib_names = if cfg!(target_os = "macos") {
        ["libsafesocket.dylib", "libsafesocket.so", "libsafesocket.dll"]
    } else if cfg!(target_os = "windows") {
        ["libsafesocket.dll", "libsafesocket.so", "libsafesocket.dylib"]
    } else {
        ["libsafesocket.so", "libsafesocket.dylib", "libsafesocket.dll"]
    };

    if let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
        let home_lib = Path::new(&home).join(".bastien").join("lib");
        for name in lib_names {
            let cand = home_lib.join(name);
            if cand.exists() {
                return Some(cand.to_string_lossy().into_owned());
            }
        }
    }

    for name in lib_names {
        let cand = Path::new("/usr/local/lib").join(name);
        if cand.exists() {
            return Some(cand.to_string_lossy().into_owned());
        }
    }

    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    if let Some(toolbox_root) = manifest_dir.parent()
        && let Some(ws_root) = toolbox_root.parent()
    {
        let sibling_dir = ws_root
            .join("safe-socket")
            .join("safesock")
            .join("libsafesocket");
        for name in lib_names {
            let cand = sibling_dir.join(name);
            if cand.exists() {
                return Some(cand.to_string_lossy().into_owned());
            }
        }
    }

    let rel_dirs = [
        "../../safe-socket/safesock/libsafesocket",
        "../safe-socket/safesock/libsafesocket",
        ".",
    ];
    for dir in rel_dirs {
        for name in lib_names {
            let cand = Path::new(dir).join(name);
            if cand.exists() {
                return Some(cand.to_string_lossy().into_owned());
            }
        }
    }

    None
}

//-----------------------------------------------------------------------------------------------

pub fn get_lib() -> Option<&'static SafeSocketLib> {
    SAFESOCK_LIB
        .get_or_init(|| {
            let lib_path = resolve_libsafesocket_path()?;
            unsafe {
                let lib = Library::new(lib_path).ok()?;
                if let Ok(abi_sym) = lib.get::<FnGetABIVersion>(b"SafeSocket_GetABIVersion")
                    && abi_sym() != SAFE_SOCKET_ABI_VERSION
                {
                    return None;
                }
                let create_extended = std::mem::transmute::<
                    Symbol<'_, FnCreateExtended>,
                    Symbol<'static, FnCreateExtended>,
                >(lib.get::<FnCreateExtended>(b"SafeSocket_CreateExtended").ok()?);
                let create_with_tls = lib.get::<FnCreateWithTLS>(b"SafeSocket_CreateWithTLS").ok().map(|s| {
                    std::mem::transmute::<Symbol<'_, FnCreateWithTLS>, Symbol<'static, FnCreateWithTLS>>(s)
                });
                let close = std::mem::transmute::<Symbol<'_, FnClose>, Symbol<'static, FnClose>>(
                    lib.get::<FnClose>(b"SafeSocket_Close").ok()?,
                );
                let send = std::mem::transmute::<Symbol<'_, FnSend>, Symbol<'static, FnSend>>(
                    lib.get::<FnSend>(b"SafeSocket_Send").ok()?,
                );
                let send_ex = lib.get::<FnSendEx>(b"SafeSocket_SendEx").ok().map(|s| {
                    std::mem::transmute::<Symbol<'_, FnSendEx>, Symbol<'static, FnSendEx>>(s)
                });
                let receive =
                    std::mem::transmute::<Symbol<'_, FnReceive>, Symbol<'static, FnReceive>>(
                        lib.get::<FnReceive>(b"SafeSocket_Receive").ok()?,
                    );
                let receive_alloc = lib.get::<FnReceiveAlloc>(b"SafeSocket_ReceiveAlloc").ok().map(|s| {
                    std::mem::transmute::<Symbol<'_, FnReceiveAlloc>, Symbol<'static, FnReceiveAlloc>>(s)
                });
                let free_buffer = lib.get::<FnFreeBuffer>(b"SafeSocket_FreeBuffer").ok().map(|s| {
                    std::mem::transmute::<Symbol<'_, FnFreeBuffer>, Symbol<'static, FnFreeBuffer>>(s)
                });
                let get_error =
                    std::mem::transmute::<Symbol<'_, FnGetError>, Symbol<'static, FnGetError>>(
                        lib.get::<FnGetError>(b"SafeSocket_GetSocketError").ok()?,
                    );
                let set_telemetry = lib.get::<FnSetTelemetry>(b"SafeSocket_SetTelemetryEnabled").ok().map(|s| {
                    std::mem::transmute::<Symbol<'_, FnSetTelemetry>, Symbol<'static, FnSetTelemetry>>(s)
                });
                Some(SafeSocketLib {
                    _lib: lib,
                    create_extended,
                    create_with_tls,
                    close,
                    send,
                    send_ex,
                    receive,
                    receive_alloc,
                    free_buffer,
                    get_error,
                    set_telemetry,
                })
            }
        })
        .as_ref()
}

//-----------------------------------------------------------------------------------------------

pub fn set_telemetry_enabled(enabled: bool) {
    if let Some(lib) = get_lib()
        && let Some(ref func) = lib.set_telemetry
    {
        unsafe {
            func(if enabled { 1 } else { 0 });
        }
    }
}

pub fn normalize_transport_profile(profile: &str) -> &str {
    let trimmed = profile.trim();
    match trimmed {
        "" | "standalone" | "test" | "staging" | "production" | "default" => "auto",
        _ => trimmed,
    }
}

//-----------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct SafeSocketDialConfig {
    pub profile: String,
    pub address: String,
    pub public_ip: String,
    pub cert_file: String,
    pub key_file: String,
    pub ca_file: String,
    pub tls_mode: String,
    pub verify_client: Option<bool>,
    pub handshake_timeout_ms: i32,
}

pub struct SafeSocketClientHandle {
    lib: &'static SafeSocketLib,
    handle: AtomicI32,
}

impl SafeSocketClientHandle {
    pub fn connect(cfg: &SafeSocketDialConfig) -> Result<Self, String> {
        let lib = get_lib().ok_or_else(|| {
            "libsafesocket shared library not found (set LIBSAFESOCKET_PATH or stage in ~/.bastien/lib)".to_string()
        })?;

        let profile_str = normalize_transport_profile(&cfg.profile);
        let profile_c = CString::new(profile_str).map_err(|e| e.to_string())?;
        let address_c = CString::new(cfg.address.as_str()).map_err(|e| e.to_string())?;
        let public_ip_c = CString::new(cfg.public_ip.as_str()).map_err(|e| e.to_string())?;
        let socket_type_c = CString::new("client").map_err(|e| e.to_string())?;

        let handle = if let Some(ref create_tls) = lib.create_with_tls {
            let cert_c = CString::new(cfg.cert_file.as_str()).map_err(|e| e.to_string())?;
            let key_c = CString::new(cfg.key_file.as_str()).map_err(|e| e.to_string())?;
            let ca_c = CString::new(cfg.ca_file.as_str()).map_err(|e| e.to_string())?;
            let mode_c = CString::new(cfg.tls_mode.as_str()).map_err(|e| e.to_string())?;
            let verify_int = match cfg.verify_client {
                None => -1,
                Some(true) => 1,
                Some(false) => 0,
            };
            unsafe {
                create_tls(
                    profile_c.as_ptr(),
                    address_c.as_ptr(),
                    public_ip_c.as_ptr(),
                    cert_c.as_ptr(),
                    key_c.as_ptr(),
                    ca_c.as_ptr(),
                    mode_c.as_ptr(),
                    verify_int,
                    cfg.handshake_timeout_ms,
                    0,
                    0,
                    socket_type_c.as_ptr(),
                    1,
                )
            }
        } else {
            let has_explicit_tls = !cfg.cert_file.is_empty()
                || !cfg.key_file.is_empty()
                || !cfg.ca_file.is_empty()
                || !cfg.tls_mode.is_empty();
            if has_explicit_tls {
                return Err("loaded libsafesocket does not export SafeSocket_CreateWithTLS required for explicit TLS configuration".to_string());
            }
            unsafe {
                (lib.create_extended)(
                    profile_c.as_ptr(),
                    address_c.as_ptr(),
                    public_ip_c.as_ptr(),
                    socket_type_c.as_ptr(),
                    cfg.handshake_timeout_ms,
                    0,
                    0,
                    1,
                )
            }
        };

        if handle == -1 {
            return Err(Self::read_last_error(lib));
        }

        Ok(Self {
            lib,
            handle: AtomicI32::new(handle),
        })
    }

    pub fn send(&self, data: &[u8]) -> Result<usize, String> {
        self.send_with_outcome(data).map_err(|e| e.message)
    }

    pub fn send_with_outcome(&self, data: &[u8]) -> Result<usize, FfiWriteError> {
        let h = self.handle.load(Ordering::Acquire);
        if h == -1 {
            return Err(FfiWriteError {
                status: WriteStatus::NotSent,
                bytes_written: 0,
                message: "SafeSocket handle is closed".to_string(),
            });
        }
        let ptr = if data.is_empty() {
            std::ptr::null()
        } else {
            data.as_ptr() as *const c_uchar
        };
        if let Some(ref send_ex) = self.lib.send_ex {
            let mut out_written: c_int = 0;
            let mut out_status: c_int = WriteStatus::NotSent as c_int;
            let rc = unsafe { send_ex(h, ptr, data.len() as c_int, &mut out_written, &mut out_status) };
            if rc == 0 {
                return Ok(out_written.max(0) as usize);
            }
            let status = match out_status {
                2 => WriteStatus::DeliveryUnknown,
                _ => WriteStatus::NotSent,
            };
            return Err(FfiWriteError {
                status,
                bytes_written: out_written.max(0) as usize,
                message: Self::read_last_error(self.lib),
            });
        }
        let n = unsafe { (self.lib.send)(h, ptr, data.len() as c_int) };
        if n == -1 {
            let msg = Self::read_last_error(self.lib);
            let status = if msg.contains("DELIVERY_UNKNOWN") {
                WriteStatus::DeliveryUnknown
            } else {
                WriteStatus::NotSent
            };
            return Err(FfiWriteError {
                status,
                bytes_written: 0,
                message: msg,
            });
        }
        Ok(n.max(0) as usize)
    }

    pub fn receive(&self, max_length: usize) -> Result<Vec<u8>, String> {
        let h = self.handle.load(Ordering::Acquire);
        if h == -1 {
            return Err("SafeSocket handle is closed".to_string());
        }
        if let (Some(recv_alloc), Some(free_buf)) = (&self.lib.receive_alloc, &self.lib.free_buffer) {
            struct FreeGuard<'a> {
                free_fn: &'a Symbol<'static, FnFreeBuffer>,
                ptr: *mut c_uchar,
            }
            impl Drop for FreeGuard<'_> {
                fn drop(&mut self) {
                    if !self.ptr.is_null() {
                        unsafe { (self.free_fn)(self.ptr) };
                    }
                }
            }

            let mut out_ptr: *mut c_uchar = std::ptr::null_mut();
            let n = unsafe { recv_alloc(h, &mut out_ptr) };
            let _guard = FreeGuard {
                free_fn: free_buf,
                ptr: out_ptr,
            };
            if n < 0 {
                return Err(Self::read_last_error(self.lib));
            }
            if n == 0 || out_ptr.is_null() {
                return Ok(Vec::new());
            }
            let slice = unsafe { std::slice::from_raw_parts(out_ptr as *const u8, n as usize) };
            return Ok(slice.to_vec());
        }
        let cap = max_length.min(i32::MAX as usize);
        let mut buf = vec![0u8; cap];
        let ptr = if buf.is_empty() {
            std::ptr::null_mut()
        } else {
            buf.as_mut_ptr() as *mut c_uchar
        };
        let n = unsafe { (self.lib.receive)(h, ptr, cap as c_int) };
        if n == -1 {
            return Err(Self::read_last_error(self.lib));
        }
        buf.truncate(n as usize);
        Ok(buf)
    }

    pub fn close(&self) {
        let h = self.handle.swap(-1, Ordering::AcqRel);
        if h != -1 {
            unsafe {
                let _ = (self.lib.close)(h);
            }
        }
    }

    fn read_last_error(lib: &SafeSocketLib) -> String {
        unsafe {
            let ptr = (lib.get_error)();
            if ptr.is_null() {
                "Unknown SafeSocket error".to_string()
            } else {
                CStr::from_ptr(ptr).to_string_lossy().into_owned()
            }
        }
    }
}

impl Drop for SafeSocketClientHandle {
    fn drop(&mut self) {
        self.close();
    }
}
