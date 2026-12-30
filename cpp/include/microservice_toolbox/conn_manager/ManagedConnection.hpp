// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Resilient SafeSocket-backed ManagedConnection for C++17 with full-duplex
// send/receive concurrency, non-blocking Close() interruption, AppConfig TLS
// propagation, and WireTap per-connection SAFESOCKET telemetry.
//
// DATA FLOW:
// 1. Input: Target Endpoint or AppConfig capability and outbound/inbound byte frames.
// 2. Logic: Separates dial_mutex_, send_mutex_, and recv_mutex_ around a shared
//    SafeSocketHandle pointer so Receive() never blocks Send() or Close().
// 3. Output: Reliable framed SafeSocket I/O with automatic recovery and WireTap metrics.
//
// KEY PARAMETERS:
// - dial_mutex_: Serializes reconnect attempts without blocking active I/O.
// - send_mutex_ / recv_mutex_: Allow simultaneous full-duplex reads and writes.
// - socket_state_mutex_: Short critical section guarding shared_ptr swaps only.
// -----------------------------------------------------------------------------

#ifndef MICROSERVICE_TOOLBOX_CONN_MANAGER_MANAGED_CONNECTION_HPP
#define MICROSERVICE_TOOLBOX_CONN_MANAGER_MANAGED_CONNECTION_HPP

#include <atomic>
#include <chrono>
#include <condition_variable>
#include <iostream>
#include <memory>
#include <mutex>
#include <stdexcept>
#include <string>
#include <thread>
#include <vector>

#include "NetworkManager.hpp"
#include "SafeSocketBridge.hpp"
#include "../config/AppConfig.hpp"
#include "../wiretap/WireTap.hpp"

namespace microservice_toolbox {
namespace conn_manager {

// -----------------------------------------------------------------------------

class ManagedConnection {
public:
    ManagedConnection(const std::string& ip, const std::string& port,
                      const std::string& public_ip, const std::string& profile,
                      std::shared_ptr<NetworkManager> nm,
                      std::shared_ptr<config::AppConfig> app_config = nullptr,
                      const std::string& capability = "")
        : endpoint_(std::make_shared<const Endpoint>(ip, port, public_ip, profile)),
          nm_(std::move(nm)),
          app_config_(app_config ? std::move(app_config) : (nm_ ? nm_->app_config : nullptr)),
          capability_(capability),
          closed_(false) {}

    ManagedConnection(std::shared_ptr<const Endpoint> ep,
                      std::shared_ptr<NetworkManager> nm,
                      std::shared_ptr<config::AppConfig> app_config = nullptr,
                      const std::string& capability = "")
        : endpoint_(std::move(ep)),
          nm_(std::move(nm)),
          app_config_(app_config ? std::move(app_config) : (nm_ ? nm_->app_config : nullptr)),
          capability_(capability),
          closed_(false) {}

    ~ManagedConnection() {
        Close();
    }

    void UpdateEndpoint(const std::string& ip, const std::string& port) {
        auto old_ep = std::atomic_load(&endpoint_);
        auto next_ep = std::make_shared<const Endpoint>(
            ip, port,
            old_ep ? old_ep->public_ip : "",
            old_ep ? old_ep->profile : ""
        );
        std::atomic_store(&endpoint_, std::move(next_ep));
    }

    std::pair<std::string, std::string> GetEndpoint() const {
        auto ep = std::atomic_load(&endpoint_);
        if (!ep) return {"", ""};
        return {ep->ip, ep->port};
    }

    std::shared_ptr<const Endpoint> GetEndpointPtr() const {
        return std::atomic_load(&endpoint_);
    }

    std::shared_ptr<const Endpoint> CurrentEndpoint() {
        auto ep = std::atomic_load(&endpoint_);
        if (app_config_ && !capability_.empty()) {
            try {
                std::string new_addr = app_config_->GetListenAddr(capability_);
                if (!ep || new_addr != ep->address) {
                    auto colon_pos = new_addr.rfind(':');
                    if (colon_pos != std::string::npos) {
                        UpdateEndpoint(new_addr.substr(0, colon_pos), new_addr.substr(colon_pos + 1));
                        ep = std::atomic_load(&endpoint_);
                    }
                }
            } catch (const std::exception& e) {
                if (nm_ && nm_->logger) {
                    nm_->logger->Debug("ManagedConnection: endpoint refresh notice: " + std::string(e.what()));
                }
            }
        }
        return ep;
    }

