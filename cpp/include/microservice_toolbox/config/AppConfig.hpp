// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// High-level application configuration interface providing typed accessors and resolution.
//
// DATA FLOW:
// Config Hierarchy -> AppConfig Resolution -> Service Endpoint Strings
//
// KEY PARAMETERS:
// - capability: Target service capability name.
// -----------------------------------------------------------------------------

#ifndef MICROSERVICE_TOOLBOX_APP_CONFIG_HPP
#define MICROSERVICE_TOOLBOX_APP_CONFIG_HPP

#include <algorithm>
#include <cctype>
#include <chrono>
#include <cstdlib>
#include <ctime>
#include <fstream>
#include <iomanip>
#include <iostream>
#include <map>
#include <memory>
#include <mutex>
#include <optional>
#include <shared_mutex>
#include <sstream>
#include <stdexcept>
#include <string>
#include <vector>

#include "../utils/Logger.hpp"
#include "../version/Version.hpp"
#include "CommandLine.hpp"
#include "DistConf.hpp"
#include "json.hpp"

namespace microservice_toolbox {
namespace config {

using Logger = microservice_toolbox::utils::Logger;
using NoOpLogger = microservice_toolbox::utils::NoOpLogger;
using StdOutLogger = microservice_toolbox::utils::StdOutLogger;

enum class ConfigMode {
  LocalOnly,
  RemoteOptional,
  RemoteRequired,
};

enum class RemoteSyncState {
  Connected,
  Degraded,
  Disabled,
};

struct ConfigStatus {
  bool ready = false;
  ConfigMode mode = ConfigMode::LocalOnly;
  RemoteSyncState remote_sync = RemoteSyncState::Disabled;
  std::string last_sync;
  std::string source;
};

inline std::string ConfigModeToString(ConfigMode mode) {
  switch (mode) {
  case ConfigMode::LocalOnly:
    return "LOCAL_ONLY";
  case ConfigMode::RemoteOptional:
    return "REMOTE_OPTIONAL";
  case ConfigMode::RemoteRequired:
    return "REMOTE_REQUIRED";
  }
  return "LOCAL_ONLY";
}

inline std::string RemoteSyncStateToString(RemoteSyncState st) {
  switch (st) {
  case RemoteSyncState::Connected:
    return "CONNECTED";
  case RemoteSyncState::Degraded:
    return "DEGRADED";
  case RemoteSyncState::Disabled:
    return "DISABLED";
  }
  return "DISABLED";
}

inline ConfigMode ParseConfigMode(const std::string &raw) {
  std::string s;
  for (unsigned char ch : raw) {
    if (!std::isspace(ch)) {
      s.push_back(static_cast<char>(std::toupper(ch)));
    }
  }
  if (s == "LOCAL_ONLY") {
    return ConfigMode::LocalOnly;
  }
  if (s == "REMOTE_OPTIONAL") {
    return ConfigMode::RemoteOptional;
  }
  if (s == "REMOTE_REQUIRED") {
    return ConfigMode::RemoteRequired;
  }
  throw std::invalid_argument(
      "invalid config_mode '" + raw +
      "': expected LOCAL_ONLY, REMOTE_OPTIONAL, or REMOTE_REQUIRED");
}

inline bool IsLocalOnlyProfile(const std::string &profile) {
  std::string p;
  for (unsigned char ch : profile) {
    if (!std::isspace(ch)) {
      p.push_back(static_cast<char>(std::tolower(ch)));
    }
  }
  return p.empty() || p == "standalone" || p == "test" || p == "empty" ||
         p == "local" || p == "default";
}

/**
 * LocalTLSConfig holds non-secret certificate paths and verify toggles from `local.tls`.
 */
struct LocalTLSConfig {
  std::string cert_file;
  std::string key_file;
  std::string ca_file;
  std::optional<bool> verify_client;

  bool ShouldVerifyClient() const {
    return verify_client.has_value() ? verify_client.value() : !ca_file.empty();
  }

