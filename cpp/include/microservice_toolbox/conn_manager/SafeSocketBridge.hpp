// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Dynamic dlopen/dlsym FFI bridge to libsafesocket for C++17 conn_manager.
// Eliminates cross-repo relative header coupling and supports SafeSocket_CreateWithTLS.
//
// DATA FLOW:
// 1. Input: SafeSocket dial config (profile, address, public_ip, LocalTLSConfig, timeout).
// 2. Logic: Dynamically loads libsafesocket once, wraps handles in thread-safe atomic
//    SafeSocketHandle enabling non-blocking Close() to interrupt blocked Receive().
// 3. Output: Framed SafeSocketHandle supporting concurrent send/receive/close.
//
// KEY PARAMETERS:
// - LIBSAFESOCKET_PATH: Optional explicit path override for libsafesocket shared library.
// - handle_: Atomic int32_t handle swapped to -1 on Close().
// -----------------------------------------------------------------------------

#ifndef MICROSERVICE_TOOLBOX_CONN_MANAGER_SAFESOCKET_BRIDGE_HPP
#define MICROSERVICE_TOOLBOX_CONN_MANAGER_SAFESOCKET_BRIDGE_HPP

#include <atomic>
#include <cstdint>
#include <cstdlib>
#include <memory>
#include <mutex>
#include <optional>
#include <stdexcept>
#include <string>
#include <vector>

#if defined(_WIN32)
#include <windows.h>
#else
#include <dlfcn.h>
#endif

namespace microservice_toolbox {
namespace conn_manager {

// -----------------------------------------------------------------------------

enum class WriteStatus : int {
    Ok = 0,
    NotSent = 1,
    DeliveryUnknown = 2,
};

struct WriteOutcome {
    WriteStatus status = WriteStatus::NotSent;
    int bytes_written = 0;
    std::string error;
};

class DeliveryUnknownError : public std::runtime_error {
public:
    DeliveryUnknownError(const std::string &message, int bytes_written)
        : std::runtime_error(message), bytes_written_(bytes_written) {}

    int bytes_written() const noexcept { return bytes_written_; }

private:
    int bytes_written_;
};

// -----------------------------------------------------------------------------

struct SafeSocketDialConfig {
    std::string public_ip;
    int deadline_ms = 0;
    int heartbeat_interval_ms = 0;
    int handshake_timeout_ms = 0;
    std::string cert_file;
    std::string key_file;
    std::string ca_file;
    std::string tls_mode;
    std::optional<bool> verify_client;
};

// -----------------------------------------------------------------------------

class SafeSocketBridgeLoader {
public:
    using FnGetABIVersion = int32_t (*)(void);
    using FnCreateExtended = int32_t (*)(char *, char *, char *, char *, int, int, int, int);
    using FnCreateWithTLS = int32_t (*)(char *, char *, char *, char *, char *, char *, char *,
                                        int, int, int, int, char *, int);
    using FnClose = int32_t (*)(int32_t);
    using FnSend = int32_t (*)(int32_t, unsigned char *, int);
    using FnSendEx = int32_t (*)(int32_t, unsigned char *, int, int *, int *);
    using FnReceive = int32_t (*)(int32_t, unsigned char *, int);
    using FnReceiveAlloc = int32_t (*)(int32_t, unsigned char **);
    using FnFreeBuffer = void (*)(unsigned char *);
    using FnGetError = char *(*)(void);
    using FnSetTelemetry = void (*)(int);

    static SafeSocketBridgeLoader &Instance() {
        static SafeSocketBridgeLoader inst;
        return inst;
    }

