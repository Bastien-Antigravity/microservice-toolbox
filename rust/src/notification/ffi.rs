// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Dynamic foreign function interface (FFI) bindings to the CGO libnotif engine.
//
// DATA FLOW:
// Host Language -> FFI Bridge -> CGO libnotif Shared Library
//
// KEY PARAMETERS:
// - LIBNOTIF_PATH: Environment path to the libnotif shared library.
// -----------------------------------------------------------------------------

use std::os::raw::{c_char, c_double, c_int};
use std::sync::OnceLock;
use libloading::{Library, Symbol};

pub struct NotifLib {
    _lib: Library,
    pub notif_send: Symbol<'static, extern "C" fn(
        target_addr: *const c_char,
        level: *const c_char,
        message: *const c_char,
        attachment: *const c_char,
        tags_csv: *const c_char,
    ) -> c_int>,
    pub notif_send_with_timeout: Symbol<'static, extern "C" fn(
        target_addr: *const c_char,
        level: *const c_char,
        message: *const c_char,
        attachment: *const c_char,
        tags_csv: *const c_char,
        timeout_sec: c_double,
    ) -> c_int>,
    pub notif_get_last_error: Symbol<'static, unsafe extern "C" fn() -> *const c_char>,
    pub notif_free_string: Symbol<'static, extern "C" fn(ptr: *mut c_char)>,
    pub notif_close: Symbol<'static, extern "C" fn()>,
}

static LIB: OnceLock<Option<NotifLib>> = OnceLock::new();

pub fn get_lib() -> Option<&'static NotifLib> {
    LIB.get_or_init(|| {
        let lib_names = if cfg!(target_os = "macos") {
            ["libnotif.dylib", "libnotif.so", "libnotif.dll"]
        } else if cfg!(target_os = "windows") {
            ["libnotif.dll", "libnotif.so", "libnotif.dylib"]
        } else {
            ["libnotif.so", "libnotif.dylib", "libnotif.dll"]
        };

        let mut lib_path: Option<String> = None;
        if let Ok(explicit) = std::env::var("LIBNOTIF_PATH") {
            let trimmed = explicit.trim();
            if !trimmed.is_empty() && std::path::Path::new(trimmed).exists() {
                lib_path = Some(trimmed.to_string());
            }
        }

        if lib_path.is_none()
            && let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE"))
        {
            let home_lib = std::path::Path::new(&home).join(".bastien").join("lib");
            for name in lib_names {
                let cand = home_lib.join(name);
                if cand.exists() {
                    lib_path = Some(cand.to_string_lossy().into_owned());
                    break;
                }
            }
        }

        if lib_path.is_none() {
            let rel_dirs = [
                "/usr/local/lib",
                "../../notif-server/notif/libnotif",
                "../notif-server/notif/libnotif",
                "notif-server/notif/libnotif",
                ".",
            ];
            'outer: for dir in rel_dirs {
                for name in lib_names {
                    let cand = std::path::Path::new(dir).join(name);
                    if cand.exists() {
                        lib_path = Some(cand.to_string_lossy().into_owned());
                        break 'outer;
                    }
                }
            }
        }

        let resolved = lib_path?;

        unsafe {
            let lib = Library::new(resolved).ok()?;
            Some(NotifLib {
                notif_send: std::mem::transmute(lib.get::<extern "C" fn(*const c_char, *const c_char, *const c_char, *const c_char, *const c_char) -> c_int>(b"Notif_Send").ok()?),
                notif_send_with_timeout: std::mem::transmute(lib.get::<extern "C" fn(*const c_char, *const c_char, *const c_char, *const c_char, *const c_char, c_double) -> c_int>(b"Notif_SendWithTimeout").ok()?),
                notif_get_last_error: std::mem::transmute(lib.get::<unsafe extern "C" fn() -> *const c_char>(b"Notif_GetLastError").ok()?),
                notif_free_string: std::mem::transmute(lib.get::<extern "C" fn(*mut c_char)>(b"Notif_FreeString").ok()?),
                notif_close: std::mem::transmute(lib.get::<extern "C" fn()>(b"Notif_Close").ok()?),
                _lib: lib,
            })
        }
    }).as_ref()
}
