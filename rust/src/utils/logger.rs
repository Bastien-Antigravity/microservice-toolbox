// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Standardized 11-level non-owning logging abstraction for Rust microservices
// with automatic #[track_caller] source-location propagation across Arc<dyn Logger>.
// Failure Policy: Returns shared zero-alloc NoOpLogger singleton when None is supplied.
//
// DATA FLOW:
// Log Calls (debug..critical) with #[track_caller] -> UniLogger / Injected Logger -> Sink
//
// KEY PARAMETERS:
// - Logger: Canonical 11-level thread-safe non-owning trait.
// - NoOpLogger: Zero-allocation silent fallback returned by ensure_safe_logger(None).
// -----------------------------------------------------------------------------

use std::sync::{Arc, OnceLock};

//-----------------------------------------------------------------------------------------------

/// Canonical 11-level non-owning logger trait shared across the Bastien-Antigravity fleet.
/// Every method carries `#[track_caller]` so `std::panic::Location::caller()` propagates
/// the real Rust caller file and line even through `Arc<dyn Logger>` dynamic dispatch.
pub trait Logger: Send + Sync {
    #[track_caller]
    fn debug(&self, msg: &str);
    #[track_caller]
    fn stream(&self, msg: &str);
    #[track_caller]
    fn info(&self, msg: &str);
    #[track_caller]
    fn logon(&self, msg: &str);
    #[track_caller]
    fn logout(&self, msg: &str);
    #[track_caller]
    fn trade(&self, msg: &str);
    #[track_caller]
    fn schedule(&self, msg: &str);
    #[track_caller]
    fn report(&self, msg: &str);
    #[track_caller]
    fn warning(&self, msg: &str);
    #[track_caller]
    fn error(&self, msg: &str);
    #[track_caller]
    fn critical(&self, msg: &str);
}

//-----------------------------------------------------------------------------------------------

/// Zero-allocation silent fallback logger used when no concrete logger is injected.
pub struct NoOpLogger;

impl Logger for NoOpLogger {
    #[track_caller]
    fn debug(&self, _msg: &str) {}
    #[track_caller]
    fn stream(&self, _msg: &str) {}
    #[track_caller]
    fn info(&self, _msg: &str) {}
    #[track_caller]
    fn logon(&self, _msg: &str) {}
    #[track_caller]
    fn logout(&self, _msg: &str) {}
    #[track_caller]
    fn trade(&self, _msg: &str) {}
    #[track_caller]
    fn schedule(&self, _msg: &str) {}
    #[track_caller]
    fn report(&self, _msg: &str) {}
    #[track_caller]
    fn warning(&self, _msg: &str) {}
    #[track_caller]
    fn error(&self, _msg: &str) {}
    #[track_caller]
    fn critical(&self, _msg: &str) {}
}

//-----------------------------------------------------------------------------------------------

/// Derives a clean Rust module path from a source file path reported by `Location::caller().file()`.
pub fn derive_rust_module_from_file(file: &str) -> String {
    let normalized = file.replace('\\', "/");
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        return "rust".to_string();
    }
    let rel = if let Some(idx) = trimmed.rfind("/src/") {
        &trimmed[idx + 5..]
    } else if let Some(rest) = trimmed.strip_prefix("src/") {
        rest
    } else if let Some(idx) = trimmed.rfind('/') {
        &trimmed[idx + 1..]
    } else {
        trimmed
    };
    let without_ext = rel.strip_suffix(".rs").unwrap_or(rel);
    let without_mod = without_ext
        .strip_suffix("/mod")
        .unwrap_or(without_ext);
    let module = without_mod.trim_matches('/').replace('/', "::");
    if module.is_empty() {
        "rust".to_string()
    } else {
        module
    }
}

//-----------------------------------------------------------------------------------------------

/// Wrapper for the compiled universal-logger (`unilog_rs::UniLog`) preserving exact caller
/// file, line, and derived module metadata across `Arc<dyn Logger>` dynamic dispatch.
#[cfg(feature = "unilog")]
pub struct UniLogger {
    inner: unilog_rs::UniLog,
}