  bool IsEmpty() const {
    return cert_file.empty() && key_file.empty() && ca_file.empty() &&
           !verify_client.has_value();
  }
};

/**
 * AppConfig is the C++ implementation of the Microservice Toolbox configuration
 * loader. It provides a unified, hardened API across the polyglot ecosystem.
 */
class AppConfig {
public:
  explicit AppConfig(const std::string &profile,
                     std::shared_ptr<Logger> logger = nullptr,
                     const CLIArgs &args = {})
      : profile_(args.profile.empty() ? profile : args.profile),
        logger_(microservice_toolbox::utils::EnsureSafeLogger(logger)),
        args_(args) {

    try {
      std::optional<ConfigMode> explicit_mode;
      std::string mode_hint = args_.config_mode;
      if (mode_hint.empty()) {
        if (const char *env_mode = std::getenv("CONFIG_MODE"); env_mode && *env_mode) {
          mode_hint = env_mode;
        }
      }
      if (!mode_hint.empty()) {
        explicit_mode = ParseConfigMode(mode_hint);
      }

      if (args_.docker_guard_suppressed) {
        logger_->Warning(
            "Toolbox (C++): Running in Docker. Ignoring CLI network overrides "
            "to preserve network-aware resolution.");
      }

      LoadPublicKey();

      std::string engine_profile = profile_;
      if (explicit_mode.has_value() && explicit_mode.value() == ConfigMode::LocalOnly &&
          !IsLocalOnlyProfile(profile_)) {
        engine_profile = "standalone";
      }

      config_ = std::make_unique<distconf::DistConfig>(engine_profile);
      logger_->Info("libdistconf session initialized for profile: " + profile_);

      // Full FFI Bridge Sync: Fetch entire config state once
      SyncFromBridge();

      // Phase 2: Manual loading of 'local' section (Parity with Go Toolbox)
      LoadLocalOverrides();

      // Phase 3: Apply CLI Overrides
      ApplyCLIOverrides();

      // Phase 4: Validate Unique Endpoints (Parity with Go, Python, Rust)
      ValidateUniquePorts();

      // Phase 5: Finalize ConfigMode & Observable ConfigStatus
      ConfigMode resolved_mode = ConfigMode::LocalOnly;
      if (explicit_mode.has_value()) {
        resolved_mode = explicit_mode.value();
      } else {
        std::string local_mode = GetLocal("config_mode");
        if (!local_mode.empty()) {
          resolved_mode = ParseConfigMode(local_mode);
        } else if (IsLocalOnlyProfile(profile_)) {
          resolved_mode = ConfigMode::LocalOnly;
        } else {
          resolved_mode = ConfigMode::RemoteOptional;
        }
      }

      auto now_iso_utc = []() {
        auto now = std::chrono::system_clock::now();
        std::time_t t = std::chrono::system_clock::to_time_t(now);
        std::tm tm_utc{};
#if defined(_WIN32)
        gmtime_s(&tm_utc, &t);
#else
        gmtime_r(&t, &tm_utc);
#endif
        std::ostringstream oss;
        oss << std::put_time(&tm_utc, "%Y-%m-%dT%H:%M:%SZ");
        return oss.str();
      };

      if (resolved_mode == ConfigMode::LocalOnly) {
        status_ = ConfigStatus{true, ConfigMode::LocalOnly, RemoteSyncState::Disabled, "", "local_yaml"};
      } else if (resolved_mode == ConfigMode::RemoteOptional) {
        bool remote_ok = !IsLocalOnlyProfile(engine_profile) && config_->Sync();
        if (remote_ok) {
          status_ = ConfigStatus{true, ConfigMode::RemoteOptional, RemoteSyncState::Connected, now_iso_utc(), "distributed_config_remote"};
        } else {
          status_ = ConfigStatus{true, ConfigMode::RemoteOptional, RemoteSyncState::Degraded, "", "local_yaml_degraded"};
        }
      } else {
        if (IsLocalOnlyProfile(engine_profile) || !config_->Sync()) {
          throw std::runtime_error(
              "CONFIG_MODE=REMOTE_REQUIRED failed remote config-server synchronization for profile '" +
              profile_ + "'");
        }
        status_ = ConfigStatus{true, ConfigMode::RemoteRequired, RemoteSyncState::Connected, now_iso_utc(), "distributed_config_remote"};
      }
    } catch (const std::exception &e) {
      logger_->Error(std::string("Failed to initialize DistConf: ") + e.what());
      throw;
    }
  }