    // Send data concurrently with Receive() without blocking Close().
    void Send(const std::vector<uint8_t>& data) {
        if (closed_.load(std::memory_order_acquire)) {
            throw std::runtime_error("ManagedConnection: connection is closed");
        }

        std::lock_guard<std::mutex> send_lock(send_mutex_);
        if (closed_.load(std::memory_order_acquire)) {
            throw std::runtime_error("ManagedConnection: connection is closed");
        }

        auto sock = EnsureConnected();
        try {
            sock->send(data);
            EmitIoTelemetry("outbound", data.size(), false);
        } catch (const DeliveryUnknownError& e) {
            EmitIoTelemetry("outbound", static_cast<size_t>(e.bytes_written()), true);
            if (nm_ && nm_->logger) {
                nm_->logger->Error(
                    "ManagedConnection: DELIVERY_UNKNOWN after partial write (" +
                    std::to_string(e.bytes_written()) + " bytes). Closing stream without replay: " +
                    std::string(e.what())
                );
            }
            InvalidateSocket(sock, std::string("partial write: ") + e.what());
            throw;
        } catch (const std::exception& e) {
            EmitIoTelemetry("outbound", 0, true);
            InvalidateSocket(sock, std::string("send failed: ") + e.what());
            if (closed_.load(std::memory_order_acquire)) {
                throw std::runtime_error("ManagedConnection: connection is closed");
            }
            if (UseBackgroundReconnect()) {
                try {
                    DialOnce();
                } catch (const std::exception& dial_err) {
                    TriggerBackgroundReconnect();
                    throw std::runtime_error(
                        "ManagedConnection: write failed (" + std::string(e.what()) +
                        "); fast reconnect failed: " + std::string(dial_err.what())
                    );
                }
            } else {
                Reconnect();
            }
            if (closed_.load(std::memory_order_acquire)) {
                throw std::runtime_error("ManagedConnection: connection is closed");
            }
            auto retry_sock = LoadSocket();
            if (!retry_sock) {
                throw std::runtime_error("ManagedConnection: stream unavailable after reconnect");
            }
            try {
                retry_sock->send(data);
                EmitIoTelemetry("outbound", data.size(), false);
            } catch (const DeliveryUnknownError& retry_du) {
                EmitIoTelemetry("outbound", static_cast<size_t>(retry_du.bytes_written()), true);
                if (nm_ && nm_->logger) {
                    nm_->logger->Error(
                        "ManagedConnection: DELIVERY_UNKNOWN after partial retry write (" +
                        std::to_string(retry_du.bytes_written()) + " bytes). Closing stream without replay: " +
                        std::string(retry_du.what())
                    );
                }
                InvalidateSocket(retry_sock, std::string("partial retry write: ") + retry_du.what());
                throw;
            } catch (const std::exception& retry_err) {
                EmitIoTelemetry("outbound", 0, true);
                InvalidateSocket(retry_sock, std::string("retry send failed: ") + retry_err.what());
                throw std::runtime_error("ManagedConnection: retry write failed: " + std::string(retry_err.what()));
            }
        }
    }

    // Receive data concurrently with Send() and interruptible immediately via Close().
    // On read failure, atomically invalidates and closes the failed socket and re-throws
    // the original read error without silently replaying Receive(); the next call reconnects.
    std::vector<uint8_t> Receive(int max_length = 65535) {
        if (closed_.load(std::memory_order_acquire)) {
            throw std::runtime_error("ManagedConnection: connection is closed");
        }

        std::lock_guard<std::mutex> recv_lock(recv_mutex_);
        if (closed_.load(std::memory_order_acquire)) {
            throw std::runtime_error("ManagedConnection: connection is closed");
        }

        auto sock = EnsureConnected();
        try {
            auto payload = sock->receive(max_length);
            EmitIoTelemetry("inbound", payload.size(), false);
            return payload;
        } catch (const std::exception& e) {
            EmitIoTelemetry("inbound", 0, true);
            InvalidateSocket(sock, std::string("receive failed: ") + e.what());
            if (closed_.load(std::memory_order_acquire)) {
                throw std::runtime_error("ManagedConnection: connection is closed");
            }
            throw;
        }
    }

    bool IsConnected() const {
        return LoadSocket() != nullptr;
    }

