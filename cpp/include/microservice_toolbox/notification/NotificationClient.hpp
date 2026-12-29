// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// High-level client facade enabling C++ microservices to dispatch direct,
// multi-channel notifications to notif-server via the libtoolbox C ABI bridge.
//
// DATA FLOW:
// C++ Domain Event -> NotificationClient::Send / SendAlert -> libtoolbox C ABI -> gRPC (Port 1027) -> notif-server
//
// KEY PARAMETERS:
// - app_config: Shared ecosystem AppConfig resolving notif_server gRPC capability.
// - target_addr: Target gRPC address (host:port) of notif-server.
// - logger: Unified ecosystem logger instance.
// -----------------------------------------------------------------------------

#ifndef MICROSERVICE_TOOLBOX_NOTIFICATION_CLIENT_HPP
#define MICROSERVICE_TOOLBOX_NOTIFICATION_CLIENT_HPP

#include <atomic>
#include <condition_variable>
#include <cstdlib>
#include <functional>
#include <iostream>
#include <memory>
#include <mutex>
#include <queue>
#include <sstream>
#include <stdexcept>
#include <string>
#include <thread>
#include <vector>

#if defined(_WIN32)
#include <windows.h>
#else
#include <dlfcn.h>
#endif

#include "../config/AppConfig.hpp"
#include "../utils/Logger.hpp"

namespace microservice_toolbox {
namespace notification {

using Logger = microservice_toolbox::utils::Logger;

// -----------------------------------------------------------------------------
// Function Pointer Types matching libnotif C ABI
// -----------------------------------------------------------------------------

typedef int (*FnNotif_SendWithTimeout)(
    const char *targetAddr, const char *level, const char *message,
    const char *attachment, const char *tagsCSV, double timeoutSec);

typedef char *(*FnNotif_GetLastError)(void);
typedef void (*FnNotif_FreeString)(char *ptr);
typedef void (*FnNotif_Close)(void);

// -----------------------------------------------------------------------------
// Dynamic Library Loader Helper for libnotif
// -----------------------------------------------------------------------------

class NotifBridgeLoader {
public:
  static NotifBridgeLoader &Instance() {
    static NotifBridgeLoader instance;
    return instance;
  }

  bool EnsureLoaded(std::string &errorOut) {
    std::lock_guard<std::mutex> lock(mu_);
    if (loaded_)
      return true;

    std::vector<std::string> candidates;
    const char *envPath = std::getenv("LIBNOTIF_PATH");
    if (envPath && *envPath) {
      candidates.push_back(envPath);
    }

    const char *home = std::getenv("HOME");
    if (!home || !*home) {
      home = std::getenv("USERPROFILE");
    }

#if defined(__APPLE__)
    if (home && *home) {
      candidates.push_back(std::string(home) + "/.bastien/lib/libnotif.dylib");
    }
    candidates.push_back("../../notif-server/notif/libnotif/libnotif.dylib");
    candidates.push_back("../notif-server/notif/libnotif/libnotif.dylib");
    candidates.push_back("notif-server/notif/libnotif/libnotif.dylib");
    candidates.push_back("/usr/local/lib/libnotif.dylib");
    candidates.push_back("lib/libnotif.dylib");
#elif defined(_WIN32)
    if (home && *home) {
      candidates.push_back(std::string(home) + "/.bastien/lib/libnotif.dll");
    }
    candidates.push_back("libnotif.dll");
    candidates.push_back("../../notif-server/notif/libnotif/libnotif.dll");
    candidates.push_back("../notif-server/notif/libnotif/libnotif.dll");
#else
    if (home && *home) {
      candidates.push_back(std::string(home) + "/.bastien/lib/libnotif.so");
    }
    candidates.push_back("../../notif-server/notif/libnotif/libnotif.so");
    candidates.push_back("../notif-server/notif/libnotif/libnotif.so");
    candidates.push_back("notif-server/notif/libnotif/libnotif.so");
    candidates.push_back("/usr/local/lib/libnotif.so");
    candidates.push_back("lib/libnotif.so");
#endif

    for (const auto &path : candidates) {
#if defined(_WIN32)
      HMODULE handle = LoadLibraryA(path.c_str());
      if (handle) {
        handle_ = handle;
        fnSend_ = (FnNotif_SendWithTimeout)GetProcAddress(
            handle, "Notif_SendWithTimeout");
        fnGetLastError_ =
            (FnNotif_GetLastError)GetProcAddress(handle, "Notif_GetLastError");
        fnFreeString_ =
            (FnNotif_FreeString)GetProcAddress(handle, "Notif_FreeString");
        fnClose_ = (FnNotif_Close)GetProcAddress(handle, "Notif_Close");
        if (fnSend_) {
          loaded_ = true;
          return true;
        }
      }
#else
      void *handle = dlopen(path.c_str(), RTLD_NOW | RTLD_GLOBAL);
      if (handle) {
        handle_ = handle;
        fnSend_ = (FnNotif_SendWithTimeout)dlsym(
            handle, "Notif_SendWithTimeout");
        fnGetLastError_ =
            (FnNotif_GetLastError)dlsym(handle, "Notif_GetLastError");
        fnFreeString_ =
            (FnNotif_FreeString)dlsym(handle, "Notif_FreeString");
        fnClose_ = (FnNotif_Close)dlsym(handle, "Notif_Close");
        if (fnSend_) {
          loaded_ = true;
          return true;
        }
      }
#endif
    }

#if defined(_WIN32)
    errorOut = "Failed to load libnotif.dll from candidate paths";
#else
    const char *dlErr = dlerror();
    errorOut = std::string("Failed to load libnotif shared library: ") +
               (dlErr ? dlErr : "file not found in candidate paths");
#endif
    return false;
  }

