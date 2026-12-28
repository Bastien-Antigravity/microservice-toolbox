// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Dynamic foreign function interface (FFI) bindings to the CGO libdistconf engine
// with C ABI v1 version verification and cached symbol pointers.
// Failure Policy: Returns None if library is absent or fails ABI v1 verification.
//
// DATA FLOW:
// Host Language -> FFI Bridge -> CGO libdistconf Shared Library (C ABI v1)
//
// KEY PARAMETERS:
// - LIBDISTCONF_PATH: Environment path to the libdistconf shared library.
// - DISTCONF_ABI_VERSION: Required C ABI version constant (1).
// -----------------------------------------------------------------------------

use std::ffi::CStr;
use std::os::raw::{c_char, c_int};
use std::sync::OnceLock;
use libloading::{Library, Symbol};

pub const DISTCONF_ABI_VERSION: c_int = 1;
pub const DISTCONF_ERR_KEY_NOT_FOUND: i64 = 3;

pub type ConfigUpdateCb = extern "C" fn(handle: usize, json_data: *const c_char);

pub struct DistConfLib {
    _lib: Library,
    pub dist_conf_get_abi_version: Option<Symbol<'static, extern "C" fn() -> c_int>>,
    pub dist_conf_is_valid: Option<Symbol<'static, extern "C" fn(handle: usize) -> i64>>,
    pub dist_conf_new: Symbol<'static, extern "C" fn(profile: *const c_char) -> usize>,
    pub dist_conf_close: Symbol<'static, extern "C" fn(handle: usize)>,
    pub dist_conf_get: Symbol<'static, extern "C" fn(handle: usize, section: *const c_char, key: *const c_char) -> *mut c_char>,
    pub dist_conf_set: Symbol<'static, extern "C" fn(handle: usize, section: *const c_char, key: *const c_char, value: *const c_char) -> c_int>,
    pub dist_conf_sync: Symbol<'static, extern "C" fn(handle: usize) -> c_int>,
    pub dist_conf_on_live_conf_update: Symbol<'static, extern "C" fn(handle: usize, cb: ConfigUpdateCb)>,
    pub dist_conf_on_registry_update: Symbol<'static, extern "C" fn(handle: usize, cb: ConfigUpdateCb)>,
    pub dist_conf_get_address: Symbol<'static, extern "C" fn(handle: usize, capability: *const c_char) -> *mut c_char>,
    pub dist_conf_get_grpc_address: Symbol<'static, extern "C" fn(handle: usize, capability: *const c_char) -> *mut c_char>,
    pub dist_conf_get_rest_address: Symbol<'static, extern "C" fn(handle: usize, capability: *const c_char) -> *mut c_char>,
    pub dist_conf_get_capability: Symbol<'static, extern "C" fn(handle: usize, capability: *const c_char) -> *mut c_char>,
    pub dist_conf_get_full_config: Symbol<'static, extern "C" fn(handle: usize) -> *mut c_char>,
    pub dist_conf_get_last_error: Symbol<'static, unsafe extern "C" fn() -> *const c_char>,
    pub dist_conf_get_last_error_code: Option<Symbol<'static, unsafe extern "C" fn() -> i64>>,
    pub dist_conf_decrypt: Symbol<'static, unsafe extern "C" fn(handle: usize, ciphertext: *const c_char) -> *const c_char>,
    pub dist_conf_apply_file_override: Symbol<'static, extern "C" fn(handle: usize, filename: *const c_char) -> *mut c_char>,
    pub dist_conf_share_config: Symbol<'static, extern "C" fn(handle: usize, payload_json: *const c_char) -> c_int>,
    pub dist_conf_free_string: Symbol<'static, extern "C" fn(ptr: *mut c_char)>,
}

static LIB: OnceLock<Option<DistConfLib>> = OnceLock::new();

fn resolve_libdistconf_path() -> String {
    if let Ok(explicit) = std::env::var("LIBDISTCONF_PATH") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }

    let lib_names = ["libdistconf.dylib", "libdistconf.so", "libdistconf.dll"];

    if let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
        let home_lib_dir = std::path::Path::new(&home).join(".bastien").join("lib");
        for name in lib_names {
            let candidate = home_lib_dir.join(name);
            if candidate.exists() {
                return candidate.to_string_lossy().into_owned();
            }
        }
    }

    for name in lib_names {
        let candidate = std::path::Path::new("/usr/local/lib").join(name);
        if candidate.exists() {
            return candidate.to_string_lossy().into_owned();
        }
    }

    let paths = [
        "../../distributed-config/distconf/libdistconf/libdistconf.so",
        "../../distributed-config/distconf/libdistconf/libdistconf.dylib",
        "../../distributed-config/distconf/libdistconf/libdistconf.dll",
        "../../distributed-config/release/libdistconf.so",
        "./libdistconf.so",
        "./libdistconf.dylib",
        "./libdistconf.dll",
    ];
    for p in paths {
        if std::path::Path::new(p).exists() {
            return p.to_string();
        }
    }
    "../../distributed-config/distconf/libdistconf/libdistconf.so".to_string()
}

