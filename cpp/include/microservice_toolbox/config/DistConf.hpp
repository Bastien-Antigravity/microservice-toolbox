// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// C++17 RAII facade and header-only wrapper for the distributed-config library,
// binding the libdistconf CGO shared library (C ABI v1).
// Failure Policy: Fail-fast std::runtime_error on initialization, ABI mismatch,
// decryption, or non-not-found Lookup errors; deterministic Close() cleanup.
//
// DATA FLOW:
// 1. Input: Profile names, section/key parameters, override paths, and callbacks.
// 2. Logic: Invokes C ABI v1 functions with deterministic DistConf_FreeString RAII
//    cleanup, registry eviction on Close(), and transparent engine error propagation.
// 3. Output: Synchronized configuration strings, optional Lookup values, and safe callbacks.
//
// KEY PARAMETERS:
// - profile: Target configuration profile identifier.
// - handle_: Opaque uintptr_t session handle registered in libdistconf.
// -----------------------------------------------------------------------------

#ifndef DISTCONF_HPP
#define DISTCONF_HPP

#include <functional>
#include <map>
#include <mutex>
#include <optional>
#include <stdexcept>
#include <string>

#include "libdistconf.h"

// -----------------------------------------------------------------------------

namespace distconf {

namespace detail {

inline std::string TakeCString(char* ptr, const char* fallback = "") {
    if (!ptr) {
        return std::string(fallback);
    }
    std::string result(ptr);
    DistConf_FreeString(ptr);
    return result;
}

} // namespace detail

// -----------------------------------------------------------------------------

/**
 * DistConfig is a C++17 RAII wrapper around the libdistconf C ABI v1 bridge.
 */
class DistConfig {
public:
    explicit DistConfig(const std::string& profile) {
        int abi = DistConf_GetABIVersion();
        if (abi != DISTCONF_ABI_VERSION) {
            throw std::runtime_error(
                "DistConf ABI mismatch: expected v" +
                std::to_string(DISTCONF_ABI_VERSION) + ", loaded v" + std::to_string(abi));
        }
        handle_ = DistConf_New(const_cast<char*>(profile.c_str()));
        if (handle_ == 0) {
            std::string err = GetLastError();
            std::string msg = "Failed to initialize DistConf with profile: " + profile;
            if (!err.empty()) {
                msg += " (" + err + ")";
            }
            throw std::runtime_error(msg);
        }
    }

    ~DistConfig() {
        Close();
    }

    DistConfig(const DistConfig&) = delete;
    DistConfig& operator=(const DistConfig&) = delete;

    DistConfig(DistConfig&& other) noexcept
        : handle_(other.handle_),
          callback_(std::move(other.callback_)),
          registry_callback_(std::move(other.registry_callback_)) {
        other.handle_ = 0;
        if (handle_ != 0) {
            std::lock_guard<std::mutex> lock(GetRegistryMutex());
            auto it = GetRegistry().find(handle_);
            if (it != GetRegistry().end()) {
                it->second = this;
            }
        }
    }

    DistConfig& operator=(DistConfig&& other) noexcept {
        if (this != &other) {
            Close();
            handle_ = other.handle_;
            callback_ = std::move(other.callback_);
            registry_callback_ = std::move(other.registry_callback_);
            other.handle_ = 0;
            if (handle_ != 0) {
                std::lock_guard<std::mutex> lock(GetRegistryMutex());
                auto it = GetRegistry().find(handle_);
                if (it != GetRegistry().end()) {
                    it->second = this;
                }
            }
        }
        return *this;
    }

    // -----------------------------------------------------------------------------

    int GetABIVersion() const {
        return DistConf_GetABIVersion();
    }

    bool IsValid() const {
        return handle_ != 0 && DistConf_IsValid(handle_) != 0;
    }

    void Close() {
        if (handle_ != 0) {
            {
                std::lock_guard<std::mutex> lock(GetRegistryMutex());
                GetRegistry().erase(handle_);
            }
            DistConf_Close(handle_);
            handle_ = 0;
        }
    }

    // -----------------------------------------------------------------------------

    std::string Get(const std::string& section, const std::string& key) const {
        return detail::TakeCString(
            DistConf_Get(handle_, const_cast<char*>(section.c_str()), const_cast<char*>(key.c_str())),
            "");
    }

    std::optional<std::string> Lookup(const std::string& section, const std::string& key) const {
        char* ptr = DistConf_Get(handle_, const_cast<char*>(section.c_str()), const_cast<char*>(key.c_str()));
        if (!ptr) {
            int code = static_cast<int>(DistConf_GetLastErrorCode());
            if (code == DISTCONF_ERR_KEY_NOT_FOUND) {
                return std::nullopt;
            }
            throw std::runtime_error("DistConf Lookup failed (" + std::to_string(code) + "): " + GetLastError());
        }
        return detail::TakeCString(ptr, "");
    }

