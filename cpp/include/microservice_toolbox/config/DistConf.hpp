// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// C++17 RAII facade and header-only wrapper for the distributed-config library,
// dynamically loading the libdistconf CGO shared library (C ABI v1) at runtime
// via dlopen (POSIX) or LoadLibraryA (Windows) with zero link-time coupling.
// Failure Policy: Fail-fast std::runtime_error on missing library, initialization,
// ABI mismatch, decryption, or non-not-found Lookup errors; deterministic Close().
//
// DATA FLOW:
// 1. Input: Profile names, section/key parameters, override paths, and callbacks.
// 2. Logic: Dynamically resolves C ABI v1 symbols, invokes with deterministic
//    DistConf_FreeString RAII cleanup, registry eviction on Close(), and error propagation.
// 3. Output: Synchronized configuration strings, optional Lookup values, and safe callbacks.
//
// KEY PARAMETERS:
// - profile: Target configuration profile identifier.
// - handle_: Opaque uintptr_t session handle registered in libdistconf.
// -----------------------------------------------------------------------------

#ifndef DISTCONF_HPP
#define DISTCONF_HPP

#include <cstdint>
#include <cstdlib>
#include <functional>
#include <map>
#include <mutex>
#include <optional>
#include <stdexcept>
#include <string>
#include <vector>

#if defined(_WIN32)
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#else
#include <dlfcn.h>
#include <sys/stat.h>
#endif

// -----------------------------------------------------------------------------
// Canonical C ABI v1 Constants & Callback Type
// -----------------------------------------------------------------------------

#ifndef DISTCONF_ABI_VERSION
#define DISTCONF_ABI_VERSION 1
#endif

#ifndef DISTCONF_SUCCESS
#define DISTCONF_SUCCESS                0
#define DISTCONF_ERR_GENERIC            1
#define DISTCONF_ERR_INVALID_HANDLE     2
#define DISTCONF_ERR_KEY_NOT_FOUND      3
#define DISTCONF_ERR_VALIDATION_FAILED  4
#define DISTCONF_ERR_NETWORK_FAILURE    5
#define DISTCONF_ERR_DECRYPTION_FAILED  6
#define DISTCONF_ERR_INVALID_INPUT      7
#endif

typedef void (*config_update_cb)(uintptr_t handle, const char* json_data);

// -----------------------------------------------------------------------------

namespace distconf {

namespace detail {

class DynamicBridge {
public:
    using FnGetABIVersion = int (*)();
    using FnFreeString = void (*)(char*);
    using FnNew = uintptr_t (*)(char*);
    using FnClose = void (*)(uintptr_t);
    using FnIsValid = int64_t (*)(uintptr_t);
    using FnGet = char* (*)(uintptr_t, char*, char*);
    using FnSet = int64_t (*)(uintptr_t, char*, char*, char*);
    using FnSync = int64_t (*)(uintptr_t);
    using FnShareConfig = int64_t (*)(uintptr_t, char*);
    using FnValidateMandatoryServices = int64_t (*)(uintptr_t);
    using FnApplyFileOverride = char* (*)(uintptr_t, char*);
    using FnGetAddress = char* (*)(uintptr_t, char*);
    using FnGetGRPCAddress = char* (*)(uintptr_t, char*);
    using FnGetRESTAddress = char* (*)(uintptr_t, char*);
    using FnGetFullConfig = char* (*)(uintptr_t);
    using FnGetCapability = char* (*)(uintptr_t, char*);
    using FnDecrypt = char* (*)(uintptr_t, char*);
    using FnGetLastError = char* (*)();
    using FnGetLastErrorCode = int64_t (*)();
    using FnOnLiveConfUpdate = void (*)(uintptr_t, config_update_cb);
    using FnOnRegistryUpdate = void (*)(uintptr_t, config_update_cb);

    static DynamicBridge& Instance() {
        static DynamicBridge inst;
        return inst;
    }