    // Immediately closes the active socket handle and interrupts any pending reconnect wait.
    void Close() {
        bool expected = false;
        if (closed_.compare_exchange_strong(expected, true, std::memory_order_acq_rel)) {
            {
                std::lock_guard<std::mutex> lk(close_cv_mutex_);
            }
            close_cv_.notify_all();

            std::shared_ptr<ITransportSocket> old_sock;
            {
                std::lock_guard<std::mutex> lock(socket_state_mutex_);
                old_sock = std::atomic_load(&socket_);
                std::atomic_store(&socket_, std::shared_ptr<ITransportSocket>{});
            }
            if (old_sock) {
                EmitLifecycleTelemetry(-1, "disconnect");
                if (nm_ && nm_->logger) {
                    auto ep = std::atomic_load(&endpoint_);
                    nm_->logger->Logout("ManagedConnection: Disconnected from " + (ep ? ep->address : ""));
                }
                old_sock->close();
            }
        }

        std::thread bg_to_join;
        {
            std::lock_guard<std::mutex> lk(bg_thread_mutex_);
            if (bg_thread_.joinable() && bg_thread_.get_id() != std::this_thread::get_id()) {
                bg_to_join = std::move(bg_thread_);
            }
        }
        if (bg_to_join.joinable()) {
            bg_to_join.join();
        }
    }

    void Reconnect() {
        int limit = nm_ ? nm_->max_retries : 0;
        ReconnectWithLimit(limit);
    }

    void StartBackgroundConnect() {
        if (closed_.load(std::memory_order_acquire)) return;
        TriggerBackgroundReconnect();
    }

    void ReconnectWithLimit(int max_retries) {
        std::unique_lock<std::mutex> dial_lock(dial_mutex_);
        if (closed_.load(std::memory_order_acquire)) {
            throw std::runtime_error("ManagedConnection: connection is closed");
        }
        if (LoadSocket()) return;

        int attempt = 0;
        std::string last_err;
        while (!closed_.load(std::memory_order_acquire) &&
               (max_retries == -1 || attempt < max_retries)) {
            int attempt_num = attempt + 1;
            auto ep = CurrentEndpoint();

            try {
                auto next_sock = DialEndpoint(ep);
                if (closed_.load(std::memory_order_acquire)) {
                    next_sock->close();
                    throw std::runtime_error("ManagedConnection: connection is closed");
                }

                InstallSocket(std::move(next_sock), ep);
                return;
            } catch (const std::exception& e) {
                if (closed_.load(std::memory_order_acquire)) {
                    throw std::runtime_error("ManagedConnection: connection is closed");
                }
                last_err = e.what();
                if (nm_ && nm_->on_error) {
                    nm_->on_error(attempt_num, e.what(), "ManagedConnection", "Reconnection failure to " + ep->address);
                }

                if (attempt_num % 3 == 0 && app_config_) {
                    auto st = app_config_->GetStatus();
                    if (st.mode != config::ConfigMode::LocalOnly &&
                        st.remote_sync != config::RemoteSyncState::Disabled) {
                        try {
                            app_config_->Sync();
                        } catch (const std::exception& sync_err) {
                            if (nm_ && nm_->logger) {
                                nm_->logger->Debug("ManagedConnection: 3-strike AppConfig sync notice: " + std::string(sync_err.what()));
                            }
                        }
                    }
                }

                if (max_retries != -1 && (attempt + 1) >= max_retries) {
                    break;
                }

                auto delay = nm_->GetNextDelay(attempt);
                auto now = std::chrono::steady_clock::now();
                bool should_warn = (attempt_num == 1) || !has_reconnect_warn_ ||
                                   std::chrono::duration_cast<std::chrono::seconds>(now - last_reconnect_warn_).count() >= 30;
                if (should_warn) {
                    std::string suffix;
                    if (suppressed_reconnect_warns_ > 0) {
                        suffix = " (suppressed " + std::to_string(suppressed_reconnect_warns_) + " intermediate retries)";
                    }
                    suppressed_reconnect_warns_ = 0;
                    last_reconnect_warn_ = now;
                    has_reconnect_warn_ = true;
                    nm_->logger->Warning(
                        "ManagedConnection: Reconnect attempt " + std::to_string(attempt_num) +
                        " to " + ep->address + " failed: " + e.what() +
                        ". Retrying in " + std::to_string(delay.count()) + "ms..." + suffix
                    );
                } else {
                    suppressed_reconnect_warns_++;
                    nm_->logger->Debug(
                        "ManagedConnection: Reconnect attempt " + std::to_string(attempt_num) +
                        " to " + ep->address + " failed: " + e.what() +
                        ". Retrying in " + std::to_string(delay.count()) + "ms..."
                    );
                }

                dial_lock.unlock();
                {
                    std::unique_lock<std::mutex> cv_lk(close_cv_mutex_);
                    close_cv_.wait_for(cv_lk, delay, [this]() {
                        return closed_.load(std::memory_order_acquire);
                    });
                }
                dial_lock.lock();
                if (closed_.load(std::memory_order_acquire)) {
                    throw std::runtime_error("ManagedConnection: connection is closed");
                }
                if (LoadSocket()) return;
                attempt++;
            }
        }

        if (closed_.load(std::memory_order_acquire)) {
            throw std::runtime_error("ManagedConnection: connection is closed");
        }
        auto ep = CurrentEndpoint();
        if (nm_ && nm_->logger) {
            nm_->logger->Error(
                "ManagedConnection: Reached max retries (" + std::to_string(max_retries) +
                ") for " + (ep ? ep->address : "unknown") +
                (last_err.empty() ? "" : " (last error: " + last_err + ")")
            );
        }
        throw std::runtime_error("ManagedConnection: Max retries reached for " + (ep ? ep->address : "unknown"));
    }

private:
    bool UseBackgroundReconnect() const {
        return nm_ && nm_->EffectiveReconnectMode() == ReconnectMode::Background;
    }

