// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Core microservice-toolbox module: LifecycleManager.hpp.
// Captures OS signals (SIGINT, SIGTERM) and executes cleanup hooks in LIFO order.
//
// DATA FLOW:
// OS Signals / RequestShutdown -> LifecycleManager::Wait() -> LIFO ExecuteCleanups()
//
// KEY PARAMETERS:
// - cleanups_: Synchronized hook stack executed in reverse registration order.
// - shutdown_requested_: Per-instance atomic wakeup flag.
// -----------------------------------------------------------------------------

#ifndef MICROSERVICE_TOOLBOX_LIFECYCLE_MANAGER_HPP
#define MICROSERVICE_TOOLBOX_LIFECYCLE_MANAGER_HPP

#include <atomic>
#include <chrono>
#include <condition_variable>
#include <csignal>
#include <exception>
#include <functional>
#include <memory>
#include <mutex>
#include <string>
#include <thread>
#include <utility>
#include <vector>
#include "../utils/Logger.hpp"

namespace microservice_toolbox {
namespace lifecycle {

using ShutdownFunc = std::function<void()>;
using CancelToken = std::shared_ptr<std::atomic<bool>>;
using CancelShutdownFunc = std::function<void(const CancelToken&)>;

struct CleanupEntry {
    std::string name;
    CancelShutdownFunc func;
};

namespace detail {

inline std::atomic<int>& PendingSignalFlag() noexcept {
    static std::atomic<int> sig{0};
    return sig;
}

inline std::atomic<bool>& GlobalShutdownFlag() noexcept {
    static std::atomic<bool> flag{false};
    return flag;
}

} // namespace detail

class LifecycleManager {
public:
    static constexpr int64_t kDefaultHookTimeoutMs = 10000;

    explicit LifecycleManager(std::shared_ptr<utils::Logger> logger = nullptr,
                              std::chrono::milliseconds hook_timeout = std::chrono::milliseconds(kDefaultHookTimeoutMs))
        : logger_(utils::EnsureSafeLogger(logger)),
          shutdown_requested_(false),
          hook_timeout_(hook_timeout) {}

    void SetHookTimeout(std::chrono::milliseconds timeout) {
        std::lock_guard<std::mutex> lock(mutex_);
        hook_timeout_ = timeout;
    }

    void SetHookTimeoutMs(int64_t timeout_ms) {
        SetHookTimeout(std::chrono::milliseconds(timeout_ms));
    }

    std::chrono::milliseconds GetHookTimeout() const {
        return hook_timeout_;
    }

    bool Register(const std::string& name, ShutdownFunc fn) {
        return RegisterWithCancel(name, [cb = std::move(fn)](const CancelToken&) {
            cb();
        });
    }

    bool RegisterWithCancel(const std::string& name, CancelShutdownFunc fn) {
        std::lock_guard<std::mutex> lock(mutex_);
        if (shutting_down_) {
            logger_->Warning("Lifecycle: Rejecting cleanup hook '" + name + "' registered after shutdown started");
            return false;
        }
        cleanups_.push_back({name, std::move(fn)});
        return true;
    }

    bool register_hook(const std::string& name, ShutdownFunc fn) {
        return Register(name, std::move(fn));
    }

    void Wait() {
        std::signal(SIGINT, SignalHandler);
        std::signal(SIGTERM, SignalHandler);

        {
            std::unique_lock<std::mutex> lock(cv_mutex_);
            while (!shutdown_requested_.load(std::memory_order_acquire) &&
                   !detail::GlobalShutdownFlag().load(std::memory_order_acquire) &&
                   detail::PendingSignalFlag().load(std::memory_order_acquire) == 0) {
                cv_.wait_for(lock, std::chrono::milliseconds(50));
            }
        }

        int sig = detail::PendingSignalFlag().exchange(0, std::memory_order_acq_rel);
        (void)detail::GlobalShutdownFlag().exchange(false, std::memory_order_acq_rel);
        if (sig != 0) {
            logger_->Info("Lifecycle: Received signal " + std::to_string(sig) + ". Initiating graceful shutdown...");
        } else {
            logger_->Info("Lifecycle: Shutdown requested. Initiating graceful shutdown...");
        }

        ExecuteCleanups();
    }

    void wait() { Wait(); }

