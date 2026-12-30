// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Manages application lifecycle, OS signal traps (SIGINT, SIGTERM), and orderly LIFO cleanups.
//
// DATA FLOW:
// OS Signals / Shutdown Request -> LifecycleManager::wait() -> LIFO Cleanup Execution -> Process Exit
//
// KEY PARAMETERS:
// - cleanups: Synchronized stack of registered CleanupEntry hooks (executed LIFO).
// - logger: Universal Logger instance for audit logging.
// -----------------------------------------------------------------------------

use crate::utils::logger::{Logger, ensure_safe_logger};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;

pub const DEFAULT_HOOK_TIMEOUT: Duration = Duration::from_secs(10);

pub type CleanupResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;
pub type ShutdownFunc = Box<dyn Fn() -> Pin<Box<dyn Future<Output = CleanupResult> + Send>> + Send + Sync>;
pub type CancelShutdownFunc =
    Box<dyn Fn(CancelToken) -> Pin<Box<dyn Future<Output = CleanupResult> + Send>> + Send + Sync>;

/// Cooperative cancellation token signaled when a cleanup hook exceeds `hook_timeout`.
#[derive(Clone, Default)]
pub struct CancelToken {
    cancelled: Arc<AtomicBool>,
    notify: Arc<Notify>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
            notify: Arc::new(Notify::new()),
        }
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    pub async fn cancelled(&self) {
        let notified = self.notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if self.cancelled.load(Ordering::SeqCst) {
            return;
        }
        notified.await;
    }
}

struct CleanupEntry {
    name: String,
    func: CancelShutdownFunc,
}

fn format_panic_payload(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_string()
    }
}

pub struct LifecycleManager {
    cleanups: Arc<Mutex<Vec<CleanupEntry>>>,
    shutdown_notify: Arc<Notify>,
    done_notify: Arc<Notify>,
    shutdown_requested: Arc<AtomicBool>,
    shutting_down: Arc<AtomicBool>,
    cleanup_complete: Arc<AtomicBool>,
    pub hook_timeout: Duration,
    logger: Arc<dyn Logger>,
}

impl LifecycleManager {
    pub fn new(logger: Option<Arc<dyn Logger>>) -> Self {
        Self {
            cleanups: Arc::new(Mutex::new(Vec::new())),
            shutdown_notify: Arc::new(Notify::new()),
            done_notify: Arc::new(Notify::new()),
            shutdown_requested: Arc::new(AtomicBool::new(false)),
            shutting_down: Arc::new(AtomicBool::new(false)),
            cleanup_complete: Arc::new(AtomicBool::new(false)),
            hook_timeout: DEFAULT_HOOK_TIMEOUT,
            logger: ensure_safe_logger(logger),
        }
    }

    pub fn with_hook_timeout(mut self, timeout: Duration) -> Self {
        self.hook_timeout = timeout;
        self
    }

    pub fn set_hook_timeout(&mut self, timeout: Duration) {
        self.hook_timeout = timeout;
    }

    pub async fn register<F, Fut>(&self, name: &str, f: F)
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = CleanupResult> + Send + 'static,
    {
        self.register_background(name, f);
    }

    /// Synchronously registers an async cleanup hook with zero race against immediate shutdown.
    pub fn register_background<F, Fut>(&self, name: &str, f: F)
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = CleanupResult> + Send + 'static,
    {
        let _ = self.register_with_cancel(name, move |_tok| f());
    }

    /// Synchronously registers a cooperative cancellation-aware async cleanup hook.
    /// Returns false and logs WARNING if shutdown has already started.
    pub fn register_with_cancel<F, Fut>(&self, name: &str, f: F) -> bool
    where
        F: Fn(CancelToken) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = CleanupResult> + Send + 'static,
    {
        if let Ok(mut guard) = self.cleanups.lock() {
            if self.shutting_down.load(Ordering::SeqCst) {
                self.logger.warning(&format!(
                    "Lifecycle: Rejecting cleanup hook '{}' registered after shutdown started",
                    name
                ));
                return false;
            }
            guard.push(CleanupEntry {
                name: name.to_string(),
                func: Box::new(move |tok| Box::pin(f(tok))),
            });
            return true;
        }
        false
    }

    /// Latches shutdown state atomically and wakes `wait()` (safe even before `wait()` starts).
    pub fn request_shutdown(&self) {
        self.shutdown_requested.store(true, Ordering::SeqCst);
        self.shutdown_notify.notify_waiters();
    }