    std::shared_ptr<ITransportSocket> DialEndpoint(const std::shared_ptr<const Endpoint>& ep) {
        if (!ep) {
            throw std::runtime_error("ManagedConnection: endpoint is null");
        }
        if (nm_ && nm_->dialer) {
            auto sock = nm_->dialer(*ep);
            if (!sock) {
                throw std::runtime_error("ManagedConnection: custom dialer returned null socket");
            }
            return sock;
        }
        SafeSocketDialConfig cfg;
        cfg.public_ip = ep->public_ip;
        cfg.handshake_timeout_ms = static_cast<int>(nm_->connect_timeout.count());
        if (app_config_) {
            auto local_tls = app_config_->GetLocalTLSConfig(app_config_->GetServiceName());
            cfg.cert_file = local_tls.cert_file;
            cfg.key_file = local_tls.key_file;
            cfg.ca_file = local_tls.ca_file;
            cfg.verify_client = local_tls.verify_client;
            cfg.tls_mode = app_config_->GetLocal("tls.mode");
        }

        int32_t raw_handle = SafeSocketBridgeLoader::Instance().CreateClient(
            ep->profile, ep->address, cfg
        );
        return std::make_shared<SafeSocketHandle>(raw_handle);
    }

    void InstallSocket(std::shared_ptr<ITransportSocket> next_sock, const std::shared_ptr<const Endpoint>& ep) {
        std::shared_ptr<ITransportSocket> prev_sock;
        {
            std::lock_guard<std::mutex> slock(socket_state_mutex_);
            if (closed_.load(std::memory_order_acquire)) {
                next_sock->close();
                throw std::runtime_error("ManagedConnection: connection is closed");
            }
            prev_sock = std::atomic_load(&socket_);
            std::atomic_store(&socket_, std::move(next_sock));
        }
        if (prev_sock) {
            EmitLifecycleTelemetry(-1, "disconnect");
            prev_sock->close();
        }
        EmitLifecycleTelemetry(1, "connect");
        has_reconnect_warn_ = false;
        suppressed_reconnect_warns_ = 0;
        if (nm_ && nm_->logger) {
            nm_->logger->Logon("ManagedConnection: Connected to " + ep->address);
        }
    }

    void DialOnce() {
        std::lock_guard<std::mutex> dial_lock(dial_mutex_);
        if (closed_.load(std::memory_order_acquire)) {
            throw std::runtime_error("ManagedConnection: connection is closed");
        }
        if (LoadSocket()) return;
        auto ep = CurrentEndpoint();
        auto next_sock = DialEndpoint(ep);
        InstallSocket(std::move(next_sock), ep);
    }