    FnGetABIVersion fnGetABIVersion = nullptr;
    FnFreeString fnFreeString = nullptr;
    FnNew fnNew = nullptr;
    FnClose fnClose = nullptr;
    FnIsValid fnIsValid = nullptr;
    FnGet fnGet = nullptr;
    FnSet fnSet = nullptr;
    FnSync fnSync = nullptr;
    FnShareConfig fnShareConfig = nullptr;
    FnValidateMandatoryServices fnValidateMandatoryServices = nullptr;
    FnApplyFileOverride fnApplyFileOverride = nullptr;
    FnGetAddress fnGetAddress = nullptr;
    FnGetGRPCAddress fnGetGRPCAddress = nullptr;
    FnGetRESTAddress fnGetRESTAddress = nullptr;
    FnGetFullConfig fnGetFullConfig = nullptr;
    FnGetCapability fnGetCapability = nullptr;
    FnDecrypt fnDecrypt = nullptr;
    FnGetLastError fnGetLastError = nullptr;
    FnGetLastErrorCode fnGetLastErrorCode = nullptr;
    FnOnLiveConfUpdate fnOnLiveConfUpdate = nullptr;
    FnOnRegistryUpdate fnOnRegistryUpdate = nullptr;

private:
#if defined(_WIN32)
    static constexpr const char* kLibFilename = "libdistconf.dll";
    using LibHandle = HMODULE;

    static LibHandle OpenLibrary(const std::string& path) {
        return LoadLibraryA(path.c_str());
    }

    template <typename Fn>
    static Fn LoadSymbol(LibHandle mod, const char* name) {
        FARPROC sym = GetProcAddress(mod, name);
        if (!sym) {
            throw std::runtime_error(std::string("libdistconf missing required symbol: ") + name);
        }
        return reinterpret_cast<Fn>(reinterpret_cast<void*>(sym));
    }

    static bool IsDirectoryPath(const std::string& path) {
        DWORD attrs = GetFileAttributesA(path.c_str());
        return attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
    }
#else
#if defined(__APPLE__)
    static constexpr const char* kLibFilename = "libdistconf.dylib";
#else
    static constexpr const char* kLibFilename = "libdistconf.so";
#endif
    using LibHandle = void*;

    static LibHandle OpenLibrary(const std::string& path) {
        return dlopen(path.c_str(), RTLD_NOW | RTLD_LOCAL);
    }

    template <typename Fn>
    static Fn LoadSymbol(LibHandle mod, const char* name) {
        void* sym = dlsym(mod, name);
        if (!sym) {
            throw std::runtime_error(std::string("libdistconf missing required symbol: ") + name);
        }
        return reinterpret_cast<Fn>(sym);
    }

    static bool IsDirectoryPath(const std::string& path) {
        struct stat st {};
        return stat(path.c_str(), &st) == 0 && S_ISDIR(st.st_mode);
    }
#endif

    DynamicBridge() {
        std::vector<std::string> candidates;
        if (const char* envPath = std::getenv("LIBDISTCONF_PATH"); envPath && *envPath) {
            std::string ep(envPath);
            if (IsDirectoryPath(ep)) {
                candidates.push_back(ep + "/" + kLibFilename);
            } else {
                candidates.push_back(ep);
            }
        }
        if (const char* home = std::getenv("HOME"); home && *home) {
            candidates.push_back(std::string(home) + "/.bastien/lib/" + kLibFilename);
        }
        if (const char* userProfile = std::getenv("USERPROFILE"); userProfile && *userProfile) {
            candidates.push_back(std::string(userProfile) + "/.bastien/lib/" + kLibFilename);
        }
#if !defined(_WIN32)
        candidates.push_back(std::string("/usr/local/lib/") + kLibFilename);
#endif
        candidates.push_back(std::string("../../distributed-config/distconf/libdistconf/") + kLibFilename);
        candidates.push_back(std::string("../distributed-config/distconf/libdistconf/") + kLibFilename);
        candidates.emplace_back(kLibFilename);

        LibHandle mod = nullptr;
        for (const auto& path : candidates) {
            mod = OpenLibrary(path);
            if (mod) {
                break;
            }
        }
        if (!mod) {
            throw std::runtime_error(
                std::string(kLibFilename) +
                " not found (set LIBDISTCONF_PATH or run 'make build-lib' to stage in ~/.bastien/lib)");
        }
        handle_ = mod;
        fnGetABIVersion = LoadSymbol<FnGetABIVersion>(mod, "DistConf_GetABIVersion");
        fnFreeString = LoadSymbol<FnFreeString>(mod, "DistConf_FreeString");
        fnNew = LoadSymbol<FnNew>(mod, "DistConf_New");
        fnClose = LoadSymbol<FnClose>(mod, "DistConf_Close");
        fnIsValid = LoadSymbol<FnIsValid>(mod, "DistConf_IsValid");
        fnGet = LoadSymbol<FnGet>(mod, "DistConf_Get");
        fnSet = LoadSymbol<FnSet>(mod, "DistConf_Set");
        fnSync = LoadSymbol<FnSync>(mod, "DistConf_Sync");
        fnShareConfig = LoadSymbol<FnShareConfig>(mod, "DistConf_ShareConfig");
        fnValidateMandatoryServices = LoadSymbol<FnValidateMandatoryServices>(mod, "DistConf_ValidateMandatoryServices");
        fnApplyFileOverride = LoadSymbol<FnApplyFileOverride>(mod, "DistConf_ApplyFileOverride");
        fnGetAddress = LoadSymbol<FnGetAddress>(mod, "DistConf_GetAddress");
        fnGetGRPCAddress = LoadSymbol<FnGetGRPCAddress>(mod, "DistConf_GetGRPCAddress");
        fnGetRESTAddress = LoadSymbol<FnGetRESTAddress>(mod, "DistConf_GetRESTAddress");
        fnGetFullConfig = LoadSymbol<FnGetFullConfig>(mod, "DistConf_GetFullConfig");
        fnGetCapability = LoadSymbol<FnGetCapability>(mod, "DistConf_GetCapability");
        fnDecrypt = LoadSymbol<FnDecrypt>(mod, "DistConf_Decrypt");
        fnGetLastError = LoadSymbol<FnGetLastError>(mod, "DistConf_GetLastError");
        fnGetLastErrorCode = LoadSymbol<FnGetLastErrorCode>(mod, "DistConf_GetLastErrorCode");
        fnOnLiveConfUpdate = LoadSymbol<FnOnLiveConfUpdate>(mod, "DistConf_OnLiveConfUpdate");
        fnOnRegistryUpdate = LoadSymbol<FnOnRegistryUpdate>(mod, "DistConf_OnRegistryUpdate");
    }