    bool Set(const std::string& section, const std::string& key, const std::string& value) {
        return DistConf_Set(
                   handle_,
                   const_cast<char*>(section.c_str()),
                   const_cast<char*>(key.c_str()),
                   const_cast<char*>(value.c_str())) != 0;
    }

    bool Sync() {
        return DistConf_Sync(handle_) != 0;
    }

    bool ShareConfig(const std::string& json_data) {
        return DistConf_ShareConfig(handle_, const_cast<char*>(json_data.c_str())) != 0;
    }

    bool ValidateMandatoryServices() {
        return DistConf_ValidateMandatoryServices(handle_) != 0;
    }

    std::string ApplyFileOverride(const std::string& filename) {
        char* val = DistConf_ApplyFileOverride(handle_, const_cast<char*>(filename.c_str()));
        if (!val) {
            std::string err = GetLastError();
            if (err.empty()) {
                err = "ApplyFileOverride failed";
            }
            throw std::runtime_error(err);
        }
        return detail::TakeCString(val, "{}");
    }

    // -----------------------------------------------------------------------------

    std::string GetAddress(const std::string& capability) const {
        return detail::TakeCString(DistConf_GetAddress(handle_, const_cast<char*>(capability.c_str())), "");
    }

    std::string GetGRPCAddress(const std::string& capability) const {
        return detail::TakeCString(DistConf_GetGRPCAddress(handle_, const_cast<char*>(capability.c_str())), "");
    }

    std::string GetRESTAddress(const std::string& capability) const {
        return detail::TakeCString(DistConf_GetRESTAddress(handle_, const_cast<char*>(capability.c_str())), "");
    }

    std::string GetFullConfig() const {
        return detail::TakeCString(DistConf_GetFullConfig(handle_), "{}");
    }

    std::string GetCapability(const std::string& capability) const {
        return detail::TakeCString(DistConf_GetCapability(handle_, const_cast<char*>(capability.c_str())), "{}");
    }

    std::string Decrypt(const std::string& ciphertext) const {
        char* val = DistConf_Decrypt(handle_, const_cast<char*>(ciphertext.c_str()));
        if (!val) {
            std::string err = GetLastError();
            if (err.empty()) {
                err = "Decryption failed (bridge error)";
            }
            throw std::runtime_error(err);
        }
        return detail::TakeCString(val, "");
    }

    std::string GetLastError() const {
        char* err = DistConf_GetLastError();
        if (!err) {
            return "";
        }
        return std::string(err);
    }

    int GetLastErrorCode() const {
        return static_cast<int>(DistConf_GetLastErrorCode());
    }

    // -----------------------------------------------------------------------------

    void OnLiveConfUpdate(std::function<void(const std::string&)> callback) {
        {
            std::lock_guard<std::mutex> lock(GetRegistryMutex());
            callback_ = std::move(callback);
            GetRegistry()[handle_] = this;
        }
        DistConf_OnLiveConfUpdate(handle_, StaticCallbackBridge);
    }

    void OnRegistryUpdate(std::function<void(const std::string&)> callback) {
        {
            std::lock_guard<std::mutex> lock(GetRegistryMutex());
            registry_callback_ = std::move(callback);
            GetRegistry()[handle_] = this;
        }
        DistConf_OnRegistryUpdate(handle_, StaticRegistryBridge);
    }

private:
    static void StaticCallbackBridge(uintptr_t handle, const char* json_data) {
        std::function<void(const std::string&)> cb;
        {
            std::lock_guard<std::mutex> lock(GetRegistryMutex());
            auto it = GetRegistry().find(handle);
            if (it != GetRegistry().end() && it->second->callback_) {
                cb = it->second->callback_;
            }
        }
        if (cb && json_data) {
            cb(std::string(json_data));
        }
    }

    static void StaticRegistryBridge(uintptr_t handle, const char* json_data) {
        std::function<void(const std::string&)> cb;
        {
            std::lock_guard<std::mutex> lock(GetRegistryMutex());
            auto it = GetRegistry().find(handle);
            if (it != GetRegistry().end() && it->second->registry_callback_) {
                cb = it->second->registry_callback_;
            }
        }
        if (cb && json_data) {
            cb(std::string(json_data));
        }
    }

    uintptr_t handle_ = 0;
    std::function<void(const std::string&)> callback_;
    std::function<void(const std::string&)> registry_callback_;

    static std::map<uintptr_t, DistConfig*>& GetRegistry() {
        static std::map<uintptr_t, DistConfig*> registry;
        return registry;
    }

    static std::mutex& GetRegistryMutex() {
        static std::mutex registry_mutex;
        return registry_mutex;
    }
};

} // namespace distconf

#endif // DISTCONF_HPP
