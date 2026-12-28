// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// General-purpose helper utilities for host identification and executable paths.
//
// DATA FLOW:
// OS Syscall -> Cached Hostname / Base Directory String
//
// KEY PARAMETERS:
// - get_hostname: Cached OS hostname (empty string on failure; zero silent localhost fallback).
// - get_base_dir: Absolute path to the executable's parent directory.
// -----------------------------------------------------------------------------

use std::sync::OnceLock;

//-----------------------------------------------------------------------------------------------

#[cfg(unix)]
unsafe extern "C" {
    fn gethostname(name: *mut std::ffi::c_char, len: usize) -> std::ffi::c_int;
}

/// Returns the cached OS hostname without spawning a subprocess or inventing a silent fallback.
pub fn get_hostname() -> &'static str {
    static HOSTNAME: OnceLock<String> = OnceLock::new();
    HOSTNAME.get_or_init(|| {
        #[cfg(unix)]
        {
            let mut buf = [0u8; 256];
            let rc = unsafe { gethostname(buf.as_mut_ptr() as *mut std::ffi::c_char, buf.len()) };
            if rc == 0 {
                let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
                if let Ok(s) = std::str::from_utf8(&buf[..end]) {
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        return trimmed.to_string();
                    }
                }
            }
            String::new()
        }
        #[cfg(not(unix))]
        {
            std::env::var("COMPUTERNAME")
                .map(|s| s.trim().to_string())
                .unwrap_or_default()
        }
    })
}

//-----------------------------------------------------------------------------------------------

/// Returns the absolute path to the directory containing the current executable.
/// Provides a stable anchor for logs and config files, similar to the Go/Python implementations.
pub fn get_base_dir() -> String {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        return dir.to_string_lossy().to_string();
    }
    ".".to_string()
}