    void TriggerBackgroundReconnect() {
        if (closed_.load(std::memory_order_acquire)) return;
        bool expected = false;
        if (!reconnecting_bg_.compare_exchange_strong(expected, true, std::memory_order_acq_rel)) {
            return;
        }
        int limit = nm_ ? nm_->max_retries : -1;
        std::thread old_finished;
        {
            std::lock_guard<std::mutex> lk(bg_thread_mutex_);
            if (closed_.load(std::memory_order_acquire)) {
                reconnecting_bg_.store(false, std::memory_order_release);
                return;
            }
            if (bg_thread_.joinable()) {
                old_finished = std::move(bg_thread_);
            }
            bg_thread_ = std::thread([this, limit]() {
                try {
                    this->ReconnectWithLimit(limit);
                } catch (const std::exception&) {
                }
                this->reconnecting_bg_.store(false, std::memory_order_release);
            });
        }
        if (old_finished.joinable() && old_finished.get_id() != std::this_thread::get_id()) {
            old_finished.join();
        }
    }

    std::shared_ptr<ITransportSocket> LoadSocket() const {
        return std::atomic_load(&socket_);
    }

    void InvalidateSocket(const std::shared_ptr<ITransportSocket>& failed, const std::string& reason = "") {
        std::shared_ptr<ITransportSocket> removed;
        {
            std::lock_guard<std::mutex> lock(socket_state_mutex_);
            auto cur = std::atomic_load(&socket_);
            if (cur && cur == failed) {
                removed = std::move(cur);
                std::atomic_store(&socket_, std::shared_ptr<ITransportSocket>{});
            }
        }
        if (removed) {
            EmitLifecycleTelemetry(-1, "disconnect");
            if (!closed_.load(std::memory_order_acquire) && nm_ && nm_->logger) {
                auto ep = std::atomic_load(&endpoint_);
                nm_->logger->Logout(
                    "ManagedConnection: Session to " + (ep ? ep->address : "") +
                    " lost" + (reason.empty() ? "" : " (" + reason + ")")
                );
            }
            removed->close();
        }
    }

    std::shared_ptr<ITransportSocket> EnsureConnected() {
        if (closed_.load(std::memory_order_acquire)) {
            throw std::runtime_error("ManagedConnection: connection is closed");
        }
        auto sock = LoadSocket();
        if (sock) return sock;

        if (UseBackgroundReconnect()) {
            if (reconnecting_bg_.load(std::memory_order_acquire)) {
                throw std::runtime_error("ManagedConnection: background reconnect in progress");
            }
            try {
                DialOnce();
            } catch (const std::exception& dial_err) {
                TriggerBackgroundReconnect();
                throw std::runtime_error("ManagedConnection: " + std::string(dial_err.what()));
            }
        } else {
            Reconnect();
        }

        sock = LoadSocket();
        if (!sock) {
            throw std::runtime_error("ManagedConnection: connection closed or unavailable");
        }
        return sock;
    }

    std::string WireTapTarget() const {
        if (!capability_.empty()) return capability_;
        auto ep = std::atomic_load(&endpoint_);
        return ep ? ep->address : "";
    }

    std::string WireTapFraming() const {
        auto ep = std::atomic_load(&endpoint_);
        return ep ? ep->wiretap_framing : std::string("SafeSocket/TCP (auto)");
    }

    void EmitLifecycleTelemetry(int64_t delta, const std::string& summary) const {
        if (!wiretap::IsEnabled()) return;
        wiretap::RecordEventWithConnDelta(
            wiretap::GetLocalService(),
            WireTapTarget(),
            "SAFESOCKET",
            WireTapFraming(),
            "safesocket:lifecycle",
            "lifecycle",
            "outbound",
            summary,
            0,
            0.0,
            false,
            false,
            delta
        );
    }

    void EmitIoTelemetry(const std::string& direction, size_t bytes, bool is_err) const {
        if (!wiretap::IsEnabled()) return;
        std::string channel = bytes == 0 ? "safesocket:heartbeat" : "safesocket:frame";
        std::string category = bytes == 0 ? "heartbeat" : "frame";
        wiretap::RecordEventWithConnDelta(
            wiretap::GetLocalService(),
            WireTapTarget(),
            "SAFESOCKET",
            WireTapFraming(),
            channel,
            category,
            direction,
            direction,
            static_cast<uint64_t>(bytes),
            0.0,
            is_err,
            false,
            0
        );
    }