  void SetLogger(std::shared_ptr<Logger> logger) {
    logger_ = microservice_toolbox::utils::EnsureSafeLogger(logger);
  }

  std::shared_ptr<Logger> GetLogger() const {
    return logger_;
  }

  bool Sync() {
    bool ok = config_->Sync();
    if (ok) {
      SyncFromBridge();
    }
    return ok;
  }

  std::string GetPublicIP() const {
    std::shared_lock<std::shared_mutex> lock(data_mutex_);
    if (data_.contains("common") && data_["common"].contains("public_ip") &&
        data_["common"]["public_ip"].is_string()) {
      return data_["common"]["public_ip"].get<std::string>();
    }
    return "";
  }

  std::string GetServiceName() const {
    std::shared_lock<std::shared_mutex> lock(data_mutex_);
    if (data_.contains("common") && data_["common"].contains("name") &&
        data_["common"]["name"].is_string()) {
      return data_["common"]["name"].get<std::string>();
    }
    return "";
  }

  /**
   * Explicit C ABI v1 lookup distinguishing missing key (std::nullopt) from FFI errors (throws).
   */
  std::optional<std::string> Lookup(const std::string &section,
                                    const std::string &key) const {
    if (!config_) {
      throw std::runtime_error("AppConfig: DistConfig bridge is not initialized");
    }
    return config_->Lookup(section, key);
  }

  std::string GetVersion() const {
    return microservice_toolbox::version::GetVersion();
  }

  std::string DecryptSecret(const std::string &ciphertext) const {
    if (ciphertext.size() < 5 || ciphertext.compare(0, 4, "ENC(") != 0 ||
        ciphertext.back() != ')') {
      return ciphertext;
    }
    return config_->Decrypt(ciphertext);
  }

  std::string GetListenAddr(const std::string &capability) const {
    if (auto overridden = resolveCLIOverrideAddr(capability, "ip", "port"); overridden.has_value()) {
      return *overridden;
    }
    return validateResolvedAddr(config_->GetAddress(capability), "Capability", capability);
  }

  std::string GetGRPCListenAddr(const std::string &capability) const {
    if (auto overridden = resolveCLIOverrideAddr(capability, "grpc_ip", "grpc_port"); overridden.has_value()) {
      return *overridden;
    }
    return validateResolvedAddr(config_->GetGRPCAddress(capability), "gRPC capability", capability);
  }