  FnNotif_SendWithTimeout FnSend() const { return fnSend_; }
  FnNotif_GetLastError FnGetLastError() const { return fnGetLastError_; }
  FnNotif_FreeString FnFreeString() const { return fnFreeString_; }
  FnNotif_Close FnClose() const { return fnClose_; }

  // Dispatches a libnotif CGO call on a single persistent worker thread so:
  // (1) zero OS threads are spawned per notification call, and
  // (2) libnotif's embedded Go runtime never collides with libdistconf's Go runtime TLS
  //     on the caller thread (macOS Darwin dual c-shared TLS isolation).
  int CallOnDedicatedThread(const std::function<int()> &fn) {
    struct PendingCall {
      const std::function<int()> *fn;
      int rc{0};
      bool done{false};
      std::mutex mu;
      std::condition_variable cv;
    };

    PendingCall call{&fn};
    {
      std::lock_guard<std::mutex> lock(worker_mu_);
      if (!worker_started_) {
        worker_started_ = true;
        worker_stop_ = false;
        worker_ = std::thread([this]() { WorkerLoop(); });
      }
      worker_queue_.push([&call]() {
        int res = (*call.fn)();
        {
          std::lock_guard<std::mutex> lk(call.mu);
          call.rc = res;
          call.done = true;
        }
        call.cv.notify_one();
      });
    }
    worker_cv_.notify_one();

    std::unique_lock<std::mutex> lk(call.mu);
    call.cv.wait(lk, [&call]() { return call.done; });
    return call.rc;
  }

  ~NotifBridgeLoader() {
    std::thread to_join;
    {
      std::lock_guard<std::mutex> lock(worker_mu_);
      if (worker_started_) {
        worker_stop_ = true;
        worker_started_ = false;
        to_join = std::move(worker_);
      }
    }
    worker_cv_.notify_all();
    if (to_join.joinable()) {
      to_join.join();
    }
  }

private:
  void WorkerLoop() {
    while (true) {
      std::function<void()> task;
      {
        std::unique_lock<std::mutex> lock(worker_mu_);
        worker_cv_.wait(lock, [this]() { return worker_stop_ || !worker_queue_.empty(); });
        if (worker_stop_ && worker_queue_.empty()) {
          return;
        }
        task = std::move(worker_queue_.front());
        worker_queue_.pop();
      }
      task();
    }
  }

  NotifBridgeLoader()
      : loaded_(false), handle_(nullptr), fnSend_(nullptr),
        fnGetLastError_(nullptr), fnFreeString_(nullptr), fnClose_(nullptr) {}

  bool loaded_;
  void *handle_;
  FnNotif_SendWithTimeout fnSend_;
  FnNotif_GetLastError fnGetLastError_;
  FnNotif_FreeString fnFreeString_;
  FnNotif_Close fnClose_;
  std::mutex mu_;
  std::mutex worker_mu_;
  std::condition_variable worker_cv_;
  std::queue<std::function<void()>> worker_queue_;
  bool worker_started_{false};
  bool worker_stop_{false};
  std::thread worker_;
};

// -----------------------------------------------------------------------------
// NotificationClient Class (100% Parity with Go, Python, Rust)
// -----------------------------------------------------------------------------

class NotificationClient {
public:
  /// Initializes a NotificationClient pointing to a specific target address.
  explicit NotificationClient(const std::string &target_addr,
                              std::shared_ptr<Logger> logger = nullptr)
      : target_addr_(target_addr),
        logger_(microservice_toolbox::utils::EnsureSafeLogger(logger)),
        timeout_sec_(std::make_shared<std::atomic<double>>(5.0)),
        closed_(std::make_shared<std::atomic<bool>>(false)) {
    if (target_addr_.empty()) {
      throw std::invalid_argument("target_addr cannot be empty");
    }
  }