    bool EnsureLoaded(std::string &errorOut) {
        std::lock_guard<std::mutex> lock(mu_);
        if (loaded_) {
            return true;
        }

        std::vector<std::string> candidates;
        if (const char *envPath = std::getenv("LIBSAFESOCKET_PATH"); envPath && *envPath) {
            candidates.emplace_back(envPath);
        }

        const char *home = std::getenv("HOME");
        if (!home || !*home) {
            home = std::getenv("USERPROFILE");
        }
#if defined(__APPLE__)
        const std::string libName = "libsafesocket.dylib";
#elif defined(_WIN32)
        const std::string libName = "libsafesocket.dll";
#else
        const std::string libName = "libsafesocket.so";
#endif
        if (home && *home) {
            candidates.push_back(std::string(home) + "/.bastien/lib/" + libName);
        }
        candidates.push_back("/usr/local/lib/" + libName);
        candidates.push_back("../../safe-socket/safesock/libsafesocket/" + libName);
        candidates.push_back("../safe-socket/safesock/libsafesocket/" + libName);
        candidates.push_back("../../../safe-socket/safesock/libsafesocket/" + libName);
        candidates.push_back("./" + libName);

        for (const auto &path : candidates) {
#if defined(_WIN32)
            HMODULE handle = LoadLibraryA(path.c_str());
            if (handle) {
                fnGetABIVersion_ = reinterpret_cast<FnGetABIVersion>(GetProcAddress(handle, "SafeSocket_GetABIVersion"));
                fnCreateExtended_ = reinterpret_cast<FnCreateExtended>(GetProcAddress(handle, "SafeSocket_CreateExtended"));
                fnCreateWithTLS_ = reinterpret_cast<FnCreateWithTLS>(GetProcAddress(handle, "SafeSocket_CreateWithTLS"));
                fnClose_ = reinterpret_cast<FnClose>(GetProcAddress(handle, "SafeSocket_Close"));
                fnSend_ = reinterpret_cast<FnSend>(GetProcAddress(handle, "SafeSocket_Send"));
                fnSendEx_ = reinterpret_cast<FnSendEx>(GetProcAddress(handle, "SafeSocket_SendEx"));
                fnReceive_ = reinterpret_cast<FnReceive>(GetProcAddress(handle, "SafeSocket_Receive"));
                fnReceiveAlloc_ = reinterpret_cast<FnReceiveAlloc>(GetProcAddress(handle, "SafeSocket_ReceiveAlloc"));
                fnFreeBuffer_ = reinterpret_cast<FnFreeBuffer>(GetProcAddress(handle, "SafeSocket_FreeBuffer"));
                fnGetError_ = reinterpret_cast<FnGetError>(GetProcAddress(handle, "SafeSocket_GetSocketError"));
                fnSetTelemetry_ = reinterpret_cast<FnSetTelemetry>(GetProcAddress(handle, "SafeSocket_SetTelemetryEnabled"));
                if (fnGetABIVersion_ && fnGetABIVersion_() != 1) {
                    errorOut = "libsafesocket ABI mismatch: expected v1";
                    return false;
                }
                if (fnCreateExtended_ && fnClose_ && fnSend_ && (fnReceiveAlloc_ || fnReceive_) && fnGetError_) {
                    libHandle_ = handle;
                    loaded_ = true;
                    return true;
                }
            }
#else
            void *handle = dlopen(path.c_str(), RTLD_NOW | RTLD_LOCAL);
            if (handle) {
                fnGetABIVersion_ = reinterpret_cast<FnGetABIVersion>(dlsym(handle, "SafeSocket_GetABIVersion"));
                fnCreateExtended_ = reinterpret_cast<FnCreateExtended>(dlsym(handle, "SafeSocket_CreateExtended"));
                fnCreateWithTLS_ = reinterpret_cast<FnCreateWithTLS>(dlsym(handle, "SafeSocket_CreateWithTLS"));
                fnClose_ = reinterpret_cast<FnClose>(dlsym(handle, "SafeSocket_Close"));
                fnSend_ = reinterpret_cast<FnSend>(dlsym(handle, "SafeSocket_Send"));
                fnSendEx_ = reinterpret_cast<FnSendEx>(dlsym(handle, "SafeSocket_SendEx"));
                fnReceive_ = reinterpret_cast<FnReceive>(dlsym(handle, "SafeSocket_Receive"));
                fnReceiveAlloc_ = reinterpret_cast<FnReceiveAlloc>(dlsym(handle, "SafeSocket_ReceiveAlloc"));
                fnFreeBuffer_ = reinterpret_cast<FnFreeBuffer>(dlsym(handle, "SafeSocket_FreeBuffer"));
                fnGetError_ = reinterpret_cast<FnGetError>(dlsym(handle, "SafeSocket_GetSocketError"));
                fnSetTelemetry_ = reinterpret_cast<FnSetTelemetry>(dlsym(handle, "SafeSocket_SetTelemetryEnabled"));
                if (fnGetABIVersion_ && fnGetABIVersion_() != 1) {
                    errorOut = "libsafesocket ABI mismatch: expected v1";
                    return false;
                }
                if (fnCreateExtended_ && fnClose_ && fnSend_ && (fnReceiveAlloc_ || fnReceive_) && fnGetError_) {
                    libHandle_ = handle;
                    loaded_ = true;
                    return true;
                }
                // ADR-002: Never dlclose Go c-shared libraries (Go runtime threads stay resident).
            }
#endif
        }

        errorOut = "libsafesocket shared library not found (set LIBSAFESOCKET_PATH or stage in ~/.bastien/lib)";
        return false;
    }