  std::string GetRESTAddr(const std::string &capability) const {
    return validateResolvedAddr(config_->GetRESTAddress(capability), "REST capability", capability);
  }

private:
  std::optional<std::string> resolveCLIOverrideAddr(const std::string &capability,
                                                    const std::string &host_key,
                                                    const std::string &port_key) const {
    if (cli_override_target_.empty() || capability != cli_override_target_) {
      return std::nullopt;
    }
    auto it_h = cli_cap_overrides_.find(host_key);
    auto it_p = cli_cap_overrides_.find(port_key);
    if (it_h == cli_cap_overrides_.end() && it_p == cli_cap_overrides_.end()) {
      return std::nullopt;
    }
    std::string base_addr = (host_key == "grpc_ip") ? config_->GetGRPCAddress(capability)
                                                    : config_->GetAddress(capability);
    std::string base_host;
    std::string base_port;
    auto colon = base_addr.rfind(':');
    if (colon != std::string::npos) {
      std::string cand_host = base_addr.substr(0, colon);
      if (cand_host.empty() || cand_host.front() == '[' || cand_host.find(':') == std::string::npos) {
        base_host = std::move(cand_host);
        base_port = base_addr.substr(colon + 1);
      }
    }
    if (base_host.empty() || base_port.empty()) {
      std::shared_lock<std::shared_mutex> lock(data_mutex_);
      if (data_.contains("capabilities") && data_["capabilities"].contains(capability)) {
        const auto &cap = data_["capabilities"][capability];
        if (base_host.empty()) {
          if (cap.contains(host_key) && cap[host_key].is_string()) {
            base_host = cap[host_key].get<std::string>();
          } else if (host_key != "ip" && cap.contains("ip") && cap["ip"].is_string()) {
            base_host = cap["ip"].get<std::string>();
          }
        }
        if (base_port.empty() && cap.contains(port_key)) {
          base_port = cap[port_key].is_string() ? cap[port_key].get<std::string>() : cap[port_key].dump();
        }
      }
    }
    std::string h = (it_h != cli_cap_overrides_.end()) ? it_h->second : base_host;
    std::string p = (it_p != cli_cap_overrides_.end()) ? it_p->second : base_port;
    if (h.empty() || p.empty()) {
      return std::nullopt;
    }
    if (h.find(':') != std::string::npos && h.front() != '[') {
      return "[" + h + "]:" + p;
    }
    return h + ":" + p;
  }
  std::string validateResolvedAddr(const std::string &addr, const std::string &label,
                                   const std::string &capability) const {
    if (!addr.empty()) {
      return addr;
    }
    std::string err = config_->GetLastError();
    if (err.empty()) {
      throw std::runtime_error(label + " not found or address resolution failed: " + capability);
    }
    if (err.find(capability) == std::string::npos) {
      throw std::runtime_error(label + " '" + capability + "' resolution failed: " + err);
    }
    throw std::runtime_error(err);
  }

public:


  /**
   * Access service-specific local configuration (immutable post-construction; lock-free).
   * Supports nested lookups using dot notation (e.g., "database.host").
   */
  std::string GetLocal(const std::string &key) const {
    // Look in our private local config member (Ecosystem Parity)
    try {
      auto current = local_data_;
      std::stringstream ss(key);
      std::string part;
      while (std::getline(ss, part, '.')) {
        if (current.contains(part)) {
          current = current[part];
        } else {
          return "";
        }
      }
      if (current.is_string())
        return current.get<std::string>();
      return current.dump();
    } catch (...) {
    }
    return "";
  }

  /**
   * Unmarshals the 'local' configuration section into a target type.
   * Uses nlohmann::json's automatic mapping.
   */
  template <typename T> void UnmarshalLocal(T &target) const {
    target = local_data_.get<T>();
  }

  /**
   * Returns the entire 'local' configuration as a JSON object.
   * Parity with Go's raw local map.
   */
  nlohmann::json GetLocalJSON() const {
    return local_data_;
  }