#[cfg(feature = "unilog")]
#[inline]
fn format_line_stack(mut line: u32, buf: &mut [u8; 16]) -> &str {
    let mut pos = buf.len();
    if line == 0 {
        pos -= 1;
        buf[pos] = b'0';
    } else {
        while line > 0 {
            pos -= 1;
            buf[pos] = b'0' + (line % 10) as u8;
            line /= 10;
        }
    }
    std::str::from_utf8(&buf[pos..]).unwrap_or("0")
}

#[cfg(feature = "unilog")]
impl UniLogger {
    pub fn new(inner: unilog_rs::UniLog) -> Self {
        Self { inner }
    }

    pub fn inner(&self) -> &unilog_rs::UniLog {
        &self.inner
    }

    #[inline]
    fn log_at(&self, level: unilog_rs::LogLevel, func_name: &str, msg: &str, loc: &std::panic::Location<'_>) {
        if !self.inner.should_log(level) {
            return;
        }
        let module = derive_rust_module_from_file(loc.file());
        let mut line_buf = [0u8; 16];
        let line_str = format_line_stack(loc.line(), &mut line_buf);
        self.inner
            .log_with_metadata(level, msg, loc.file(), line_str, func_name, &module);
    }
}

#[cfg(feature = "unilog")]
impl Logger for UniLogger {
    #[track_caller]
    fn debug(&self, msg: &str) {
        self.log_at(unilog_rs::LogLevel::Debug, "debug", msg, std::panic::Location::caller());
    }
    #[track_caller]
    fn stream(&self, msg: &str) {
        self.log_at(unilog_rs::LogLevel::Stream, "stream", msg, std::panic::Location::caller());
    }
    #[track_caller]
    fn info(&self, msg: &str) {
        self.log_at(unilog_rs::LogLevel::Info, "info", msg, std::panic::Location::caller());
    }
    #[track_caller]
    fn logon(&self, msg: &str) {
        self.log_at(unilog_rs::LogLevel::Logon, "logon", msg, std::panic::Location::caller());
    }
    #[track_caller]
    fn logout(&self, msg: &str) {
        self.log_at(unilog_rs::LogLevel::Logout, "logout", msg, std::panic::Location::caller());
    }
    #[track_caller]
    fn trade(&self, msg: &str) {
        self.log_at(unilog_rs::LogLevel::Trade, "trade", msg, std::panic::Location::caller());
    }
    #[track_caller]
    fn schedule(&self, msg: &str) {
        self.log_at(unilog_rs::LogLevel::Schedule, "schedule", msg, std::panic::Location::caller());
    }
    #[track_caller]
    fn report(&self, msg: &str) {
        self.log_at(unilog_rs::LogLevel::Report, "report", msg, std::panic::Location::caller());
    }
    #[track_caller]
    fn warning(&self, msg: &str) {
        self.log_at(unilog_rs::LogLevel::Warning, "warning", msg, std::panic::Location::caller());
    }
    #[track_caller]
    fn error(&self, msg: &str) {
        self.log_at(unilog_rs::LogLevel::Error, "error", msg, std::panic::Location::caller());
    }
    #[track_caller]
    fn critical(&self, msg: &str) {
        self.log_at(unilog_rs::LogLevel::Critical, "critical", msg, std::panic::Location::caller());
    }
}

//-----------------------------------------------------------------------------------------------

static DEFAULT_NOOP_LOGGER: OnceLock<Arc<dyn Logger>> = OnceLock::new();

/// Ensures a valid logger is returned, falling back to a shared zero-alloc `NoOpLogger` singleton.
pub fn ensure_safe_logger(logger: Option<Arc<dyn Logger>>) -> Arc<dyn Logger> {
    match logger {
        Some(l) => l,
        None => DEFAULT_NOOP_LOGGER
            .get_or_init(|| Arc::new(NoOpLogger))
            .clone(),
    }
}