    LibHandle handle_ = nullptr;
};

struct Api {
    static auto GetABIVersion() { return DynamicBridge::Instance().fnGetABIVersion(); }
    static void FreeString(char* ptr) { DynamicBridge::Instance().fnFreeString(ptr); }
    static auto New(char* profile) { return DynamicBridge::Instance().fnNew(profile); }
    static void Close(uintptr_t handle) { DynamicBridge::Instance().fnClose(handle); }
    static auto IsValid(uintptr_t handle) { return DynamicBridge::Instance().fnIsValid(handle); }
    static char* Get(uintptr_t handle, char* section, char* key) { return DynamicBridge::Instance().fnGet(handle, section, key); }
    static auto Set(uintptr_t handle, char* section, char* key, char* value) { return DynamicBridge::Instance().fnSet(handle, section, key, value); }
    static auto Sync(uintptr_t handle) { return DynamicBridge::Instance().fnSync(handle); }
    static auto ShareConfig(uintptr_t handle, char* json_data) { return DynamicBridge::Instance().fnShareConfig(handle, json_data); }
    static auto ValidateMandatoryServices(uintptr_t handle) { return DynamicBridge::Instance().fnValidateMandatoryServices(handle); }
    static char* ApplyFileOverride(uintptr_t handle, char* filename) { return DynamicBridge::Instance().fnApplyFileOverride(handle, filename); }
    static char* GetAddress(uintptr_t handle, char* capability) { return DynamicBridge::Instance().fnGetAddress(handle, capability); }
    static char* GetGRPCAddress(uintptr_t handle, char* capability) { return DynamicBridge::Instance().fnGetGRPCAddress(handle, capability); }
    static char* GetRESTAddress(uintptr_t handle, char* capability) { return DynamicBridge::Instance().fnGetRESTAddress(handle, capability); }
    static char* GetFullConfig(uintptr_t handle) { return DynamicBridge::Instance().fnGetFullConfig(handle); }
    static char* GetCapability(uintptr_t handle, char* capability) { return DynamicBridge::Instance().fnGetCapability(handle, capability); }
    static char* Decrypt(uintptr_t handle, char* ciphertext) { return DynamicBridge::Instance().fnDecrypt(handle, ciphertext); }
    static char* GetLastError() { return DynamicBridge::Instance().fnGetLastError(); }
    static auto GetLastErrorCode() { return DynamicBridge::Instance().fnGetLastErrorCode(); }
    static void OnLiveConfUpdate(uintptr_t handle, config_update_cb cb) { DynamicBridge::Instance().fnOnLiveConfUpdate(handle, cb); }
    static void OnRegistryUpdate(uintptr_t handle, config_update_cb cb) { DynamicBridge::Instance().fnOnRegistryUpdate(handle, cb); }
};

inline std::string TakeCString(char* ptr, const char* fallback = "") {
    if (!ptr) {
        return std::string(fallback);
    }
    std::string result(ptr);
    Api::FreeString(ptr);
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
        int abi = detail::Api::GetABIVersion();
        if (abi != DISTCONF_ABI_VERSION) {
            throw std::runtime_error(
                "DistConf ABI mismatch: expected v" +
                std::to_string(DISTCONF_ABI_VERSION) + ", loaded v" + std::to_string(abi));
        }
        handle_ = detail::Api::New(const_cast<char*>(profile.c_str()));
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
        return detail::Api::GetABIVersion();
    }