  /**
   * Resolves TLS configuration strictly from `local.tls` (or service-scoped `local.<service>.tls`).
   * Supports `-` <-> `_` service key normalization matching Go, Python, and Rust.
   */
  LocalTLSConfig GetLocalTLSConfig(const std::string &service_key = "") const {
    LocalTLSConfig out;
    if (!local_data_.is_object()) {
      return out;
    }
    auto trim_str = [](std::string s) {
      size_t start = 0;
      while (start < s.size() && std::isspace(static_cast<unsigned char>(s[start]))) ++start;
      size_t end = s.size();
      while (end > start && std::isspace(static_cast<unsigned char>(s[end - 1]))) --end;
      return s.substr(start, end - start);
    };
    auto apply_tls_obj = [&](const nlohmann::json &tls_obj) {
      if (!tls_obj.is_object()) return;
      if (tls_obj.contains("cert_file") && tls_obj["cert_file"].is_string()) {
        std::string v = trim_str(tls_obj["cert_file"].get<std::string>());
        if (!v.empty()) out.cert_file = v;
      }
      if (tls_obj.contains("key_file") && tls_obj["key_file"].is_string()) {
        std::string v = trim_str(tls_obj["key_file"].get<std::string>());
        if (!v.empty()) out.key_file = v;
      }
      if (tls_obj.contains("ca_file") && tls_obj["ca_file"].is_string()) {
        std::string v = trim_str(tls_obj["ca_file"].get<std::string>());
        if (!v.empty()) out.ca_file = v;
      }
      if (tls_obj.contains("verify_client")) {
        const auto &vc = tls_obj["verify_client"];
        if (vc.is_boolean()) {
          out.verify_client = vc.get<bool>();
        } else if (vc.is_string()) {
          std::string low = trim_str(vc.get<std::string>());
          std::transform(low.begin(), low.end(), low.begin(),
                         [](unsigned char c) { return static_cast<char>(std::tolower(c)); });
          if (low == "true") out.verify_client = true;
          else if (low == "false") out.verify_client = false;
        }
      }
    };
    if (local_data_.contains("tls")) {
      apply_tls_obj(local_data_["tls"]);
    }
    if (!service_key.empty()) {
      std::string exact = trim_str(service_key);
      std::string under = exact;
      std::replace(under.begin(), under.end(), '-', '_');
      std::string dash = exact;
      std::replace(dash.begin(), dash.end(), '_', '-');
      for (const auto &cand : {exact, under, dash}) {
        if (!cand.empty() && local_data_.contains(cand) &&
            local_data_[cand].is_object() &&
            local_data_[cand].contains("tls")) {
          apply_tls_obj(local_data_[cand]["tls"]);
          break;
        }
      }
    }
    return out;
  }

  /**
   * Reads an optional string setting from capabilities.<capName>.<key>.
   */
  std::string GetCapabilityString(const std::string &cap_name, const std::string &key) const {
    std::shared_lock<std::shared_mutex> lock(data_mutex_);
    if (!data_.is_object() || !data_.contains("capabilities") || !data_["capabilities"].is_object()) {
      return "";
    }
    const auto &caps = data_["capabilities"];
    if (!caps.contains(cap_name) || !caps[cap_name].is_object()) {
      return "";
    }
    const auto &cap = caps[cap_name];
    if (cap.contains(key) && cap[key].is_string()) {
      return cap[key].get<std::string>();
    }
    return "";
  }

  /**
   * Access the 'common' configuration block.
   */
  nlohmann::json GetCommon() const {
    std::shared_lock<std::shared_mutex> lock(data_mutex_);
    if (data_.contains("common")) {
      return data_["common"];
    }
    return nlohmann::json::object();
  }

  void OnLiveConfUpdate(std::function<void(const std::string&)> callback) {
    config_->OnLiveConfUpdate([this, callback](const std::string& json_data) {
        SyncFromBridge(); // Refresh local mirror BEFORE invoking user callback
        {
          std::unique_lock<std::shared_mutex> lock(data_mutex_);
          if (status_.mode != ConfigMode::LocalOnly) {
            status_.remote_sync = RemoteSyncState::Connected;
            status_.source = "distributed_config_remote";
          }
        }
        callback(json_data);
    });
  }

  void OnRegistryUpdate(std::function<void(const std::string&)> callback) {
    config_->OnRegistryUpdate([this, callback](const std::string& json_data) {
        SyncFromBridge();
        callback(json_data);
    });
  }

  bool ShareConfig(const nlohmann::json& payload) {
    return config_->ShareConfig(payload.dump());
  }

  distconf::DistConfig &GetRawConfig() { return *config_; }
  const std::string &GetProfile() const { return profile_; }
  const CLIArgs &GetArgs() const { return args_; }
  ConfigStatus GetStatus() const {
    std::shared_lock<std::shared_mutex> lock(data_mutex_);
    return status_;
  }