//-----------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct CallerCaptureLogger {
        records: Mutex<Vec<(String, u32, String, String)>>,
    }

    impl CallerCaptureLogger {
        fn new() -> Self {
            Self {
                records: Mutex::new(Vec::new()),
            }
        }

        fn push(&self, level: &str, msg: &str, loc: &std::panic::Location<'_>) {
            let mut guard = self.records.lock().unwrap();
            guard.push((
                loc.file().to_string(),
                loc.line(),
                derive_rust_module_from_file(loc.file()),
                format!("{}:{}", level, msg),
            ));
        }
    }

    impl Logger for CallerCaptureLogger {
        #[track_caller]
        fn debug(&self, msg: &str) { self.push("DEBUG", msg, std::panic::Location::caller()); }
        #[track_caller]
        fn stream(&self, msg: &str) { self.push("STREAM", msg, std::panic::Location::caller()); }
        #[track_caller]
        fn info(&self, msg: &str) { self.push("INFO", msg, std::panic::Location::caller()); }
        #[track_caller]
        fn logon(&self, msg: &str) { self.push("LOGON", msg, std::panic::Location::caller()); }
        #[track_caller]
        fn logout(&self, msg: &str) { self.push("LOGOUT", msg, std::panic::Location::caller()); }
        #[track_caller]
        fn trade(&self, msg: &str) { self.push("TRADE", msg, std::panic::Location::caller()); }
        #[track_caller]
        fn schedule(&self, msg: &str) { self.push("SCHEDULE", msg, std::panic::Location::caller()); }
        #[track_caller]
        fn report(&self, msg: &str) { self.push("REPORT", msg, std::panic::Location::caller()); }
        #[track_caller]
        fn warning(&self, msg: &str) { self.push("WARNING", msg, std::panic::Location::caller()); }
        #[track_caller]
        fn error(&self, msg: &str) { self.push("ERROR", msg, std::panic::Location::caller()); }
        #[track_caller]
        fn critical(&self, msg: &str) { self.push("CRITICAL", msg, std::panic::Location::caller()); }
    }

    #[test]
    fn test_ensure_safe_logger_noop_singleton() {
        let log_a = ensure_safe_logger(None);
        let log_b = ensure_safe_logger(None);
        assert!(Arc::ptr_eq(&log_a, &log_b));
        log_a.debug("d");
        log_a.stream("s");
        log_a.info("i");
        log_a.logon("lo");
        log_a.logout("lu");
        log_a.trade("t");
        log_a.schedule("sc");
        log_a.report("r");
        log_a.warning("w");
        log_a.error("e");
        log_a.critical("c");
    }

    #[test]
    fn test_ensure_safe_logger_passthrough() {
        let custom: Arc<dyn Logger> = Arc::new(CallerCaptureLogger::new());
        let log = ensure_safe_logger(Some(custom.clone()));
        assert!(Arc::ptr_eq(&custom, &log));
    }

    #[test]
    fn test_track_caller_propagates_through_dyn_logger() {
        let capture = Arc::new(CallerCaptureLogger::new());
        let dyn_logger: Arc<dyn Logger> = capture.clone();
        let expected_line = line!() + 1;
        dyn_logger.info("hello-caller-site");

        let recs = capture.records.lock().unwrap();
        assert_eq!(recs.len(), 1);
        assert!(recs[0].0.replace('\\', "/").ends_with("utils/logger.rs"));
        assert_eq!(recs[0].1, expected_line);
        assert_eq!(recs[0].2, "utils::logger");
        assert_eq!(recs[0].3, "INFO:hello-caller-site");
    }

    #[test]
    fn test_derive_rust_module_from_file() {
        assert_eq!(derive_rust_module_from_file("rust/src/conn_manager/manager.rs"), "conn_manager::manager");
        assert_eq!(derive_rust_module_from_file("src/wiretap/mod.rs"), "wiretap");
        assert_eq!(derive_rust_module_from_file("main.rs"), "main");
        assert_eq!(derive_rust_module_from_file(""), "rust");
    }

    #[cfg(feature = "unilog")]
    #[test]
    fn test_format_line_stack_edges() {
        let mut buf = [0u8; 16];
        assert_eq!(format_line_stack(0, &mut buf), "0");
        assert_eq!(format_line_stack(1, &mut buf), "1");
        assert_eq!(format_line_stack(42, &mut buf), "42");
        assert_eq!(format_line_stack(u32::MAX, &mut buf), "4294967295");
    }
}