    std::shared_ptr<const Endpoint> endpoint_;
    std::shared_ptr<NetworkManager> nm_;
    std::shared_ptr<config::AppConfig> app_config_;
    std::string capability_;
    std::shared_ptr<ITransportSocket> socket_;
    mutable std::mutex socket_state_mutex_;
    std::mutex dial_mutex_;
    std::mutex send_mutex_;
    std::mutex recv_mutex_;
    std::mutex close_cv_mutex_;
    std::condition_variable close_cv_;
    std::mutex bg_thread_mutex_;
    std::thread bg_thread_;
    std::atomic<bool> reconnecting_bg_{false};
    std::atomic<bool> closed_{false};
    std::chrono::steady_clock::time_point last_reconnect_warn_{};
    bool has_reconnect_warn_{false};
    uint64_t suppressed_reconnect_warns_{0};
};

// -----------------------------------------------------------------------------

inline std::shared_ptr<ManagedConnection> NetworkManager::ConnectBlocking(
    const std::string& ip, const std::string& port,
    const std::string& public_ip, const std::string& profile) {
    auto ep = std::make_shared<const Endpoint>(ip, port, public_ip, profile);
    auto mc = std::make_shared<ManagedConnection>(ep, shared_from_this());
    try {
        mc->Reconnect();
    } catch (const std::exception& e) {
        if (on_error) {
            on_error(1, e.what(), "NetworkManager", "Initial connection failed");
        }
    }
    return mc;
}

inline std::shared_ptr<ManagedConnection> NetworkManager::ConnectNonBlocking(
    const std::string& ip, const std::string& port,
    const std::string& public_ip, const std::string& profile) {
    auto ep = std::make_shared<const Endpoint>(ip, port, public_ip, profile);
    auto mc = std::make_shared<ManagedConnection>(ep, shared_from_this());
    mc->StartBackgroundConnect();
    return mc;
}

inline std::shared_ptr<ManagedConnection> NetworkManager::Connect(
    const std::string& ip, const std::string& port,
    const std::string& public_ip, const std::string& profile,
    ConnectionMode mode) {
    switch (mode) {
        case ConnectionMode::Blocking:
            return ConnectBlocking(ip, port, public_ip, profile);
        case ConnectionMode::NonBlocking:
            return ConnectNonBlocking(ip, port, public_ip, profile);
        case ConnectionMode::Indefinite: {
            auto ep = std::make_shared<const Endpoint>(ip, port, public_ip, profile);
            auto mc = std::make_shared<ManagedConnection>(ep, shared_from_this());
            try {
                mc->ReconnectWithLimit(-1);
            } catch (const std::exception& e) {
                if (on_error) {
                    on_error(1, e.what(), "NetworkManager", "Initial connection failed");
                }
            }
            return mc;
        }
        default:
            return ConnectBlocking(ip, port, public_ip, profile);
    }
}

inline std::shared_ptr<ManagedConnection> NetworkManager::ConnectCapability(
    const std::string& capability, ConnectionMode mode) {
    if (!app_config) {
        throw std::runtime_error("NetworkManager: AppConfig is null, cannot resolve capability " + capability);
    }
    std::string addr = app_config->GetListenAddr(capability);
    auto colon_pos = addr.rfind(':');
    if (colon_pos == std::string::npos) {
        throw std::runtime_error("NetworkManager: invalid address format for capability " + capability + ": " + addr);
    }
    std::string ip = addr.substr(0, colon_pos);
    std::string port = addr.substr(colon_pos + 1);
    std::string public_ip = app_config->GetPublicIP();

    std::string profile = app_config->GetCapabilityString(capability, "profile");
    if (profile.empty()) {
        profile = SafeSocketBridgeLoader::NormalizeTransportProfile(app_config->GetProfile());
    }

    auto ep = std::make_shared<const Endpoint>(ip, port, public_ip, profile);
    auto mc = std::make_shared<ManagedConnection>(ep, shared_from_this(), app_config, capability);

    if (mode == ConnectionMode::NonBlocking) {
        mc->StartBackgroundConnect();
        return mc;
    }

    try {
        mc->Reconnect();
    } catch (const std::exception& e) {
        if (on_error) {
            on_error(1, e.what(), "NetworkManager", "Failed to connect to capability " + capability);
        }
    }
    return mc;
}

} // namespace conn_manager
} // namespace microservice_toolbox

#endif // MICROSERVICE_TOOLBOX_CONN_MANAGER_MANAGED_CONNECTION_HPP