  void ValidateUniquePorts() const {
    std::vector<std::string> cap_names;
    {
      std::shared_lock<std::shared_mutex> lock(data_mutex_);
      if (!data_.contains("capabilities") || !data_["capabilities"].is_object()) {
        return;
      }
      for (auto it = data_["capabilities"].begin(); it != data_["capabilities"].end(); ++it) {
        cap_names.push_back(it.key());
      }
    }

    struct Endpoint {
      std::string ip;
      int port;
      bool operator<(const Endpoint &other) const {
        if (ip != other.ip) return ip < other.ip;
        return port < other.port;
      }
    };

    auto normalize_ip = [](const std::string &ip_in) {
      std::string s = ip_in;
      auto first = s.find_first_not_of(" \t\r\n");
      if (first == std::string::npos) return std::string();
      auto last = s.find_last_not_of(" \t\r\n");
      s = s.substr(first, last - first + 1);
      if (s.size() >= 2 && s.front() == '[' && s.back() == ']') {
        s = s.substr(1, s.size() - 2);
      }
      std::transform(s.begin(), s.end(), s.begin(), [](unsigned char c) { return std::tolower(c); });
      if (s == "localhost") return std::string("127.0.0.1");
      return s;
    };

    auto is_wildcard_ip = [](const std::string &ip) {
      return ip == "0.0.0.0" || ip == "::";
    };

    std::map<Endpoint, std::string> seen;

    auto check_and_add = [&](const std::string &ip_val, int port_val, const std::string &desc) {
      if (ip_val.empty() || port_val <= 0) return;
      std::string nip = normalize_ip(ip_val);
      for (const auto &kv : seen) {
        if (kv.first.port == port_val) {
          if (nip == kv.first.ip || is_wildcard_ip(nip) || is_wildcard_ip(kv.first.ip)) {
            throw std::runtime_error("Duplicate endpoint detected: " + ip_val + ":" + std::to_string(port_val) +
                                     " for " + desc + " conflicts with " + kv.first.ip + ":" +
                                     std::to_string(kv.first.port) + " for " + kv.second);
          }
        }
      }
      seen[{nip, port_val}] = desc;
    };

    auto check_addr = [&](const std::string &addr, const std::string &desc) {
      if (addr.empty()) return;
      auto colon = addr.rfind(':');
      if (colon == std::string::npos) return;
      std::string host = addr.substr(0, colon);
      if (host.empty()) return;
      if (host.front() != '[' && host.find(':') != std::string::npos) {
        return; // Unbracketed IPv6 literal without port
      }
      std::string port_str = addr.substr(colon + 1);
      int p = 0;
      try {
        size_t consumed = 0;
        p = std::stoi(port_str, &consumed);
        if (consumed != port_str.size()) {
          throw std::runtime_error("Invalid port '" + port_str + "' for " + desc + ": non-numeric characters");
        }
      } catch (const std::runtime_error &) {
        throw;
      } catch (const std::exception &) {
        throw std::runtime_error("Invalid port '" + port_str + "' for " + desc + ": must be an integer in 1..65535");
      }
      if (p < 1 || p > 65535) {
        throw std::runtime_error("Invalid port '" + port_str + "' for " + desc + ": out of TCP/UDP range 1..65535");
      }
      check_and_add(host, p, desc);
    };

    for (const auto &cap_name : cap_names) {
      std::string lAddr, gAddr, rAddr;
      try { lAddr = GetListenAddr(cap_name); } catch (...) {}
      try { gAddr = GetGRPCListenAddr(cap_name); } catch (...) {}
      try { rAddr = GetRESTAddr(cap_name); } catch (...) {}
      check_addr(lAddr, cap_name + " (TCP)");
      check_addr(gAddr, cap_name + " (gRPC)");
      check_addr(rAddr, cap_name + " (REST)");
    }
  }

private:
  std::string profile_;
  std::shared_ptr<Logger> logger_;
  std::unique_ptr<distconf::DistConfig> config_;
  mutable std::shared_mutex data_mutex_;
  nlohmann::json data_;
  nlohmann::json local_data_;
  std::string cli_override_target_;
  std::map<std::string, std::string> cli_cap_overrides_;
  CLIArgs args_;
  ConfigStatus status_;