    pub async fn wait(&self) {
        // Register waiter BEFORE checking latch so notifications between check and poll cannot be lost.
        let notified = self.shutdown_notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();

        if self.shutdown_requested.load(Ordering::SeqCst) {
            self.logger.info("Lifecycle: Shutdown already requested. Initiating graceful shutdown...");
            self.execute_cleanups().await;
            return;
        }

        let ctrl_c = tokio::signal::ctrl_c();

        #[cfg(unix)]
        let terminate = async {
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .expect("failed to install signal handler")
                .recv()
                .await;
        };

        #[cfg(not(unix))]
        let terminate = std::future::pending::<()>();

        tokio::select! {
            _ = ctrl_c => {
                self.logger.info("Lifecycle: Received SIGINT. Initiating graceful shutdown...");
            }
            _ = terminate => {
                self.logger.info("Lifecycle: Received SIGTERM. Initiating graceful shutdown...");
            }
            _ = &mut notified => {
                self.logger.info("Lifecycle: Shutdown requested. Initiating graceful shutdown...");
            }
        }

        self.execute_cleanups().await;
    }

    pub async fn execute_cleanups(&self) {
        let hooks_opt = {
            match self.cleanups.lock() {
                Ok(mut guard) => {
                    if self.shutting_down.swap(true, Ordering::SeqCst) {
                        None
                    } else {
                        Some(std::mem::take(&mut *guard))
                    }
                }
                Err(_) => return,
            }
        };

        let Some(mut hooks) = hooks_opt else {
            // Concurrent caller: wait until the active leader completes all LIFO hooks
            let notified = self.done_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.cleanup_complete.load(Ordering::SeqCst) {
                return;
            }
            notified.await;
            return;
        };

        // Cancellation/unwind-safe completion guard: guarantees concurrent waiters never deadlock.
        struct CleanupDoneGuard<'a> {
            manager: &'a LifecycleManager,
        }
        impl Drop for CleanupDoneGuard<'_> {
            fn drop(&mut self) {
                self.manager.cleanup_complete.store(true, Ordering::SeqCst);
                self.manager.done_notify.notify_waiters();
            }
        }
        let done_guard = CleanupDoneGuard { manager: self };

        let mut failed_count: usize = 0;
        let mut timed_out_count: usize = 0;

        // Execute cleanups in reverse order (LIFO) without holding the mutex across awaits
        while let Some(entry) = hooks.pop() {
            self.logger.info(&format!("Lifecycle: Running cleanup '{}'...", entry.name));
            let token = CancelToken::new();
            let task_token = token.clone();
            let func = entry.func;
            let handle = tokio::spawn(async move { (func)(task_token).await });

            if !self.hook_timeout.is_zero() {
                match tokio::time::timeout(self.hook_timeout, handle).await {
                    Ok(Ok(Ok(()))) => {}
                    Ok(Ok(Err(e))) => {
                        failed_count += 1;
                        self.logger.error(&format!("Lifecycle: Cleanup '{}' failed: {:?}", entry.name, e));
                    }
                    Ok(Err(join_err)) => {
                        failed_count += 1;
                        if join_err.is_panic() {
                            let panic_msg = format_panic_payload(join_err.into_panic());
                            self.logger.error(&format!("Lifecycle: Cleanup '{}' panicked: {}", entry.name, panic_msg));
                        } else {
                            self.logger.error(&format!("Lifecycle: Cleanup '{}' join error: {}", entry.name, join_err));
                        }
                    }
                    Err(_) => {
                        token.cancel();
                        timed_out_count += 1;
                        self.logger.error(&format!(
                            "Lifecycle: Cleanup '{}' timed out after {:?}; cancellation signaled, advancing to remaining hooks",
                            entry.name, self.hook_timeout
                        ));
                    }
                }
            } else {
                match handle.await {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => {
                        failed_count += 1;
                        self.logger.error(&format!("Lifecycle: Cleanup '{}' failed: {:?}", entry.name, e));
                    }
                    Err(join_err) => {
                        failed_count += 1;
                        if join_err.is_panic() {
                            let panic_msg = format_panic_payload(join_err.into_panic());
                            self.logger.error(&format!("Lifecycle: Cleanup '{}' panicked: {}", entry.name, panic_msg));
                        } else {
                            self.logger.error(&format!("Lifecycle: Cleanup '{}' join error: {}", entry.name, join_err));
                        }
                    }
                }
            }
        }

        drop(done_guard);

        if failed_count > 0 || timed_out_count > 0 {
            self.logger.warning(&format!(
                "Lifecycle: Shutdown completed with {} failed and {} timed-out hook(s); timed-out workers may still be running.",
                failed_count, timed_out_count
            ));
        } else {
            self.logger.info("Lifecycle: Clean shutdown completed.");
        }
    }
}

pub fn new_manager(logger: Option<Arc<dyn Logger>>) -> LifecycleManager {
    LifecycleManager::new(logger)
}

pub fn new_manager_with_logger(logger: Option<Arc<dyn Logger>>) -> LifecycleManager {
    LifecycleManager::new(logger)
}
