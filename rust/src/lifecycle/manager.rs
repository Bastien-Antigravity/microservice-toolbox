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

struct CleanupEntry {
    name: String,
    func: ShutdownFunc,
}

pub struct LifecycleManager {
    cleanups: Arc<Mutex<Vec<CleanupEntry>>>,
    shutdown_notify: Arc<Notify>,
    shutdown_requested: Arc<AtomicBool>,
    pub hook_timeout: Duration,
    logger: Arc<dyn Logger>,
}

impl LifecycleManager {
    pub fn new(logger: Option<Arc<dyn Logger>>) -> Self {
        Self {
            cleanups: Arc::new(Mutex::new(Vec::new())),
            shutdown_notify: Arc::new(Notify::new()),
            shutdown_requested: Arc::new(AtomicBool::new(false)),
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
        if let Ok(mut guard) = self.cleanups.lock() {
            guard.push(CleanupEntry {
                name: name.to_string(),
                func: Box::new(move || Box::pin(f())),
            });
        }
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
        let mut hooks = {
            match self.cleanups.lock() {
                Ok(mut guard) => std::mem::take(&mut *guard),
                Err(_) => Vec::new(),
            }
        };

        // Execute cleanups in reverse order (LIFO) without holding the mutex across awaits
        while let Some(entry) = hooks.pop() {
            self.logger.info(&format!("Lifecycle: Running cleanup '{}'...", entry.name));
            if !self.hook_timeout.is_zero() {
                match tokio::time::timeout(self.hook_timeout, (entry.func)()).await {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => {
                        self.logger.error(&format!("Lifecycle: Cleanup '{}' failed: {:?}", entry.name, e));
                    }
                    Err(_) => {
                        self.logger.error(&format!(
                            "Lifecycle: Cleanup '{}' timed out after {:?}; advancing to remaining hooks",
                            entry.name, self.hook_timeout
                        ));
                    }
                }
            } else if let Err(e) = (entry.func)().await {
                self.logger.error(&format!("Lifecycle: Cleanup '{}' failed: {:?}", entry.name, e));
            }
        }
        self.logger.info("Lifecycle: Clean shutdown completed.");
    }
}

pub fn new_manager(logger: Option<Arc<dyn Logger>>) -> LifecycleManager {
    LifecycleManager::new(logger)
}

pub fn new_manager_with_logger(logger: Option<Arc<dyn Logger>>) -> LifecycleManager {
    LifecycleManager::new(logger)
}