    bool IsValid() const {
        return handle_ != 0 && detail::Api::IsValid(handle_) != 0;
    }

    void Close() {
        if (handle_ != 0) {
            {
                std::lock_guard<std::mutex> lock(GetRegistryMutex());
                GetRegistry().erase(handle_);
            }
            detail::Api::Close(handle_);
            handle_ = 0;
        }
    }

    // -----------------------------------------------------------------------------

    std::string Get(const std::string& section, const std::string& key) const {
        return detail::TakeCString(
            detail::Api::Get(handle_, const_cast<char*>(section.c_str()), const_cast<char*>(key.c_str())),
            "");
    }

    std::optional<std::string> Lookup(const std::string& section, const std::string& key) const {
        char* ptr = detail::Api::Get(handle_, const_cast<char*>(section.c_str()), const_cast<char*>(key.c_str()));
        if (!ptr) {
            int code = static_cast<int>(detail::Api::GetLastErrorCode());
            if (code == DISTCONF_ERR_KEY_NOT_FOUND) {
                return std::nullopt;
            }
            throw std::runtime_error("DistConf Lookup failed (" + std::to_string(code) + "): " + GetLastError());
        }
        return detail::TakeCString(ptr, "");
    }

    bool Set(const std::string& section, const std::string& key, const std::string& value) {
        return detail::Api::Set(
                   handle_,
                   const_cast<char*>(section.c_str()),
                   const_cast<char*>(key.c_str()),
                   const_cast<char*>(value.c_str())) != 0;
    }

    bool Sync() {
        return detail::Api::Sync(handle_) != 0;
    }

    bool ShareConfig(const std::string& json_data) {
        return detail::Api::ShareConfig(handle_, const_cast<char*>(json_data.c_str())) != 0;
    }

    bool ValidateMandatoryServices() {
        return detail::Api::ValidateMandatoryServices(handle_) != 0;
    }

    std::string ApplyFileOverride(const std::string& filename) {
        char* val = detail::Api::ApplyFileOverride(handle_, const_cast<char*>(filename.c_str()));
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
        return detail::TakeCString(detail::Api::GetAddress(handle_, const_cast<char*>(capability.c_str())), "");
    }

    std::string GetGRPCAddress(const std::string& capability) const {
        return detail::TakeCString(detail::Api::GetGRPCAddress(handle_, const_cast<char*>(capability.c_str())), "");
    }

    std::string GetRESTAddress(const std::string& capability) const {
        return detail::TakeCString(detail::Api::GetRESTAddress(handle_, const_cast<char*>(capability.c_str())), "");
    }

    std::string GetFullConfig() const {
        return detail::TakeCString(detail::Api::GetFullConfig(handle_), "{}");
    }

    std::string GetCapability(const std::string& capability) const {
        return detail::TakeCString(detail::Api::GetCapability(handle_, const_cast<char*>(capability.c_str())), "{}");
    }

    std::string Decrypt(const std::string& ciphertext) const {
        char* val = detail::Api::Decrypt(handle_, const_cast<char*>(ciphertext.c_str()));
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
        char* err = detail::Api::GetLastError();
        if (!err) {
            return "";
        }
        return std::string(err);
    }

    int GetLastErrorCode() const {
        return static_cast<int>(detail::Api::GetLastErrorCode());
    }

    // -----------------------------------------------------------------------------

    void OnLiveConfUpdate(std::function<void(const std::string&)> callback) {
        {
            std::lock_guard<std::mutex> lock(GetRegistryMutex());
            callback_ = std::move(callback);
            GetRegistry()[handle_] = this;
        }
        detail::Api::OnLiveConfUpdate(handle_, StaticCallbackBridge);
    }

    void OnRegistryUpdate(std::function<void(const std::string&)> callback) {
        {
            std::lock_guard<std::mutex> lock(GetRegistryMutex());
            registry_callback_ = std::move(callback);
            GetRegistry()[handle_] = this;
        }
        detail::Api::OnRegistryUpdate(handle_, StaticRegistryBridge);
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
