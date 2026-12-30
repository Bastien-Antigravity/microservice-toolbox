// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Core microservice-toolbox module: NetworkManager.hpp.
//
// DATA FLOW:
// Callers -> NetworkManager.hpp -> Processed Output
//
// KEY PARAMETERS:
// - Standard module parameters.
// -----------------------------------------------------------------------------

#ifndef MICROSERVICE_TOOLBOX_CONN_MANAGER_NETWORK_MANAGER_HPP
#define MICROSERVICE_TOOLBOX_CONN_MANAGER_NETWORK_MANAGER_HPP

#include <chrono>
#include <cmath>
#include <functional>
#include <memory>
#include <optional>
#include <random>
#include <string>
#include <thread>
#include "../utils/Logger.hpp"

namespace microservice_toolbox {
namespace config {
class AppConfig;
}
namespace conn_manager {

class ManagedConnection; // Forward declaration
class ITransportSocket;  // Forward declaration

struct Endpoint {
    std::string ip;
    std::string port;
    std::string public_ip;
    std::string profile;
    std::string address;
    std::string wiretap_framing;

    Endpoint(std::string i, std::string p, std::string pub = "", std::string prof = "")
        : ip(std::move(i)), port(std::move(p)), public_ip(std::move(pub)), profile(std::move(prof)) {
        if (port.empty()) {
            address = ip;
        } else {
            std::string trimmed = ip;
            if (!trimmed.empty() && trimmed.front() == '[' && trimmed.back() == ']') {
                trimmed = trimmed.substr(1, trimmed.size() - 2);
            }
            if (trimmed.find(':') != std::string::npos) {
                address = "[" + trimmed + "]:" + port;
            } else {
                address = trimmed + ":" + port;
            }
        }
        std::string norm_prof = profile;
        if (norm_prof.empty() || norm_prof == "standalone" || norm_prof == "test" ||
            norm_prof == "staging" || norm_prof == "production" || norm_prof == "default") {
            norm_prof = "auto";
        }
        wiretap_framing = "SafeSocket/TCP (" + norm_prof + ")";
    }
};

using OnErrorHandler = std::function<void(int attempt, const std::string& error, const std::string& source, const std::string& msg)>;

enum class ConnectionMode {
    Blocking,
    NonBlocking,
    Indefinite
};

enum class ReconnectMode {
    Background = 0,
    Blocking = 1
};

using TransportDialer = std::function<std::shared_ptr<ITransportSocket>(const Endpoint&)>;

/**
 * NetworkManager handles reliable connection establishment policy with retries.
 * Implements backoff and jitter.
 */
class NetworkManager : public std::enable_shared_from_this<NetworkManager> {
public:
    int max_retries; // -1 for infinite
    std::chrono::milliseconds base_delay;
    std::chrono::milliseconds max_delay;
    std::chrono::milliseconds connect_timeout;
    double backoff;
    double jitter;
    OnErrorHandler on_error;
    std::shared_ptr<utils::Logger> logger;
    std::shared_ptr<config::AppConfig> app_config;
    std::optional<ReconnectMode> reconnect_mode;
    TransportDialer dialer;

    NetworkManager(int max_retries, int base_delay_ms, int max_delay_ms, int connect_timeout_ms, double backoff, double jitter, std::shared_ptr<utils::Logger> logger = nullptr, std::shared_ptr<config::AppConfig> app_config = nullptr)
        : max_retries(max_retries),
          base_delay(base_delay_ms),
          max_delay(max_delay_ms),
          connect_timeout(connect_timeout_ms),
          backoff(backoff),
          jitter(jitter),
          on_error(nullptr),
          logger(utils::EnsureSafeLogger(logger)),
          app_config(std::move(app_config)),
          reconnect_mode(std::nullopt),
          dialer(nullptr) {}

    std::shared_ptr<NetworkManager> WithReconnectMode(ReconnectMode mode) {
        reconnect_mode = mode;
        return shared_from_this();
    }

    std::shared_ptr<NetworkManager> WithDialer(TransportDialer custom_dialer) {
        dialer = std::move(custom_dialer);
        return shared_from_this();
    }

    ReconnectMode EffectiveReconnectMode() const {
        if (reconnect_mode.has_value()) {
            return *reconnect_mode;
        }
        return (max_retries == -1) ? ReconnectMode::Background : ReconnectMode::Blocking;
    }

    std::chrono::milliseconds GetNextDelay(int attempt) {
        double delay = base_delay.count() * std::pow(backoff, attempt);
        if (delay > max_delay.count()) {
            delay = max_delay.count();
        }

        if (jitter > 0) {
            thread_local std::mt19937 rng(std::random_device{}());
            std::uniform_real_distribution<double> dist(0, jitter * delay);
            delay += dist(rng);
            if (delay > max_delay.count()) {
                delay = max_delay.count();
            }
        }

        return std::chrono::milliseconds(static_cast<long long>(delay));
    }

    // High-level connection API
    std::shared_ptr<ManagedConnection> ConnectBlocking(const std::string& ip, const std::string& port, 
                                                       const std::string& public_ip, const std::string& profile);
    
    std::shared_ptr<ManagedConnection> ConnectNonBlocking(const std::string& ip, const std::string& port, 
                                                          const std::string& public_ip, const std::string& profile);

    std::shared_ptr<ManagedConnection> Connect(const std::string& ip, const std::string& port, 
                                               const std::string& public_ip, const std::string& profile, 
                                               ConnectionMode mode);

    std::shared_ptr<ManagedConnection> ConnectCapability(const std::string& capability, ConnectionMode mode = ConnectionMode::Blocking);

    // Unified Factory Method combining AppConfig and Logger in one function with pointers.
    // Defaults to infinite retries (-1) for 1:1 parity with Go NewNetworkManager & Python.
    static std::shared_ptr<NetworkManager> New(std::shared_ptr<config::AppConfig> ac = nullptr, std::shared_ptr<utils::Logger> logger = nullptr) {
        return std::make_shared<NetworkManager>(-1, 200, 5000, 2000, 2.0, 0.2, logger, ac);
    }

    // Static Factory Methods for Strategies
    static std::shared_ptr<NetworkManager> NewWithConfig(std::shared_ptr<config::AppConfig> ac, std::shared_ptr<utils::Logger> logger = nullptr) {
        return New(ac, logger);
    }

    static std::shared_ptr<NetworkManager> NewCritical(std::shared_ptr<utils::Logger> logger = nullptr) {
        return std::make_shared<NetworkManager>(-1, 200, 10000, 5000, 2.0, 0.2, logger);
    }

    static std::shared_ptr<NetworkManager> NewStandard(std::shared_ptr<utils::Logger> logger = nullptr) {
        return std::make_shared<NetworkManager>(10, 500, 30000, 5000, 1.5, 0.1, logger);
    }

    static std::shared_ptr<NetworkManager> NewPerformance(std::shared_ptr<utils::Logger> logger = nullptr) {
        return std::make_shared<NetworkManager>(-1, 100, 2000, 1000, 1.2, 0.1, logger);
    }
};

} // namespace conn_manager
} // namespace microservice_toolbox

#endif // MICROSERVICE_TOOLBOX_CONN_MANAGER_NETWORK_MANAGER_HPP