    int32_t CreateClient(const std::string &profile, const std::string &address,
                         const SafeSocketDialConfig &cfg) {
        std::string loadErr;
        if (!EnsureLoaded(loadErr)) {
            throw std::runtime_error(loadErr);
        }

        std::string normProfile = NormalizeTransportProfile(profile);
        int32_t h = -1;
        if (fnCreateWithTLS_) {
            int verifyInt = -1;
            if (cfg.verify_client.has_value()) {
                verifyInt = cfg.verify_client.value() ? 1 : 0;
            }
            h = fnCreateWithTLS_(
                const_cast<char *>(normProfile.c_str()),
                const_cast<char *>(address.c_str()),
                const_cast<char *>(cfg.public_ip.c_str()),
                const_cast<char *>(cfg.cert_file.c_str()),
                const_cast<char *>(cfg.key_file.c_str()),
                const_cast<char *>(cfg.ca_file.c_str()),
                const_cast<char *>(cfg.tls_mode.c_str()),
                verifyInt,
                cfg.handshake_timeout_ms,
                cfg.deadline_ms,
                cfg.heartbeat_interval_ms,
                const_cast<char *>("client"),
                1
            );
        } else {
            if (!cfg.cert_file.empty() || !cfg.key_file.empty() || !cfg.ca_file.empty() || !cfg.tls_mode.empty()) {
                throw std::runtime_error("loaded libsafesocket lacks SafeSocket_CreateWithTLS required for explicit TLS");
            }
            h = fnCreateExtended_(
                const_cast<char *>(normProfile.c_str()),
                const_cast<char *>(address.c_str()),
                const_cast<char *>(cfg.public_ip.c_str()),
                const_cast<char *>("client"),
                cfg.handshake_timeout_ms,
                cfg.deadline_ms,
                cfg.heartbeat_interval_ms,
                1
            );
        }

        if (h == -1) {
            throw std::runtime_error(GetLastError());
        }
        return h;
    }

    WriteOutcome SendWithOutcome(int32_t handle, const std::vector<uint8_t> &data) {
        unsigned char *ptr = data.empty() ? nullptr : const_cast<unsigned char *>(data.data());
        if (fnSendEx_) {
            int out_written = 0;
            int out_status = static_cast<int>(WriteStatus::NotSent);
            int32_t rc = fnSendEx_(handle, ptr, static_cast<int>(data.size()), &out_written, &out_status);
            if (rc == 0) {
                return WriteOutcome{WriteStatus::Ok, out_written, ""};
            }
            WriteStatus st = (out_status == static_cast<int>(WriteStatus::DeliveryUnknown))
                                 ? WriteStatus::DeliveryUnknown
                                 : WriteStatus::NotSent;
            return WriteOutcome{st, out_written, GetLastError()};
        }
        int32_t n = fnSend_(handle, ptr, static_cast<int>(data.size()));
        if (n == -1) {
            std::string err = GetLastError();
            WriteStatus st = (err.find("DELIVERY_UNKNOWN") != std::string::npos)
                                 ? WriteStatus::DeliveryUnknown
                                 : WriteStatus::NotSent;
            return WriteOutcome{st, 0, std::move(err)};
        }
        return WriteOutcome{WriteStatus::Ok, static_cast<int>(n), ""};
    }

    int32_t Send(int32_t handle, const std::vector<uint8_t> &data) {
        WriteOutcome outcome = SendWithOutcome(handle, data);
        if (outcome.status == WriteStatus::Ok) {
            return outcome.bytes_written;
        }
        if (outcome.status == WriteStatus::DeliveryUnknown) {
            throw DeliveryUnknownError(outcome.error, outcome.bytes_written);
        }
        throw std::runtime_error(outcome.error);
    }

    std::vector<uint8_t> Receive(int32_t handle, int max_length) {
        if (max_length < 0) {
            throw std::runtime_error("invalid negative max_length");
        }
        if (fnReceiveAlloc_ && fnFreeBuffer_) {
            unsigned char *rawBuf = nullptr;
            int32_t n = fnReceiveAlloc_(handle, &rawBuf);
            if (n < 0) {
                if (rawBuf) {
                    fnFreeBuffer_(rawBuf);
                }
                throw std::runtime_error(GetLastError());
            }
            struct BufferGuard {
                FnFreeBuffer freeFn;
                unsigned char *ptr;
                ~BufferGuard() {
                    if (ptr && freeFn) {
                        freeFn(ptr);
                    }
                }
            } guard{fnFreeBuffer_, rawBuf};
            if (n == 0 || !rawBuf) {
                return {};
            }
            return std::vector<uint8_t>(rawBuf, rawBuf + static_cast<size_t>(n));
        }
        std::vector<uint8_t> buf(static_cast<size_t>(max_length));
        unsigned char *ptr = buf.empty() ? nullptr : buf.data();
        int32_t n = fnReceive_(handle, ptr, max_length);
        if (n == -1) {
            throw std::runtime_error(GetLastError());
        }
        buf.resize(static_cast<size_t>(n));
        return buf;
    }