    void ExecuteCleanups() {
        std::vector<CleanupEntry> hooks;
        std::chrono::milliseconds timeout;
        {
            std::lock_guard<std::mutex> lock(mutex_);
            if (shutting_down_) {
                return;
            }
            shutting_down_ = true;
            hooks.swap(cleanups_);
            timeout = hook_timeout_;
        }
        // Execute cleanups in reverse order (LIFO) with cooperative cancellation tokens
        for (auto it = hooks.rbegin(); it != hooks.rend(); ++it) {
            logger_->Info("Lifecycle: Running cleanup '" + it->name + "'...");
            CancelToken token = std::make_shared<std::atomic<bool>>(false);
            if (timeout.count() > 0) {
                struct HookState {
                    std::mutex mu;
                    std::condition_variable cv;
                    bool done{false};
                    std::exception_ptr err;
                };
                auto state = std::make_shared<HookState>();
                std::thread worker([fn = it->func, token, state]() {
                    std::exception_ptr captured;
                    try {
                        fn(token);
                    } catch (...) {
                        captured = std::current_exception();
                    }
                    {
                        std::lock_guard<std::mutex> lk(state->mu);
                        state->err = captured;
                        state->done = true;
                    }
                    state->cv.notify_all();
                });
                bool finished = false;
                std::exception_ptr hook_err;
                {
                    std::unique_lock<std::mutex> lk(state->mu);
                    finished = state->cv.wait_for(lk, timeout, [&state]() { return state->done; });
                    if (finished) {
                        hook_err = state->err;
                    }
                }
                if (!finished) {
                    token->store(true, std::memory_order_release);
                    worker.detach();
                    logger_->Error(
                        "Lifecycle: Cleanup '" + it->name + "' timed out after " +
                        std::to_string(timeout.count()) + "ms; cancellation signaled, advancing to remaining hooks"
                    );
                } else {
                    worker.join();
                    if (hook_err) {
                        try {
                            std::rethrow_exception(hook_err);
                        } catch (const std::exception& e) {
                            logger_->Error("Lifecycle: Cleanup '" + it->name + "' failed: " + e.what());
                        } catch (...) {
                            logger_->Error("Lifecycle: Cleanup '" + it->name + "' failed with unknown error");
                        }
                    }
                }
            } else {
                try {
                    it->func(token);
                } catch (const std::exception& e) {
                    logger_->Error("Lifecycle: Cleanup '" + it->name + "' failed: " + e.what());
                } catch (...) {
                    logger_->Error("Lifecycle: Cleanup '" + it->name + "' failed with unknown error");
                }
            }
        }
        logger_->Info("Lifecycle: Clean shutdown completed.");
    }

    void execute_cleanups() { ExecuteCleanups(); }

    void RequestInstanceShutdown() {
        shutdown_requested_.store(true, std::memory_order_release);
        cv_.notify_all();
    }

    static void RequestShutdown() {
        detail::GlobalShutdownFlag().store(true, std::memory_order_release);
    }

private:
    static void SignalHandler(int sig) {
        detail::PendingSignalFlag().store(sig, std::memory_order_release);
    }

    std::shared_ptr<utils::Logger> logger_;
    std::vector<CleanupEntry> cleanups_;
    bool shutting_down_{false};
    std::atomic<bool> shutdown_requested_;
    std::chrono::milliseconds hook_timeout_;
    std::mutex mutex_;
    std::mutex cv_mutex_;
    std::condition_variable cv_;
};

// -----------------------------------------------------------------------------

inline std::shared_ptr<LifecycleManager> NewManager() {
    return std::make_shared<LifecycleManager>(nullptr);
}

inline std::shared_ptr<LifecycleManager> NewManagerWithLogger(std::shared_ptr<utils::Logger> logger) {
    return std::make_shared<LifecycleManager>(std::move(logger));
}

inline std::shared_ptr<LifecycleManager> new_manager() {
    return NewManager();
}

inline std::shared_ptr<LifecycleManager> new_manager_with_logger(std::shared_ptr<utils::Logger> logger) {
    return NewManagerWithLogger(std::move(logger));
}

} // namespace lifecycle
} // namespace microservice_toolbox

#endif // MICROSERVICE_TOOLBOX_LIFECYCLE_MANAGER_HPP