  void ReapplyCLIMirrorLocked() {
    if (!args_.name.empty()) {
      data_["common"]["name"] = args_.name;
    }
    if (!cli_override_target_.empty() && !cli_cap_overrides_.empty()) {
      if (!data_.contains("capabilities") || !data_["capabilities"].is_object()) {
        data_["capabilities"] = nlohmann::json::object();
      }
      if (!data_["capabilities"].contains(cli_override_target_) ||
          !data_["capabilities"][cli_override_target_].is_object()) {
        data_["capabilities"][cli_override_target_] = nlohmann::json::object();
      }
      for (const auto &kv : cli_cap_overrides_) {
        data_["capabilities"][cli_override_target_][kv.first] = kv.second;
      }
    }
  }

  void SyncFromBridge() {
    try {
      std::string json_raw = config_->GetFullConfig();
      nlohmann::json parsed = nlohmann::json::parse(json_raw);
      {
        std::unique_lock<std::shared_mutex> lock(data_mutex_);
        data_ = std::move(parsed);
        ReapplyCLIMirrorLocked();
      }
      logger_->Debug("Full FFI Bridge Sync completed successfully");
    } catch (const std::exception &e) {
      std::string err = config_->GetLastError();
      if (!err.empty()) {
        logger_->Warning("FFI Bridge Sync failed (preserving last valid snapshot): " + err);
      } else {
        logger_->Warning(std::string("FFI Bridge Sync failed (preserving last valid snapshot): ") + e.what());
      }
    }
  }

  void LoadPublicKey() const {
    const char *existing = std::getenv("BASTIEN_PUBLIC_KEY_PATH");
    if (existing && std::string(existing).size() > 0) {
      return;
    }
    bool is_production = false;
    {
      std::string low_prof = profile_;
      std::transform(low_prof.begin(), low_prof.end(), low_prof.begin(),
                     [](unsigned char c) { return static_cast<char>(std::tolower(c)); });
      if (low_prof == "production") {
        is_production = true;
      }
      if (const char *app_env = std::getenv("APP_ENV"); app_env && *app_env) {
        std::string low_env(app_env);
        std::transform(low_env.begin(), low_env.end(), low_env.begin(),
                       [](unsigned char c) { return static_cast<char>(std::tolower(c)); });
        if (low_env == "production") {
          is_production = true;
        }
      }
    }
    std::vector<std::string> candidates = {"/etc/bastien/public.pem"};
    if (!is_production) {
      candidates.push_back("./public.pem");
    }
    const char *home = std::getenv("HOME");
    if (!home || !*home) {
      home = std::getenv("USERPROFILE");
    }
    if (home && std::string(home).size() > 0) {
      candidates.push_back(std::string(home) + "/.bastien/keys/public.pem");
    }
    for (const auto &path : candidates) {
      std::ifstream f(path);
      if (f.good()) {
#ifdef _WIN32
        _putenv_s("BASTIEN_PUBLIC_KEY_PATH", path.c_str());
#else
        setenv("BASTIEN_PUBLIC_KEY_PATH", path.c_str(), 1);
#endif
        return;
      }
    }
  }