    void Close(int32_t handle) {
        if (loaded_ && fnClose_ && handle != -1) {
            (void)fnClose_(handle);
        }
    }

    void SetTelemetryEnabled(bool enabled) {
        std::string ignored;
        if (EnsureLoaded(ignored) && fnSetTelemetry_) {
            fnSetTelemetry_(enabled ? 1 : 0);
        }
    }

    static std::string NormalizeTransportProfile(const std::string &profile) {
        if (profile.empty() || profile == "standalone" || profile == "test" ||
            profile == "staging" || profile == "production" || profile == "default") {
            return "auto";
        }
        return profile;
    }

private:
    SafeSocketBridgeLoader() = default;

    std::string GetLastError() const {
        if (!fnGetError_) {
            return "Unknown SafeSocket error";
        }
        char *err = fnGetError_();
        return err ? std::string(err) : "Unknown SafeSocket error";
    }

    std::mutex mu_;
    bool loaded_ = false;
#if defined(_WIN32)
    HMODULE libHandle_ = nullptr;
#else
    void *libHandle_ = nullptr;
#endif
    FnGetABIVersion fnGetABIVersion_ = nullptr;
    FnCreateExtended fnCreateExtended_ = nullptr;
    FnCreateWithTLS fnCreateWithTLS_ = nullptr;
    FnClose fnClose_ = nullptr;
    FnSend fnSend_ = nullptr;
    FnSendEx fnSendEx_ = nullptr;
    FnReceive fnReceive_ = nullptr;
    FnReceiveAlloc fnReceiveAlloc_ = nullptr;
    FnFreeBuffer fnFreeBuffer_ = nullptr;
    FnGetError fnGetError_ = nullptr;
    FnSetTelemetry fnSetTelemetry_ = nullptr;
};

// -----------------------------------------------------------------------------

class ITransportSocket {
public:
    virtual ~ITransportSocket() = default;
    virtual void send(const std::vector<uint8_t> &data) = 0;
    virtual std::vector<uint8_t> receive(int max_length = 65535) = 0;
    virtual void close() = 0;
};

// -----------------------------------------------------------------------------

class SafeSocketHandle : public ITransportSocket {
public:
    explicit SafeSocketHandle(int32_t handle) : handle_(handle) {}

    ~SafeSocketHandle() override {
        close();
    }

    SafeSocketHandle(const SafeSocketHandle &) = delete;
    SafeSocketHandle &operator=(const SafeSocketHandle &) = delete;

    WriteOutcome send_with_outcome(const std::vector<uint8_t> &data) {
        int32_t h = handle_.load(std::memory_order_acquire);
        if (h == -1) {
            return WriteOutcome{WriteStatus::NotSent, 0, "SafeSocket handle is closed"};
        }
        return SafeSocketBridgeLoader::Instance().SendWithOutcome(h, data);
    }

    void send(const std::vector<uint8_t> &data) override {
        int32_t h = handle_.load(std::memory_order_acquire);
        if (h == -1) {
            throw std::runtime_error("SafeSocket handle is closed");
        }
        (void)SafeSocketBridgeLoader::Instance().Send(h, data);
    }

    std::vector<uint8_t> receive(int max_length = 65535) override {
        int32_t h = handle_.load(std::memory_order_acquire);
        if (h == -1) {
            throw std::runtime_error("SafeSocket handle is closed");
        }
        return SafeSocketBridgeLoader::Instance().Receive(h, max_length);
    }

    void close() override {
        int32_t h = handle_.exchange(-1, std::memory_order_acq_rel);
        if (h != -1) {
            SafeSocketBridgeLoader::Instance().Close(h);
        }
    }

    bool is_open() const {
        return handle_.load(std::memory_order_acquire) != -1;
    }

private:
    std::atomic<int32_t> handle_{-1};
};

} // namespace conn_manager
} // namespace microservice_toolbox

#endif // MICROSERVICE_TOOLBOX_CONN_MANAGER_SAFESOCKET_BRIDGE_HPP