  // ---------------------------------------------------------------------------

  /// Initializes a NotificationClient by dynamically resolving the notif_server
  /// capability address from the provided ecosystem AppConfig.
  /// Fails fast if the notif_server capability or its gRPC address is unresolvable.
  static NotificationClient FromConfig(const config::AppConfig &app_config,
                                       std::shared_ptr<Logger> logger = nullptr,
                                       const std::string &capability = "notif_server") {
    auto safe_logger = microservice_toolbox::utils::EnsureSafeLogger(logger);

    std::string addr = app_config.GetGRPCListenAddr(capability);
    if (addr.empty()) {
      throw std::runtime_error(
          "failed to resolve " + capability + " gRPC address: address is empty");
    }

    safe_logger->Info("NotificationClient configured with target address: " + addr);
    return NotificationClient(addr, safe_logger);
  }

  // ---------------------------------------------------------------------------

  /// Sets default RPC dispatch timeout in seconds.
  void SetTimeout(double seconds) {
    if (seconds > 0) {
      timeout_sec_->store(seconds, std::memory_order_release);
    }
  }

  // ---------------------------------------------------------------------------

  /// 1-line helper dispatching an untyped or informational notification
  /// with optional destination tags (e.g. "telegram", "discord").
  bool Send(const std::string &message,
            const std::vector<std::string> &tags = {}) {
    return SendWithAttachment("", message, "", tags);
  }

  // ---------------------------------------------------------------------------

  /// Dispatches a categorized notification with a specific severity level
  /// (e.g., "TRADE", "CRITICAL", "WARNING", "REPORT", "INFO") and optional tags.
  bool SendAlert(const std::string &level, const std::string &message,
                 const std::vector<std::string> &tags = {}) {
    return SendWithAttachment(level, message, "", tags);
  }

  // ---------------------------------------------------------------------------

  /// Dispatches a full notification payload including level, message,
  /// attachment reference, and destination tags.
  bool SendWithAttachment(const std::string &level, const std::string &message,
                          const std::string &attachment,
                          const std::vector<std::string> &tags = {}) {
    if (closed_->load(std::memory_order_acquire)) {
      logger_->Warning("NotificationClient dispatch rejected: client is closed");
      return false;
    }

    std::string loadErr;
    if (!NotifBridgeLoader::Instance().EnsureLoaded(loadErr)) {
      logger_->Error("NotificationClient bridge error: " + loadErr);
      return false;
    }

    // Join tags into CSV string
    std::string tagsCSV;
    for (size_t i = 0; i < tags.size(); ++i) {
      if (i > 0)
        tagsCSV += ",";
      tagsCSV += tags[i];
    }

    auto fnSend = NotifBridgeLoader::Instance().FnSend();
    double timeoutSec = timeout_sec_->load(std::memory_order_acquire);
    int rc = NotifBridgeLoader::Instance().CallOnDedicatedThread([&]() {
      return fnSend(target_addr_.c_str(), level.c_str(), message.c_str(),
                    attachment.c_str(), tagsCSV.c_str(), timeoutSec);
    });

    if (rc != 0) {
      std::string lastErr;
      auto fnGetErr = NotifBridgeLoader::Instance().FnGetLastError();
      auto fnFree = NotifBridgeLoader::Instance().FnFreeString();
      if (fnGetErr && fnFree) {
        NotifBridgeLoader::Instance().CallOnDedicatedThread([&]() {
          char *errPtr = fnGetErr();
          if (errPtr) {
            lastErr = errPtr;
            fnFree(errPtr);
          }
          return 0;
        });
      }
      logger_->Warning("Notification dispatch to " + target_addr_ +
                       " failed (rc=" + std::to_string(rc) + "): " + lastErr);
      return false;
    }

    logger_->Debug("Notification dispatched successfully to " + target_addr_ +
                   " (level=" + level + ")");
    return true;
  }

  // ---------------------------------------------------------------------------

  /// Marks the client as closed.
  void Close() { closed_->store(true, std::memory_order_release); }

  // ---------------------------------------------------------------------------

  const std::string &TargetAddr() const { return target_addr_; }

private:
  std::string target_addr_;
  std::shared_ptr<Logger> logger_;
  std::shared_ptr<std::atomic<double>> timeout_sec_;
  std::shared_ptr<std::atomic<bool>> closed_;
};

} // namespace notification
} // namespace microservice_toolbox

#endif // MICROSERVICE_TOOLBOX_NOTIFICATION_CLIENT_HPP