  void LoadLocalOverrides() {
    std::vector<std::string> candidates;
    if (!args_.conf.empty()) {
      candidates.push_back(args_.conf);
    }
    if (const char *cfg_path = std::getenv("CONFIG_PATH"); cfg_path && std::string(cfg_path).size() > 0) {
      candidates.push_back(cfg_path);
    }
    if (const char *shared_path = std::getenv("SHARED_CONFIG_PATH"); shared_path && std::string(shared_path).size() > 0) {
      candidates.push_back(shared_path);
    }
    candidates.push_back(profile_ + ".yaml");
    candidates.push_back("config/" + profile_ + ".yaml");

    for (const auto &path : candidates) {
      std::ifstream infile(path);
      if (!infile.good()) continue;
      infile.close();

      std::string local_json = config_->ApplyFileOverride(path);
      if (!local_json.empty() && local_json != "{}") {
        try {
          auto parsed = nlohmann::json::parse(local_json);
          // Standard Deep Merge for local config parity
          for (auto it = parsed.begin(); it != parsed.end(); ++it) {
            local_data_[it.key()] = it.value();
          }
          logger_->Info("Standardized Local overrides merged from: " + path);
        } catch (...) {
          logger_->Warning("Failed to parse expanded local config from bridge");
        }
      }
      SyncFromBridge(); // Refresh mirror for common/capabilities
      return;
    }
  }

  void ApplyCLIOverrides() {
    std::string target = args_.name;
    {
      std::unique_lock<std::shared_mutex> lock(data_mutex_);
      if (!args_.name.empty()) {
        data_["common"]["name"] = args_.name;
      }
      if (target.empty() && data_.contains("common") &&
          data_["common"].contains("name") &&
          data_["common"]["name"].is_string()) {
        target = data_["common"]["name"].get<std::string>();
      }
    }

    const bool has_net_override =
        !args_.host.empty() || args_.port != 0 ||
        !args_.grpc_host.empty() || args_.grpc_port != 0;
    if (has_net_override && target.empty()) {
      throw std::invalid_argument(
          "CLI network overrides (--host/--port/--grpc_host/--grpc_port) require "
          "an explicit service name (--name or common.name)");
    }

    if (has_net_override) {
      std::map<std::string, std::string> updates;
      if (!args_.host.empty()) updates["ip"] = args_.host;
      if (args_.port != 0) updates["port"] = std::to_string(args_.port);
      if (!args_.grpc_host.empty()) updates["grpc_ip"] = args_.grpc_host;
      if (args_.grpc_port != 0) updates["grpc_port"] = std::to_string(args_.grpc_port);

      {
        std::unique_lock<std::shared_mutex> lock(data_mutex_);
        cli_override_target_ = target;
        cli_cap_overrides_ = updates;
        ReapplyCLIMirrorLocked();
      }

      for (const auto &kv : updates) {
        config_->Set("capabilities", target + "." + kv.first, kv.second);
        config_->Set(target, kv.first, kv.second);
      }
    }

    if (!args_.key.empty()) {
      // Set environment variable for decryption engine
#ifdef _WIN32
      _putenv_s("BASTIEN_PRIVATE_KEY_PATH", args_.key.c_str());
#else
      setenv("BASTIEN_PRIVATE_KEY_PATH", args_.key.c_str(), 1);
#endif
    }
  }
};

inline std::unique_ptr<AppConfig>
LoadConfigWithLogger(const std::string &profile,
                     std::shared_ptr<Logger> logger,
                     int argc = 0, char **argv = nullptr,
                     const std::vector<std::string> &specific_flags = {}) {
  CLIArgs args;
  if (argc > 0 && argv != nullptr) {
    args = CommandLine::Parse(argc, argv, specific_flags);
  }
  return std::make_unique<AppConfig>(profile, logger, args);
}

inline std::unique_ptr<AppConfig>
LoadConfig(const std::string &profile, int argc = 0, char **argv = nullptr,
           const std::vector<std::string> &specific_flags = {}) {
  return LoadConfigWithLogger(profile, nullptr, argc, argv, specific_flags);
}

} // namespace config
} // namespace microservice_toolbox

#endif // MICROSERVICE_TOOLBOX_APP_CONFIG_HPP