fn open_distconf_library() -> Option<Library> {
    #[cfg(unix)]
    {
        // Reuse DistConf_* symbols already linked into the current process image
        // (e.g. via libunilog under `--features unilog`) so we never dlopen a second
        // Go c-shared runtime in-process (prevents Darwin pthread TLS collision).
        let current_proc: Library = libloading::os::unix::Library::this().into();
        let has_embedded_distconf = unsafe {
            current_proc
                .get::<extern "C" fn(*const c_char) -> usize>(b"DistConf_New")
                .is_ok()
                && current_proc
                    .get::<extern "C" fn(usize, *const c_char) -> *mut c_char>(
                        b"DistConf_GetRESTAddress",
                    )
                    .is_ok()
        };
        if has_embedded_distconf {
            return Some(current_proc);
        }
    }

    let lib_path = resolve_libdistconf_path();
    unsafe { Library::new(lib_path).ok() }
}

pub fn get_lib() -> Option<&'static DistConfLib> {
    LIB.get_or_init(|| {
        unsafe {
            let lib = open_distconf_library()?;
            let dist_conf_get_abi_version = lib
                .get::<extern "C" fn() -> c_int>(b"DistConf_GetABIVersion")
                .ok()
                .map(|s| std::mem::transmute::<Symbol<'_, extern "C" fn() -> c_int>, Symbol<'static, extern "C" fn() -> c_int>>(s));
            if let Some(ref abi_fn) = dist_conf_get_abi_version
                && abi_fn() != DISTCONF_ABI_VERSION
            {
                std::mem::forget(lib);
                return None;
            }
            let dist_conf_is_valid = lib
                .get::<extern "C" fn(usize) -> i64>(b"DistConf_IsValid")
                .ok()
                .map(|s| std::mem::transmute::<Symbol<'_, extern "C" fn(usize) -> i64>, Symbol<'static, extern "C" fn(usize) -> i64>>(s));
            let dist_conf_get_last_error_code = lib
                .get::<unsafe extern "C" fn() -> i64>(b"DistConf_GetLastErrorCode")
                .ok()
                .map(|s| std::mem::transmute::<Symbol<'_, unsafe extern "C" fn() -> i64>, Symbol<'static, unsafe extern "C" fn() -> i64>>(s));

            Some(DistConfLib {
                dist_conf_get_abi_version,
                dist_conf_is_valid,
                dist_conf_new: std::mem::transmute::<Symbol<'_, extern "C" fn(*const c_char) -> usize>, Symbol<'static, extern "C" fn(*const c_char) -> usize>>(lib.get::<extern "C" fn(*const c_char) -> usize>(b"DistConf_New").ok()?),
                dist_conf_close: std::mem::transmute::<Symbol<'_, extern "C" fn(usize)>, Symbol<'static, extern "C" fn(usize)>>(lib.get::<extern "C" fn(usize)>(b"DistConf_Close").ok()?),
                dist_conf_get: std::mem::transmute::<Symbol<'_, extern "C" fn(usize, *const c_char, *const c_char) -> *mut c_char>, Symbol<'static, extern "C" fn(usize, *const c_char, *const c_char) -> *mut c_char>>(lib.get::<extern "C" fn(usize, *const c_char, *const c_char) -> *mut c_char>(b"DistConf_Get").ok()?),
                dist_conf_set: std::mem::transmute::<Symbol<'_, extern "C" fn(usize, *const c_char, *const c_char, *const c_char) -> c_int>, Symbol<'static, extern "C" fn(usize, *const c_char, *const c_char, *const c_char) -> c_int>>(lib.get::<extern "C" fn(usize, *const c_char, *const c_char, *const c_char) -> c_int>(b"DistConf_Set").ok()?),
                dist_conf_sync: std::mem::transmute::<Symbol<'_, extern "C" fn(usize) -> c_int>, Symbol<'static, extern "C" fn(usize) -> c_int>>(lib.get::<extern "C" fn(usize) -> c_int>(b"DistConf_Sync").ok()?),
                dist_conf_on_live_conf_update: std::mem::transmute::<Symbol<'_, extern "C" fn(usize, ConfigUpdateCb)>, Symbol<'static, extern "C" fn(usize, ConfigUpdateCb)>>(lib.get::<extern "C" fn(usize, ConfigUpdateCb)>(b"DistConf_OnLiveConfUpdate").ok()?),
                dist_conf_on_registry_update: std::mem::transmute::<Symbol<'_, extern "C" fn(usize, ConfigUpdateCb)>, Symbol<'static, extern "C" fn(usize, ConfigUpdateCb)>>(lib.get::<extern "C" fn(usize, ConfigUpdateCb)>(b"DistConf_OnRegistryUpdate").ok()?),
                dist_conf_get_address: std::mem::transmute::<Symbol<'_, extern "C" fn(usize, *const c_char) -> *mut c_char>, Symbol<'static, extern "C" fn(usize, *const c_char) -> *mut c_char>>(lib.get::<extern "C" fn(usize, *const c_char) -> *mut c_char>(b"DistConf_GetAddress").ok()?),
                dist_conf_get_grpc_address: std::mem::transmute::<Symbol<'_, extern "C" fn(usize, *const c_char) -> *mut c_char>, Symbol<'static, extern "C" fn(usize, *const c_char) -> *mut c_char>>(lib.get::<extern "C" fn(usize, *const c_char) -> *mut c_char>(b"DistConf_GetGRPCAddress").ok()?),
                dist_conf_get_rest_address: std::mem::transmute::<Symbol<'_, extern "C" fn(usize, *const c_char) -> *mut c_char>, Symbol<'static, extern "C" fn(usize, *const c_char) -> *mut c_char>>(lib.get::<extern "C" fn(usize, *const c_char) -> *mut c_char>(b"DistConf_GetRESTAddress").ok()?),
                dist_conf_get_capability: std::mem::transmute::<Symbol<'_, extern "C" fn(usize, *const c_char) -> *mut c_char>, Symbol<'static, extern "C" fn(usize, *const c_char) -> *mut c_char>>(lib.get::<extern "C" fn(usize, *const c_char) -> *mut c_char>(b"DistConf_GetCapability").ok()?),
                dist_conf_get_full_config: std::mem::transmute::<Symbol<'_, extern "C" fn(usize) -> *mut c_char>, Symbol<'static, extern "C" fn(usize) -> *mut c_char>>(lib.get::<extern "C" fn(usize) -> *mut c_char>(b"DistConf_GetFullConfig").ok()?),
                dist_conf_get_last_error: std::mem::transmute::<Symbol<'_, unsafe extern "C" fn() -> *const c_char>, Symbol<'static, unsafe extern "C" fn() -> *const c_char>>(lib.get::<unsafe extern "C" fn() -> *const c_char>(b"DistConf_GetLastError").ok()?),
                dist_conf_get_last_error_code,
                dist_conf_decrypt: std::mem::transmute::<Symbol<'_, unsafe extern "C" fn(usize, *const c_char) -> *const c_char>, Symbol<'static, unsafe extern "C" fn(usize, *const c_char) -> *const c_char>>(lib.get::<unsafe extern "C" fn(usize, *const c_char) -> *const c_char>(b"DistConf_Decrypt").ok()?),
                dist_conf_apply_file_override: std::mem::transmute::<Symbol<'_, extern "C" fn(usize, *const c_char) -> *mut c_char>, Symbol<'static, extern "C" fn(usize, *const c_char) -> *mut c_char>>(lib.get::<extern "C" fn(usize, *const c_char) -> *mut c_char>(b"DistConf_ApplyFileOverride").ok()?),
                dist_conf_share_config: std::mem::transmute::<Symbol<'_, extern "C" fn(usize, *const c_char) -> c_int>, Symbol<'static, extern "C" fn(usize, *const c_char) -> c_int>>(lib.get::<extern "C" fn(usize, *const c_char) -> c_int>(b"DistConf_ShareConfig").ok()?),
                dist_conf_free_string: std::mem::transmute::<Symbol<'_, extern "C" fn(*mut c_char)>, Symbol<'static, extern "C" fn(*mut c_char)>>(lib.get::<extern "C" fn(*mut c_char)>(b"DistConf_FreeString").ok()?),
                _lib: lib,
            })
        }
    }).as_ref()
}

/// Converts a C string pointer to a Rust String and frees the C string.
///
/// # Safety
///
/// * `c_ptr` must be a valid, null-terminated C string allocated by `libdistconf`.
pub unsafe fn to_rust_string(c_ptr: *mut c_char) -> Option<String> {
    if c_ptr.is_null() {
        return None;
    }
    let lib = get_lib()?;
    unsafe {
        let s = CStr::from_ptr(c_ptr).to_string_lossy().into_owned();
        (lib.dist_conf_free_string)(c_ptr);
        Some(s)
    }
}
