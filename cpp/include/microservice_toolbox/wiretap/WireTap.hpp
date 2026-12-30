// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// High-performance WireTap transport telemetry aggregator in C++17 using
// shared_mutex-backed bounded registries and 64-byte cache-line aligned atomic
// counters. Supports per-reporter remote aggregation with TTL eviction,
// expanded credential redaction, and M2M-authenticated hub reporting.
//
// DATA FLOW:
// Hot path packet -> relaxed atomic check -> bitmask sampling -> relaxed fetch_add -> background HTTP flush
//
// KEY PARAMETERS:
// - GlobalEnabled(): std::atomic<bool> (default false; enabled explicitly via ConfigureFromConfig or SetEnabled)
// - kMaxEdges / kMaxChannelsPerEdge: Hard cardinality bounds with "_overflow" bucket.
// -----------------------------------------------------------------------------

#pragma once

#include <algorithm>
#include <atomic>
#include <cctype>
#include <chrono>
#include <condition_variable>
#include <cstdint>
#include <cstdlib>
#include <cerrno>
#include <ctime>
#include <iomanip>
#include <memory>
#include <mutex>
#include <random>
#include <regex>
#include <shared_mutex>
#include <sstream>
#include <string>
#include <thread>
#include <unordered_map>
#include <vector>

#if defined(MICROSERVICE_TOOLBOX_WITH_CURL)
#include <curl/curl.h>
#endif

#if defined(_WIN32)
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include <process.h>
#else
#include <arpa/inet.h>
#include <fcntl.h>
#include <netdb.h>
#include <sys/select.h>
#include <sys/socket.h>
#include <unistd.h>
#endif

#include "../config/AppConfig.hpp"
#include "../config/json.hpp"

namespace microservice_toolbox {
namespace wiretap {

namespace detail {

#if defined(_WIN32)
class SharedMutex {
public:
    SharedMutex() noexcept = default;
    SharedMutex(const SharedMutex&) = delete;
    SharedMutex& operator=(const SharedMutex&) = delete;

    void lock() noexcept { AcquireSRWLockExclusive(&lock_); }
    void unlock() noexcept { ReleaseSRWLockExclusive(&lock_); }
    void lock_shared() noexcept { AcquireSRWLockShared(&lock_); }
    void unlock_shared() noexcept { ReleaseSRWLockShared(&lock_); }

private:
    SRWLOCK lock_ = SRWLOCK_INIT;
};
#else
using SharedMutex = std::shared_mutex;
#endif

} // namespace detail

// -----------------------------------------------------------------------------
// Wire Data Contracts (100% parity with Go, Python & Rust)
// -----------------------------------------------------------------------------

struct ChannelMetric {
    std::string channel;
    std::string category;
    std::string direction;
    uint64_t frames{0};
    uint64_t bytes{0};
    uint64_t errors{0};
    double avg_latency_ms{0.0};
    std::string last_seen;
    std::string last_payload;

    nlohmann::json to_json() const {
        nlohmann::json j = {
            {"channel", channel},
            {"category", category},
            {"direction", direction},
            {"frames", frames},
            {"bytes", bytes},
            {"errors", errors},
            {"avg_latency_ms", avg_latency_ms},
            {"last_seen", last_seen}
        };
        if (!last_payload.empty()) {
            j["last_payload"] = last_payload;
        }
        return j;
    }

    nlohmann::json ToJson() const { return to_json(); }

    static ChannelMetric from_json(const nlohmann::json& j) {
        ChannelMetric c;
        c.channel = j.value("channel", "");
        c.category = j.value("category", "");
        c.direction = j.value("direction", "");
        c.frames = j.value("frames", uint64_t{0});
        c.bytes = j.value("bytes", uint64_t{0});
        c.errors = j.value("errors", uint64_t{0});
        c.avg_latency_ms = j.value("avg_latency_ms", 0.0);
        c.last_seen = j.value("last_seen", "");
        c.last_payload = j.value("last_payload", "");
        return c;
    }

    static ChannelMetric FromJson(const nlohmann::json& j) { return from_json(j); }
};

struct EdgeReport {
    std::string source;
    std::string target;
    std::string protocol;
    std::string framing;
    int64_t active_conns{0};
    uint64_t total_frames{0};
    uint64_t total_bytes{0};
    uint64_t total_errors{0};
    std::string last_seen;
    bool is_external{false};
    std::vector<ChannelMetric> channels;

    nlohmann::json to_json() const {
        nlohmann::json ch_arr = nlohmann::json::array();
        for (const auto& ch : channels) {
            ch_arr.push_back(ch.to_json());
        }
        return {
            {"source", source},
            {"target", target},
            {"protocol", protocol},
            {"framing", framing},
            {"active_conns", active_conns},
            {"total_frames", total_frames},
            {"total_bytes", total_bytes},
            {"total_errors", total_errors},
            {"last_seen", last_seen},
            {"is_external", is_external},
            {"channels", ch_arr}
        };
    }

    nlohmann::json ToJson() const { return to_json(); }

    static EdgeReport from_json(const nlohmann::json& j) {
        EdgeReport r;
        r.source = j.value("source", "");
        r.target = j.value("target", "");
        r.protocol = j.value("protocol", "");
        r.framing = j.value("framing", "");
        r.active_conns = j.value("active_conns", int64_t{0});
        r.total_frames = j.value("total_frames", uint64_t{0});
        r.total_bytes = j.value("total_bytes", uint64_t{0});
        r.total_errors = j.value("total_errors", uint64_t{0});
        r.last_seen = j.value("last_seen", "");
        r.is_external = j.value("is_external", false);
        if (j.contains("channels") && j["channels"].is_array()) {
            for (const auto& item : j["channels"]) {
                r.channels.push_back(ChannelMetric::from_json(item));
            }
        }
        return r;
    }

    static EdgeReport FromJson(const nlohmann::json& j) { return from_json(j); }
};

struct IngestPayload {
    std::string reporter;
    std::string timestamp;
    bool enabled{true};
    std::vector<EdgeReport> edges;
    std::string service_id;
    std::string instance_id;
    uint64_t seq{0};

    nlohmann::json to_json() const {
        nlohmann::json arr = nlohmann::json::array();
        for (const auto& e : edges) {
            arr.push_back(e.to_json());
        }
        nlohmann::json j = {
            {"reporter", reporter},
            {"timestamp", timestamp},
            {"enabled", enabled},
            {"edges", arr}
        };
        if (!service_id.empty()) {
            j["service_id"] = service_id;
        }
        if (!instance_id.empty()) {
            j["instance_id"] = instance_id;
        }
        if (seq > 0) {
            j["seq"] = seq;
        }
        return j;
    }

    nlohmann::json ToJson() const { return to_json(); }

    static IngestPayload from_json(const nlohmann::json& j) {
        IngestPayload p;
        p.reporter = j.value("reporter", "");
        p.service_id = j.value("service_id", "");
        p.instance_id = j.value("instance_id", "");
        p.seq = j.value("seq", uint64_t{0});
        p.timestamp = j.value("timestamp", "");
        p.enabled = j.value("enabled", true);
        if (j.contains("edges") && j["edges"].is_array()) {
            for (const auto& item : j["edges"]) {
                p.edges.push_back(EdgeReport::from_json(item));
            }
        }
        return p;
    }

    static IngestPayload FromJson(const nlohmann::json& j) { return from_json(j); }
};

struct ReporterHealth {
    int64_t last_success_ms{0};
    int64_t last_error_ms{0};
    uint64_t dropped_reports{0};
    int64_t last_latency_ms{0};
};

struct IngestResponse {
    std::string status;
    bool enabled{true};

    nlohmann::json to_json() const {
        return {
            {"status", status},
            {"enabled", enabled}
        };
    }

    nlohmann::json ToJson() const { return to_json(); }

    static IngestResponse from_json(const nlohmann::json& j) {
        IngestResponse r;
        r.status = j.value("status", "");
        r.enabled = j.value("enabled", true);
        return r;
    }

    static IngestResponse FromJson(const nlohmann::json& j) { return from_json(j); }
};

// -----------------------------------------------------------------------------
// Bounded Cardinality, Sanitization & Cache-Padded Atomic Structures
// -----------------------------------------------------------------------------

static constexpr size_t kMaxPayloadSummaryBytes = 256;
static constexpr size_t kMaxEdges = 512;
static constexpr size_t kMaxReporters = 256;
static constexpr size_t kMaxChannelsPerEdge = 128;
static constexpr const char* kOverflowChannelName = "_overflow";
static constexpr int64_t kDefaultReporterTTLMs = 15000;
static constexpr int64_t kDefaultStartupWindowMs = 6000;
static constexpr const char* kRedactedENCToken = "ENC([REDACTED])";

inline bool ContainsASCIIFold(const std::string& haystack, const char* needle_lower, size_t needle_len) noexcept {
    if (needle_len == 0 || haystack.size() < needle_len) {
        return false;
    }
    const size_t limit = haystack.size() - needle_len;
    for (size_t i = 0; i <= limit; ++i) {
        size_t j = 0;
        while (j < needle_len) {
            unsigned char ch = static_cast<unsigned char>(haystack[i + j]);
            if (ch >= 'A' && ch <= 'Z') {
                ch = static_cast<unsigned char>(ch + ('a' - 'A'));
            }
            if (static_cast<char>(ch) != needle_lower[j]) {
                break;
            }
            ++j;
        }
        if (j == needle_len) {
            return true;
        }
    }
    return false;
}

inline bool MayContainSecret(const std::string& raw) noexcept {
    if (raw.find("ENC(") != std::string::npos) {
        return true;
    }
    if (ContainsASCIIFold(raw, "bearer", 6)) {
        return true;
    }
    if (raw.find(':') == std::string::npos && raw.find('=') == std::string::npos) {
        return false;
    }
    return ContainsASCIIFold(raw, "password", 8) ||
           ContainsASCIIFold(raw, "passwd", 6) ||
           ContainsASCIIFold(raw, "secret", 6) ||
           ContainsASCIIFold(raw, "api_key", 7) ||
           ContainsASCIIFold(raw, "apikey", 6) ||
           ContainsASCIIFold(raw, "token", 5) ||
           ContainsASCIIFold(raw, "authorization", 13);
}

inline std::string SanitizePayloadSummary(const std::string& raw) {
    if (raw.empty()) {
        return "";
    }
    if (!MayContainSecret(raw)) {
        if (raw.size() <= kMaxPayloadSummaryBytes) {
            return raw;
        }
        size_t cut = kMaxPayloadSummaryBytes - 3;
        while (cut > 0 && (static_cast<unsigned char>(raw[cut]) & 0xC0) == 0x80) {
            --cut;
        }
        return raw.substr(0, cut) + "...";
    }
    std::string s;
    if (raw.find("ENC(") != std::string::npos) {
        s.reserve(raw.size());
        size_t pos = 0;
        while (pos < raw.size()) {
            size_t idx = raw.find("ENC(", pos);
            if (idx == std::string::npos) {
                s.append(raw, pos, raw.size() - pos);
                break;
            }
            s.append(raw, pos, idx - pos);
            s.append(kRedactedENCToken);
            size_t close_idx = raw.find(')', idx + 4);
            if (close_idx == std::string::npos) {
                break;
            }
            pos = close_idx + 1;
        }
    } else {
        s = raw;
    }

    static const std::regex kBearerRe(
        R"(\bbearer\s+[A-Za-z0-9\-._~+/=]+)",
        std::regex_constants::ECMAScript | std::regex_constants::icase
    );
    static const std::regex kKvSecretRe(
        R"(\b(password|passwd|secret|api_key|apikey|token|authorization)(["']?\s*[:=]\s*["']?)([^\s,&;"'}]+))",
        std::regex_constants::ECMAScript | std::regex_constants::icase
    );

    s = std::regex_replace(s, kBearerRe, "Bearer [REDACTED]");

    std::string redacted_kv;
    redacted_kv.reserve(s.size());
    auto begin = std::sregex_iterator(s.begin(), s.end(), kKvSecretRe);
    auto end = std::sregex_iterator();
    size_t last_pos = 0;
    for (auto it = begin; it != end; ++it) {
        const std::smatch& m = *it;
        const size_t match_pos = static_cast<size_t>(m.position(0));
        redacted_kv.append(s, last_pos, match_pos - last_pos);
        const std::string val = m.str(3);
        std::string low_val = val;
        std::transform(low_val.begin(), low_val.end(), low_val.begin(), [](unsigned char c) {
            return static_cast<char>(std::tolower(c));
        });
        if (val.rfind("ENC(", 0) == 0 || val.rfind("[REDACTED]", 0) == 0 || low_val == "bearer") {
            redacted_kv.append(m.str(0));
        } else {
            redacted_kv.append(m.str(1));
            redacted_kv.append(m.str(2));
            redacted_kv.append("[REDACTED]");
        }
        last_pos = match_pos + static_cast<size_t>(m.length(0));
    }
    redacted_kv.append(s, last_pos, s.size() - last_pos);
    s = std::move(redacted_kv);

    if (s.size() > kMaxPayloadSummaryBytes) {
        size_t cut = kMaxPayloadSummaryBytes - 3;
        while (cut > 0 && (static_cast<unsigned char>(s[cut]) & 0xC0) == 0x80) {
            --cut;
        }
        return s.substr(0, cut) + "...";
    }
    return s;
}

struct alignas(64) AtomicChannelEntry {
    std::string channel;
    std::string category;
    std::string direction;

    std::atomic<uint64_t> frames{0};
    std::atomic<uint64_t> bytes{0};
    std::atomic<uint64_t> errors{0};
    std::atomic<uint64_t> total_lat_us{0};
    std::atomic<uint64_t> lat_samples{0};
    std::atomic<int64_t>  last_seen_ms{0};

    mutable detail::SharedMutex payload_mutex;
    std::string last_payload;

    AtomicChannelEntry(std::string ch, std::string cat, std::string dir)
        : channel(std::move(ch)), category(std::move(cat)), direction(std::move(dir)) {}

    inline void Record(uint64_t byte_count, double lat_ms, bool is_error, const std::string& payload, int64_t now_ms) noexcept {
        frames.fetch_add(1, std::memory_order_relaxed);
        if (byte_count > 0) {
            bytes.fetch_add(byte_count, std::memory_order_relaxed);
        }
        if (is_error) {
            errors.fetch_add(1, std::memory_order_relaxed);
        }
        if (lat_ms > 0.0) {
            total_lat_us.fetch_add(static_cast<uint64_t>(lat_ms * 1000.0), std::memory_order_relaxed);
            lat_samples.fetch_add(1, std::memory_order_relaxed);
        }
        last_seen_ms.store(now_ms, std::memory_order_relaxed);

        if (!payload.empty()) {
            const std::string sanitized = SanitizePayloadSummary(payload);
            std::unique_lock<detail::SharedMutex> lock(payload_mutex);
            last_payload = sanitized;
        }
    }
};

struct alignas(64) AtomicEdgeEntry {
    std::string source;
    std::string target;
    std::string protocol;

    mutable detail::SharedMutex framing_mutex;
    std::string framing;

    std::atomic<bool>     is_external{false};
    std::atomic<int64_t>  active_conns{0};
    std::atomic<uint64_t> total_frames{0};
    std::atomic<uint64_t> total_bytes{0};
    std::atomic<uint64_t> total_errors{0};
    std::atomic<int64_t>  last_seen_ms{0};

    mutable detail::SharedMutex channels_mutex;
    std::unordered_map<std::string, std::shared_ptr<AtomicChannelEntry>> channels;

    AtomicEdgeEntry(std::string src, std::string tgt, std::string proto, std::string fr)
        : source(std::move(src)), target(std::move(tgt)), protocol(std::move(proto)), framing(std::move(fr)) {}
};

// -----------------------------------------------------------------------------
// Global Telemetry State & Thread-Local Bitmask Sampling
// -----------------------------------------------------------------------------

inline std::atomic<bool>& GlobalEnabled() noexcept {
    static std::atomic<bool> g_enabled{false};
    return g_enabled;
}

inline std::atomic<bool>& GlobalConfiguredEnabled() noexcept {
    static std::atomic<bool> g_cfg_enabled{false};
    return g_cfg_enabled;
}

inline std::atomic<int64_t>& GlobalStartupDeadlineMs() noexcept {
    static std::atomic<int64_t> g_deadline_ms{0};
    return g_deadline_ms;
}

inline std::atomic<uint64_t>& GlobalOutgoingSeq() noexcept {
    static std::atomic<uint64_t> g_seq{0};
    return g_seq;
}

inline std::mutex& GetToggleMutex() noexcept {
    static std::mutex m;
    return m;
}

inline int64_t NowMonoMs() noexcept {
    static const auto epoch = std::chrono::steady_clock::now();
    return std::chrono::duration_cast<std::chrono::milliseconds>(
        std::chrono::steady_clock::now() - epoch).count() + 1;
}

inline bool IsEnabled() noexcept {
    return GlobalEnabled().load(std::memory_order_relaxed);
}

inline bool is_enabled() noexcept {
    return IsEnabled();
}

inline void SetEnabled(bool on) noexcept {
    std::lock_guard<std::mutex> lk(GetToggleMutex());
    GlobalStartupDeadlineMs().store(0, std::memory_order_relaxed);
    GlobalEnabled().store(on, std::memory_order_relaxed);
}

inline void set_enabled(bool on) noexcept {
    SetEnabled(on);
}

inline bool ShouldSample(uint32_t mask) noexcept {
    if (mask == 0) return true;
    thread_local uint32_t counter = 0;
    return (++counter & mask) == 0;
}

inline bool should_sample(uint32_t mask = 0) noexcept {
    return ShouldSample(mask);
}

inline std::string NormalizeServiceID(const std::string& raw) {
    size_t start = 0;
    while (start < raw.size() && std::isspace(static_cast<unsigned char>(raw[start]))) ++start;
    size_t end = raw.size();
    while (end > start && std::isspace(static_cast<unsigned char>(raw[end - 1]))) --end;
    std::string s = raw.substr(start, end - start);
    std::transform(s.begin(), s.end(), s.begin(), [](unsigned char c) {
        return c == '-' ? '_' : static_cast<char>(std::tolower(c));
    });
    if (s == "09_rag_engine" || s == "rag_service" || s == "obsidian_rag") return "rag_engine";
    if (s == "08_squad_agent" || s == "squad_agent") return "agent_squad";
    if (s == "nats_server" || s == "nats_broker") return "nats";
    if (s == "postgres" || s == "postgresql" || s == "timescaledb") return "timescale_db";
    if (s == "vector_db") return "chromadb";
    return s;
}

inline std::string normalize_service_id(const std::string& raw) {
    return NormalizeServiceID(raw);
}

namespace detail {

inline detail::SharedMutex& GetStateMutex() noexcept {
    static detail::SharedMutex m;
    return m;
}

inline std::string& GetLocalServiceRef() {
    static std::string svc = "unknown_service";
    return svc;
}

inline std::string& GetBootNonceRef() {
    static std::string nonce = []() {
        std::random_device rd;
        std::mt19937 gen(rd());
        std::uniform_int_distribution<uint32_t> dist;
        std::ostringstream oss;
        oss << std::hex << std::setw(8) << std::setfill('0') << dist(gen);
        return oss.str();
    }();
    return nonce;
}

inline std::string BuildInstanceID(const std::string& service_id) {
    std::string host = "local";
#if !defined(_WIN32)
    char hbuf[128] = {0};
    if (gethostname(hbuf, sizeof(hbuf) - 1) == 0 && hbuf[0] != '\0') {
        host = hbuf;
    }
    int pid = static_cast<int>(getpid());
#else
    if (const char* comp = std::getenv("COMPUTERNAME"); comp && *comp) {
        host = comp;
    }
    int pid = static_cast<int>(_getpid());
#endif
    return service_id + "@" + host + ":" + std::to_string(pid) + ":" + GetBootNonceRef();
}

inline std::string& GetInstanceIDRef() {
    static std::string inst = BuildInstanceID("unknown_service");
    return inst;
}

struct ReporterHealthAtomics {
    std::atomic<int64_t> last_success_ms{0};
    std::atomic<int64_t> last_error_ms{0};
    std::atomic<uint64_t> dropped_reports{0};
    std::atomic<int64_t> last_latency_ms{0};
};

inline ReporterHealthAtomics& GetReporterHealthAtomics() noexcept {
    static ReporterHealthAtomics h;
    return h;
}

inline std::string& GetWebHubURLRef() {
    static std::string url;
    return url;
}

inline std::string& GetAuthTokenRef() {
    static std::string tok;
    return tok;
}

inline std::atomic<int64_t>& GetReporterTTLMs() noexcept {
    static std::atomic<int64_t> ttl{kDefaultReporterTTLMs};
    return ttl;
}

struct RemoteReporterState {
    int64_t last_seen_ms{0};
    uint64_t last_seq{0};
    std::string last_timestamp;
    std::vector<EdgeReport> edges;
};

inline detail::SharedMutex& GetRemoteReportersMutex() noexcept {
    static detail::SharedMutex m;
    return m;
}

inline std::unordered_map<std::string, RemoteReporterState>& GetRemoteReporters() noexcept {
    static std::unordered_map<std::string, RemoteReporterState> map;
    return map;
}

inline std::shared_ptr<utils::Logger>& GetLoggerRef() {
    static std::shared_ptr<utils::Logger> log = utils::EnsureSafeLogger(nullptr);
    return log;
}

struct ReporterLifecycle {
    std::mutex mu;
    std::condition_variable cv;
    bool running{false};
    bool stop{false};
    uint64_t wake_gen{0};
    std::thread worker;

    ~ReporterLifecycle() {
        std::thread to_join;
        {
            std::lock_guard<std::mutex> lk(mu);
            if (running) {
                stop = true;
                running = false;
                cv.notify_all();
                if (worker.joinable()) {
                    to_join = std::move(worker);
                }
            }
        }
        if (to_join.joinable()) {
            to_join.join();
        }
    }
};

inline ReporterLifecycle& GetReporterLifecycle() noexcept {
    static ReporterLifecycle lc;
    return lc;
}

} // namespace detail

inline void SetLogger(std::shared_ptr<utils::Logger> logger) {
    std::unique_lock<detail::SharedMutex> lock(detail::GetStateMutex());
    detail::GetLoggerRef() = utils::EnsureSafeLogger(std::move(logger));
}

inline std::shared_ptr<utils::Logger> GetLogger() {
    std::shared_lock<detail::SharedMutex> lock(detail::GetStateMutex());
    return detail::GetLoggerRef();
}

inline void SetReporterTTL(std::chrono::milliseconds ttl) noexcept {
    detail::GetReporterTTLMs().store(ttl.count() > 0 ? ttl.count() : 0, std::memory_order_relaxed);
}

inline void SetAuthToken(const std::string& token) {
    std::string clean = token;
    while (!clean.empty() && std::isspace(static_cast<unsigned char>(clean.front()))) clean.erase(clean.begin());
    while (!clean.empty() && std::isspace(static_cast<unsigned char>(clean.back()))) clean.pop_back();
    std::unique_lock<detail::SharedMutex> lock(detail::GetStateMutex());
    detail::GetAuthTokenRef() = std::move(clean);
}

inline std::string GetAuthToken() {
    std::shared_lock<detail::SharedMutex> lock(detail::GetStateMutex());
    return detail::GetAuthTokenRef();
}

inline void SetLocalService(const std::string& serviceName) {
    std::string norm = NormalizeServiceID(serviceName);
    std::string eff = norm.empty() ? "unknown_service" : norm;
    std::unique_lock<detail::SharedMutex> lock(detail::GetStateMutex());
    detail::GetLocalServiceRef() = eff;
    detail::GetInstanceIDRef() = detail::BuildInstanceID(eff);
}

inline void set_local_service(const std::string& serviceName) {
    SetLocalService(serviceName);
}

inline void SetInstanceID(const std::string& instanceId) {
    std::string trimmed = instanceId;
    while (!trimmed.empty() && std::isspace(static_cast<unsigned char>(trimmed.front()))) trimmed.erase(trimmed.begin());
    while (!trimmed.empty() && std::isspace(static_cast<unsigned char>(trimmed.back()))) trimmed.pop_back();
    std::unique_lock<detail::SharedMutex> lock(detail::GetStateMutex());
    detail::GetInstanceIDRef() = trimmed.empty() ? detail::BuildInstanceID(detail::GetLocalServiceRef()) : trimmed;
}

inline std::string GetInstanceID() {
    std::shared_lock<detail::SharedMutex> lock(detail::GetStateMutex());
    const std::string& inst = detail::GetInstanceIDRef();
    return inst.empty() ? detail::BuildInstanceID(detail::GetLocalServiceRef()) : inst;
}

inline ReporterHealth GetReporterHealth() noexcept {
    const auto& h = detail::GetReporterHealthAtomics();
    return ReporterHealth{
        h.last_success_ms.load(std::memory_order_relaxed),
        h.last_error_ms.load(std::memory_order_relaxed),
        h.dropped_reports.load(std::memory_order_relaxed),
        h.last_latency_ms.load(std::memory_order_relaxed)
    };
}

inline std::string GetLocalService() {
    std::shared_lock<detail::SharedMutex> lock(detail::GetStateMutex());
    const std::string& s = detail::GetLocalServiceRef();
    return s.empty() ? "unknown_service" : s;
}

inline std::string get_local_service() {
    return GetLocalService();
}

inline void SetWebHubURL(const std::string& url) {
    std::string clean = url;
    while (!clean.empty() && std::isspace(static_cast<unsigned char>(clean.back()))) clean.pop_back();
    while (!clean.empty() && clean.back() == '/') clean.pop_back();
    std::unique_lock<detail::SharedMutex> lock(detail::GetStateMutex());
    detail::GetWebHubURLRef() = std::move(clean);
}

inline void set_web_hub_url(const std::string& url) {
    SetWebHubURL(url);
}

inline std::string GetWebHubURL() {
    std::shared_lock<detail::SharedMutex> lock(detail::GetStateMutex());
    return detail::GetWebHubURLRef();
}

inline std::string get_web_hub_url() {
    return GetWebHubURL();
}

inline detail::SharedMutex& GetRegistryMutex() noexcept {
    static detail::SharedMutex m;
    return m;
}

inline std::unordered_map<std::string, std::shared_ptr<AtomicEdgeEntry>>& GetEdgeRegistry() noexcept {
    static std::unordered_map<std::string, std::shared_ptr<AtomicEdgeEntry>> reg;
    return reg;
}

// -----------------------------------------------------------------------------
// Hot-Path Event Recording
// -----------------------------------------------------------------------------

inline void RecordEventWithConnDelta(
    const std::string& source,
    const std::string& target,
    const std::string& protocol = "TCP",
    const std::string& framing = "raw",
    const std::string& channel = "",
    const std::string& category = "data",
    const std::string& direction = "outbound",
    const std::string& payload_summary = "",
    uint64_t bytes_count = 0,
    double latency_ms = 0.0,
    bool is_err = false,
    bool is_external = false,
    int64_t conn_delta = 0
) {
    if (!IsEnabled()) {
        return;
    }

    std::string src_norm = NormalizeServiceID(source);
    std::string tgt_norm = NormalizeServiceID(target);
    if (src_norm.empty() || tgt_norm.empty()) {
        return;
    }

    std::string proto_upper = protocol;
    std::transform(proto_upper.begin(), proto_upper.end(), proto_upper.begin(), [](unsigned char c) {
        return static_cast<char>(std::toupper(c));
    });
    if (proto_upper.empty()) proto_upper = "TCP";

    std::string ch_name = channel;
    if (ch_name.empty()) {
        std::string p_lower = proto_upper;
        std::transform(p_lower.begin(), p_lower.end(), p_lower.begin(), [](unsigned char c) {
            return static_cast<char>(std::tolower(c));
        });
        ch_name = p_lower + ":default";
    }

    std::string edge_key = src_norm + "|" + tgt_norm + "|" + proto_upper;
    auto now_ms = std::chrono::duration_cast<std::chrono::milliseconds>(
        std::chrono::system_clock::now().time_since_epoch()).count();

    std::shared_ptr<AtomicEdgeEntry> edge_ptr;
    {
        std::shared_lock<detail::SharedMutex> rlock(GetRegistryMutex());
        auto it = GetEdgeRegistry().find(edge_key);
        if (it != GetEdgeRegistry().end()) {
            edge_ptr = it->second;
        }
    }
    if (!edge_ptr) {
        std::unique_lock<detail::SharedMutex> wlock(GetRegistryMutex());
        auto& reg = GetEdgeRegistry();
        auto existing = reg.find(edge_key);
        if (existing != reg.end()) {
            edge_ptr = existing->second;
        } else {
            if (reg.size() >= kMaxEdges) {
                std::string evict_key;
                int64_t oldest_ms = INT64_MAX;
                bool found = false;
                for (const auto& kv : reg) {
                    if (kv.second->active_conns.load(std::memory_order_relaxed) == 0) {
                        int64_t ms = kv.second->last_seen_ms.load(std::memory_order_relaxed);
                        if (!found || ms < oldest_ms) {
                            found = true;
                            oldest_ms = ms;
                            evict_key = kv.first;
                        }
                    }
                }
                if (found) {
                    reg.erase(evict_key);
                } else {
                    return;
                }
            }
            edge_ptr = std::make_shared<AtomicEdgeEntry>(src_norm, tgt_norm, proto_upper, framing.empty() ? "raw" : framing);
            reg.emplace(edge_key, edge_ptr);
        }
    }

    if (!framing.empty() && framing != "raw") {
        bool needs_update = false;
        {
            std::shared_lock<detail::SharedMutex> rlock(edge_ptr->framing_mutex);
            needs_update = (edge_ptr->framing != framing);
        }
        if (needs_update) {
            std::unique_lock<detail::SharedMutex> flock(edge_ptr->framing_mutex);
            if (edge_ptr->framing != framing) {
                edge_ptr->framing = framing;
            }
        }
    }

    if (is_external) {
        edge_ptr->is_external.store(true, std::memory_order_relaxed);
    }
    if (conn_delta != 0) {
        int64_t new_c = edge_ptr->active_conns.fetch_add(conn_delta, std::memory_order_relaxed) + conn_delta;
        if (new_c < 0) edge_ptr->active_conns.store(0, std::memory_order_relaxed);
    } else if (edge_ptr->active_conns.load(std::memory_order_relaxed) == 0) {
        edge_ptr->active_conns.store(1, std::memory_order_relaxed);
    }

    edge_ptr->total_frames.fetch_add(1, std::memory_order_relaxed);
    if (bytes_count > 0) {
        edge_ptr->total_bytes.fetch_add(bytes_count, std::memory_order_relaxed);
    }
    if (is_err) {
        edge_ptr->total_errors.fetch_add(1, std::memory_order_relaxed);
    }
    edge_ptr->last_seen_ms.store(now_ms, std::memory_order_relaxed);

    std::shared_ptr<AtomicChannelEntry> ch_ptr;
    {
        std::shared_lock<detail::SharedMutex> rlock(edge_ptr->channels_mutex);
        auto it = edge_ptr->channels.find(ch_name);
        if (it != edge_ptr->channels.end()) {
            ch_ptr = it->second;
        }
    }
    if (!ch_ptr) {
        std::unique_lock<detail::SharedMutex> wlock(edge_ptr->channels_mutex);
        std::string effective_ch = ch_name;
        if (edge_ptr->channels.find(effective_ch) == edge_ptr->channels.end() &&
            edge_ptr->channels.size() >= kMaxChannelsPerEdge) {
            effective_ch = kOverflowChannelName;
        }
        auto& slot = edge_ptr->channels[effective_ch];
        if (!slot) {
            slot = std::make_shared<AtomicChannelEntry>(
                effective_ch,
                category.empty() ? "data" : category,
                direction.empty() ? "outbound" : direction
            );
        }
        ch_ptr = slot;
    }

    ch_ptr->Record(bytes_count, latency_ms, is_err, payload_summary, now_ms);
}

inline void RecordEvent(
    const std::string& source,
    const std::string& target,
    const std::string& protocol = "TCP",
    const std::string& framing = "raw",
    const std::string& channel = "",
    const std::string& category = "data",
    const std::string& direction = "outbound",
    const std::string& payload_summary = "",
    uint64_t bytes_count = 0,
    double latency_ms = 0.0,
    bool is_err = false,
    bool is_external = false,
    int64_t conn_delta = 0
) {
    RecordEventWithConnDelta(
        source, target, protocol, framing, channel, category, direction,
        payload_summary, bytes_count, latency_ms, is_err, is_external, conn_delta
    );
}

inline void record_event(
    const std::string& source,
    const std::string& target,
    const std::string& protocol = "TCP",
    const std::string& framing = "raw",
    const std::string& channel = "",
    const std::string& category = "data",
    const std::string& direction = "outbound",
    const std::string& payload_summary = "",
    uint64_t bytes_count = 0,
    double latency_ms = 0.0,
    bool is_err = false,
    bool is_external = false,
    int64_t conn_delta = 0
) {
    RecordEventWithConnDelta(
        source, target, protocol, framing, channel, category, direction,
        payload_summary, bytes_count, latency_ms, is_err, is_external, conn_delta
    );
}

// -----------------------------------------------------------------------------
// Snapshot Generation & Merge
// -----------------------------------------------------------------------------

inline std::string FormatIso(int64_t ms) {
    if (ms <= 0) return "";
    auto secs = ms / 1000;
    std::time_t t = static_cast<std::time_t>(secs);
    std::tm tm_buf{};
#if defined(_WIN32)
    gmtime_s(&tm_buf, &t);
#else
    gmtime_r(&t, &tm_buf);
#endif
    std::ostringstream ss;
    ss << std::put_time(&tm_buf, "%Y-%m-%dT%H:%M:%SZ");
    return ss.str();
}

inline std::vector<EdgeReport> LocalEdgesSnapshot() {
    std::vector<EdgeReport> reports;
    std::shared_lock<detail::SharedMutex> rlock(GetRegistryMutex());

    for (const auto& pair : GetEdgeRegistry()) {
        const auto& edge = pair.second;
        EdgeReport r;
        r.source = edge->source;
        r.target = edge->target;
        r.protocol = edge->protocol;
        {
            std::shared_lock<detail::SharedMutex> flock(edge->framing_mutex);
            r.framing = edge->framing;
        }
        r.active_conns = edge->active_conns.load(std::memory_order_relaxed);
        r.total_frames = edge->total_frames.load(std::memory_order_relaxed);
        r.total_bytes = edge->total_bytes.load(std::memory_order_relaxed);
        r.total_errors = edge->total_errors.load(std::memory_order_relaxed);
        r.is_external = edge->is_external.load(std::memory_order_relaxed);
        r.last_seen = FormatIso(edge->last_seen_ms.load(std::memory_order_relaxed));

        {
            std::shared_lock<detail::SharedMutex> ch_lock(edge->channels_mutex);
            for (const auto& ch_pair : edge->channels) {
                const auto& ce = ch_pair.second;
                ChannelMetric cm;
                cm.channel = ce->channel;
                cm.category = ce->category;
                cm.direction = ce->direction;
                cm.frames = ce->frames.load(std::memory_order_relaxed);
                cm.bytes = ce->bytes.load(std::memory_order_relaxed);
                cm.errors = ce->errors.load(std::memory_order_relaxed);
                auto samples = ce->lat_samples.load(std::memory_order_relaxed);
                cm.avg_latency_ms = samples > 0 ? (ce->total_lat_us.load(std::memory_order_relaxed) / static_cast<double>(samples)) / 1000.0 : 0.0;
                cm.last_seen = FormatIso(ce->last_seen_ms.load(std::memory_order_relaxed));
                {
                    std::shared_lock<detail::SharedMutex> p_lock(ce->payload_mutex);
                    cm.last_payload = ce->last_payload;
                }
                r.channels.push_back(std::move(cm));
            }
        }

        std::sort(r.channels.begin(), r.channels.end(), [](const ChannelMetric& a, const ChannelMetric& b) {
            return a.channel < b.channel;
        });
        reports.push_back(std::move(r));
    }

    return reports;
}

inline std::vector<EdgeReport> Snapshot() {
    struct ChAccum {
        ChannelMetric metric;
        uint64_t lat_weight{0};
        double lat_sum{0.0};
    };
    struct EdgeAccum {
        EdgeReport report;
        std::unordered_map<std::string, ChAccum> channels;
    };

    std::unordered_map<std::string, EdgeAccum> merged;
    auto merge_batch = [&](const std::vector<EdgeReport>& batch) {
        for (const auto& rep : batch) {
            std::string key = rep.source + "|" + rep.target + "|" + rep.protocol;
            auto it = merged.find(key);
            if (it == merged.end()) {
                EdgeAccum acc;
                acc.report.source = rep.source;
                acc.report.target = rep.target;
                acc.report.protocol = rep.protocol;
                acc.report.framing = rep.framing;
                acc.report.last_seen = rep.last_seen;
                acc.report.is_external = rep.is_external;
                it = merged.emplace(std::move(key), std::move(acc)).first;
            }
            EdgeAccum& acc = it->second;
            if (!rep.framing.empty() && (acc.report.framing.empty() || acc.report.framing == "raw")) {
                acc.report.framing = rep.framing;
            }
            if (rep.is_external) acc.report.is_external = true;
            if (rep.active_conns > 0) acc.report.active_conns += rep.active_conns;
            acc.report.total_frames += rep.total_frames;
            acc.report.total_bytes += rep.total_bytes;
            acc.report.total_errors += rep.total_errors;
            if (rep.last_seen > acc.report.last_seen) acc.report.last_seen = rep.last_seen;

            for (const auto& ch : rep.channels) {
                if (ch.channel.empty()) continue;
                std::string eff_ch = ch.channel;
                size_t non_overflow = acc.channels.size()
                    - (acc.channels.find(kOverflowChannelName) != acc.channels.end() ? 1 : 0);
                if (eff_ch != kOverflowChannelName &&
                    acc.channels.find(eff_ch) == acc.channels.end() &&
                    non_overflow >= kMaxChannelsPerEdge) {
                    eff_ch = kOverflowChannelName;
                }
                auto cit = acc.channels.find(eff_ch);
                if (cit == acc.channels.end()) {
                    ChAccum ca;
                    ca.metric.channel = eff_ch;
                    ca.metric.category = ch.category;
                    ca.metric.direction = ch.direction;
                    ca.metric.last_seen = ch.last_seen;
                    ca.metric.last_payload = ch.last_payload;
                    cit = acc.channels.emplace(eff_ch, std::move(ca)).first;
                }
                ChAccum& ca = cit->second;
                ca.metric.frames += ch.frames;
                ca.metric.bytes += ch.bytes;
                ca.metric.errors += ch.errors;
                if (ch.avg_latency_ms > 0.0) {
                    uint64_t w = ch.frames > 0 ? ch.frames : 1;
                    ca.lat_sum += ch.avg_latency_ms * static_cast<double>(w);
                    ca.lat_weight += w;
                }
                if (ch.last_seen >= ca.metric.last_seen) {
                    if (!ch.last_seen.empty()) ca.metric.last_seen = ch.last_seen;
                    if (!ch.last_payload.empty()) ca.metric.last_payload = ch.last_payload;
                }
            }
        }
    };

    merge_batch(LocalEdgesSnapshot());

    auto now_ms = std::chrono::duration_cast<std::chrono::milliseconds>(
        std::chrono::system_clock::now().time_since_epoch()).count();
    int64_t ttl_ms = detail::GetReporterTTLMs().load(std::memory_order_relaxed);
    {
        std::shared_lock<detail::SharedMutex> rlock(detail::GetRemoteReportersMutex());
        for (const auto& kv : detail::GetRemoteReporters()) {
            if (ttl_ms > 0 && now_ms - kv.second.last_seen_ms > ttl_ms) {
                continue;
            }
            merge_batch(kv.second.edges);
        }
    }

    std::vector<EdgeReport> reports;
    reports.reserve(merged.size());
    for (auto& kv : merged) {
        EdgeAccum& acc = kv.second;
        acc.report.channels.reserve(acc.channels.size());
        for (auto& ckv : acc.channels) {
            if (ckv.second.lat_weight > 0) {
                ckv.second.metric.avg_latency_ms = ckv.second.lat_sum / static_cast<double>(ckv.second.lat_weight);
            }
            acc.report.channels.push_back(std::move(ckv.second.metric));
        }
        std::sort(acc.report.channels.begin(), acc.report.channels.end(), [](const ChannelMetric& a, const ChannelMetric& b) {
            return a.channel < b.channel;
        });
        reports.push_back(std::move(acc.report));
    }

    std::sort(reports.begin(), reports.end(), [](const EdgeReport& a, const EdgeReport& b) {
        if (a.source != b.source) return a.source < b.source;
        if (a.target != b.target) return a.target < b.target;
        return a.protocol < b.protocol;
    });

    return reports;
}

inline std::vector<EdgeReport> snapshot() {
    return Snapshot();
}

namespace detail {

inline std::vector<EdgeReport> NormalizeRemoteEdges(const std::vector<EdgeReport>& incoming, int64_t now_ms) {
    const std::string now_iso = FormatIso(now_ms);
    std::vector<EdgeReport> normalized;
    normalized.reserve(std::min(incoming.size(), kMaxEdges));

    for (const auto& rep : incoming) {
        if (normalized.size() >= kMaxEdges) break;
        std::string src_norm = NormalizeServiceID(rep.source);
        std::string tgt_norm = NormalizeServiceID(rep.target);
        std::string proto_upper = rep.protocol;
        std::transform(proto_upper.begin(), proto_upper.end(), proto_upper.begin(), [](unsigned char c) {
            return static_cast<char>(std::toupper(c));
        });
        if (src_norm.empty() || tgt_norm.empty() || proto_upper.empty()) continue;

        EdgeReport out;
        out.source = std::move(src_norm);
        out.target = std::move(tgt_norm);
        out.protocol = std::move(proto_upper);
        out.framing = rep.framing.empty() ? "raw" : rep.framing;
        out.active_conns = rep.active_conns < 0 ? 0 : rep.active_conns;
        out.total_frames = rep.total_frames;
        out.total_bytes = rep.total_bytes;
        out.total_errors = rep.total_errors;
        out.last_seen = rep.last_seen.empty() ? now_iso : rep.last_seen;
        out.is_external = rep.is_external;

        std::unordered_map<std::string, ChannelMetric> ch_map;
        for (const auto& ch : rep.channels) {
            if (ch.channel.empty()) continue;
            std::string ch_name = ch.channel;
            if (ch_map.find(ch_name) == ch_map.end() && ch_map.size() >= kMaxChannelsPerEdge) {
                ch_name = kOverflowChannelName;
            }
            std::string sanitized_payload = ch.last_payload.empty() ? "" : SanitizePayloadSummary(ch.last_payload);
            std::string ch_last_seen = ch.last_seen.empty() ? now_iso : ch.last_seen;
            auto it = ch_map.find(ch_name);
            if (it != ch_map.end()) {
                it->second.frames += ch.frames;
                it->second.bytes += ch.bytes;
                it->second.errors += ch.errors;
                if (ch.avg_latency_ms > 0.0) it->second.avg_latency_ms = ch.avg_latency_ms;
                it->second.last_seen = ch_last_seen;
                if (!sanitized_payload.empty()) it->second.last_payload = sanitized_payload;
            } else {
                ChannelMetric cm;
                cm.channel = ch_name;
                cm.category = ch.category;
                cm.direction = ch.direction;
                cm.frames = ch.frames;
                cm.bytes = ch.bytes;
                cm.errors = ch.errors;
                cm.avg_latency_ms = ch.avg_latency_ms;
                cm.last_seen = std::move(ch_last_seen);
                cm.last_payload = std::move(sanitized_payload);
                ch_map.emplace(ch_name, std::move(cm));
            }
        }
        out.channels.reserve(ch_map.size());
        for (auto& kv : ch_map) {
            out.channels.push_back(std::move(kv.second));
        }
        std::sort(out.channels.begin(), out.channels.end(), [](const ChannelMetric& a, const ChannelMetric& b) {
            return a.channel < b.channel;
        });
        normalized.push_back(std::move(out));
    }
    return normalized;
}

} // namespace detail

inline void MergeRemotePayload(const IngestPayload& payload) {
    if (!IsEnabled()) return;
    std::string logical_service = NormalizeServiceID(payload.service_id);
    if (logical_service.empty()) {
        logical_service = NormalizeServiceID(payload.reporter);
    }
    std::string instance_key = payload.instance_id;
    while (!instance_key.empty() && std::isspace(static_cast<unsigned char>(instance_key.front()))) instance_key.erase(instance_key.begin());
    while (!instance_key.empty() && std::isspace(static_cast<unsigned char>(instance_key.back()))) instance_key.pop_back();
    if (instance_key.empty()) {
        instance_key = logical_service.empty() ? "_legacy_remote" : logical_service;
    }

    auto now_ms = std::chrono::duration_cast<std::chrono::milliseconds>(
        std::chrono::system_clock::now().time_since_epoch()).count();
    std::vector<EdgeReport> edges_in = payload.edges;
    if (!logical_service.empty()) {
        for (auto& e : edges_in) {
            if (e.source.empty()) e.source = logical_service;
        }
    }
    auto normalized = detail::NormalizeRemoteEdges(edges_in, now_ms);
    int64_t ttl_ms = detail::GetReporterTTLMs().load(std::memory_order_relaxed);

    std::unique_lock<detail::SharedMutex> wlock(detail::GetRemoteReportersMutex());
    auto& remotes = detail::GetRemoteReporters();
    if (ttl_ms > 0) {
        for (auto it = remotes.begin(); it != remotes.end(); ) {
            if (now_ms - it->second.last_seen_ms > ttl_ms) {
                it = remotes.erase(it);
            } else {
                ++it;
            }
        }
    }
    auto existing_it = remotes.find(instance_key);
    if (existing_it != remotes.end()) {
        if (payload.seq > 0 && existing_it->second.last_seq > 0 && payload.seq < existing_it->second.last_seq) {
            return;
        }
        if (payload.seq == 0 && existing_it->second.last_seq == 0 &&
            !payload.timestamp.empty() && !existing_it->second.last_timestamp.empty() &&
            payload.timestamp < existing_it->second.last_timestamp) {
            return;
        }
    }
    if (existing_it == remotes.end() && remotes.size() >= kMaxReporters) {
        auto oldest_it = remotes.begin();
        for (auto it = remotes.begin(); it != remotes.end(); ++it) {
            if (it->second.last_seen_ms < oldest_it->second.last_seen_ms) {
                oldest_it = it;
            }
        }
        if (oldest_it != remotes.end()) {
            remotes.erase(oldest_it);
        }
    }
    remotes[instance_key] = detail::RemoteReporterState{now_ms, payload.seq, payload.timestamp, std::move(normalized)};
}

inline void merge_remote_payload(const IngestPayload& payload) {
    MergeRemotePayload(payload);
}

inline void MergeRemoteSnapshot(const std::vector<EdgeReport>& incoming) {
    if (!IsEnabled()) return;
    auto now_ms = std::chrono::duration_cast<std::chrono::milliseconds>(
        std::chrono::system_clock::now().time_since_epoch()).count();
    auto normalized = detail::NormalizeRemoteEdges(incoming, now_ms);

    std::unique_lock<detail::SharedMutex> wlock(detail::GetRemoteReportersMutex());
    auto& remotes = detail::GetRemoteReporters();
    std::unordered_map<std::string, EdgeReport> by_key;
    auto existing_it = remotes.find("_legacy_remote");
    if (existing_it != remotes.end()) {
        for (const auto& e : existing_it->second.edges) {
            by_key[e.source + "|" + e.target + "|" + e.protocol] = e;
        }
    }
    for (auto& e : normalized) {
        std::string k = e.source + "|" + e.target + "|" + e.protocol;
        by_key[std::move(k)] = std::move(e);
    }
    std::vector<EdgeReport> merged;
    merged.reserve(std::min(by_key.size(), kMaxEdges));
    for (auto& kv : by_key) {
        if (merged.size() >= kMaxEdges) break;
        merged.push_back(std::move(kv.second));
    }
    remotes["_legacy_remote"] = detail::RemoteReporterState{now_ms, 0, "", std::move(merged)};
}

inline void merge_remote_snapshot(const std::vector<EdgeReport>& incoming) {
    MergeRemoteSnapshot(incoming);
}

inline void Reset() {
    {
        std::unique_lock<detail::SharedMutex> wlock(GetRegistryMutex());
        GetEdgeRegistry().clear();
    }
    {
        std::unique_lock<detail::SharedMutex> wlock(detail::GetRemoteReportersMutex());
        detail::GetRemoteReporters().clear();
    }
}

inline void reset() {
    Reset();
}

// -----------------------------------------------------------------------------
// Config Initialization & Background Hub Sync (/api/v1/system/wiretap/ingest)
// -----------------------------------------------------------------------------

namespace detail {

inline bool PostIngestHttp(const std::string& hubUrl, const std::string& payloadJson, IngestResponse& respOut) {
    std::string target = hubUrl;
    std::string low_prefix = target.substr(0, std::min<size_t>(8, target.size()));
    std::transform(low_prefix.begin(), low_prefix.end(), low_prefix.begin(), [](unsigned char c) {
        return static_cast<char>(std::tolower(c));
    });
    if (low_prefix == "https://") {
#if defined(MICROSERVICE_TOOLBOX_WITH_CURL)
        CURL* curl = curl_easy_init();
        if (!curl) return false;
        std::string full_url = target;
        while (!full_url.empty() && full_url.back() == '/') full_url.pop_back();
        full_url += "/api/v1/system/wiretap/ingest";
        std::string resp_body;
        auto write_cb = +[](char* ptr, size_t size, size_t nmemb, void* userdata) -> size_t {
            auto* out = static_cast<std::string*>(userdata);
            out->append(ptr, size * nmemb);
            return size * nmemb;
        };
        struct curl_slist* headers = nullptr;
        headers = curl_slist_append(headers, "Content-Type: application/json");
        std::string svc_hdr = "X-Bastien-Service: " + GetLocalService();
        headers = curl_slist_append(headers, svc_hdr.c_str());
        std::string auth_tok = GetAuthToken();
        std::string auth_hdr;
        if (!auth_tok.empty()) {
            auth_hdr = "Authorization: Bearer " + auth_tok;
            headers = curl_slist_append(headers, auth_hdr.c_str());
        }
        curl_easy_setopt(curl, CURLOPT_URL, full_url.c_str());
        curl_easy_setopt(curl, CURLOPT_HTTPHEADER, headers);
        curl_easy_setopt(curl, CURLOPT_POSTFIELDS, payloadJson.c_str());
        curl_easy_setopt(curl, CURLOPT_POSTFIELDSIZE, static_cast<long>(payloadJson.size()));
        curl_easy_setopt(curl, CURLOPT_TIMEOUT_MS, 1500L);
        curl_easy_setopt(curl, CURLOPT_WRITEFUNCTION, write_cb);
        curl_easy_setopt(curl, CURLOPT_WRITEDATA, &resp_body);
        CURLcode res_code = curl_easy_perform(curl);
        long http_status = 0;
        curl_easy_getinfo(curl, CURLINFO_RESPONSE_CODE, &http_status);
        curl_slist_free_all(headers);
        curl_easy_cleanup(curl);
        if (res_code != CURLE_OK || http_status < 200 || http_status >= 300) {
            return false;
        }
        try {
            auto parsed = nlohmann::json::parse(resp_body);
            respOut = IngestResponse::from_json(parsed);
            return true;
        } catch (...) {
            return false;
        }
#else
        // Explicit security policy: refuse silent HTTPS -> plaintext TCP downgrade when libcurl is unavailable.
        return false;
#endif
    }
    if (low_prefix.rfind("http://", 0) == 0) target = target.substr(7);

    std::string basePath;
    auto slashPos = target.find('/');
    if (slashPos != std::string::npos) {
        basePath = target.substr(slashPos);
        target = target.substr(0, slashPos);
    }
    while (!basePath.empty() && basePath.back() == '/') basePath.pop_back();

    auto colon = target.rfind(':');
    if (colon == std::string::npos) return false;
    std::string host = target.substr(0, colon);
    if (host.size() >= 2 && host.front() == '[' && host.back() == ']') {
        host = host.substr(1, host.size() - 2);
    }
    std::string portStr = target.substr(colon + 1);
    if (host.empty() || portStr.empty()) return false;

#if defined(_WIN32)
    static const int wsa_rc = []() {
        WSADATA wsa;
        return WSAStartup(MAKEWORD(2, 2), &wsa);
    }();
    (void)wsa_rc;
#endif

    struct addrinfo hints{}, *res = nullptr;
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_STREAM;
    if (getaddrinfo(host.c_str(), portStr.c_str(), &hints, &res) != 0 || !res) {
        return false;
    }

#if defined(_WIN32)
    SOCKET sock = socket(res->ai_family, res->ai_socktype, res->ai_protocol);
    if (sock == INVALID_SOCKET) {
        freeaddrinfo(res);
        return false;
    }
    u_long nb = 1;
    ioctlsocket(sock, FIONBIO, &nb);
    int rc = connect(sock, res->ai_addr, static_cast<int>(res->ai_addrlen));
    if (rc != 0) {
        bool connected = false;
        if (WSAGetLastError() == WSAEWOULDBLOCK) {
            fd_set wfds, efds;
            FD_ZERO(&wfds);
            FD_ZERO(&efds);
            FD_SET(sock, &wfds);
            FD_SET(sock, &efds);
            struct timeval ctv{1, 0};
            if (select(0, nullptr, &wfds, &efds, &ctv) > 0 &&
                FD_ISSET(sock, &wfds) && !FD_ISSET(sock, &efds)) {
                int so_err = 0;
                int slen = sizeof(so_err);
                if (getsockopt(sock, SOL_SOCKET, SO_ERROR, reinterpret_cast<char*>(&so_err), &slen) == 0 && so_err == 0) {
                    connected = true;
                }
            }
        }
        if (!connected) {
            freeaddrinfo(res);
            closesocket(sock);
            return false;
        }
    }
    nb = 0;
    ioctlsocket(sock, FIONBIO, &nb);
    DWORD tv = 1500;
    setsockopt(sock, SOL_SOCKET, SO_RCVTIMEO, reinterpret_cast<const char*>(&tv), sizeof(tv));
    setsockopt(sock, SOL_SOCKET, SO_SNDTIMEO, reinterpret_cast<const char*>(&tv), sizeof(tv));
#else
    int sock = socket(res->ai_family, res->ai_socktype, res->ai_protocol);
    if (sock < 0) {
        freeaddrinfo(res);
        return false;
    }
    int flags = fcntl(sock, F_GETFL, 0);
    if (flags >= 0) {
        fcntl(sock, F_SETFL, flags | O_NONBLOCK);
    }
    int rc = connect(sock, res->ai_addr, res->ai_addrlen);
    if (rc != 0) {
        bool connected = false;
        if (errno == EINPROGRESS) {
            fd_set wfds;
            FD_ZERO(&wfds);
            FD_SET(sock, &wfds);
            struct timeval ctv{1, 0};
            if (select(sock + 1, nullptr, &wfds, nullptr, &ctv) > 0 && FD_ISSET(sock, &wfds)) {
                int so_err = 0;
                socklen_t slen = sizeof(so_err);
                if (getsockopt(sock, SOL_SOCKET, SO_ERROR, &so_err, &slen) == 0 && so_err == 0) {
                    connected = true;
                }
            }
        }
        if (!connected) {
            freeaddrinfo(res);
            close(sock);
            return false;
        }
    }
    if (flags >= 0) {
        fcntl(sock, F_SETFL, flags);
    }
    struct timeval tv{1, 500000};
    setsockopt(sock, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof(tv));
    setsockopt(sock, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof(tv));
#endif
    freeaddrinfo(res);

    std::string path = basePath + "/api/v1/system/wiretap/ingest";
    std::string authTok = GetAuthToken();
    std::ostringstream req;
    req << "POST " << path << " HTTP/1.1\r\n"
        << "Host: " << target << "\r\n"
        << "Content-Type: application/json\r\n"
        << "X-Bastien-Service: " << GetLocalService() << "\r\n";
    if (!authTok.empty()) {
        req << "Authorization: Bearer " << authTok << "\r\n";
    }
    req << "Content-Length: " << payloadJson.size() << "\r\n"
        << "Connection: close\r\n\r\n"
        << payloadJson;
    std::string reqStr = req.str();

    size_t sent = 0;
    while (sent < reqStr.size()) {
        auto n = send(sock, reqStr.c_str() + sent, static_cast<int>(reqStr.size() - sent), 0);
        if (n <= 0) break;
        sent += static_cast<size_t>(n);
    }

    char buf[1024];
    std::string rawResp;
    while (true) {
        auto n = recv(sock, buf, static_cast<int>(sizeof(buf) - 1), 0);
        if (n <= 0) break;
        rawResp.append(buf, static_cast<size_t>(n));
    }

#if defined(_WIN32)
    closesocket(sock);
#else
    close(sock);
#endif

    auto hdrEnd = rawResp.find("\r\n\r\n");
    if (hdrEnd == std::string::npos) return false;
    try {
        auto parsed = nlohmann::json::parse(rawResp.substr(hdrEnd + 4));
        respOut = IngestResponse::from_json(parsed);
        return true;
    } catch (...) {
        return false;
    }
}

inline void MaybeExpireStartupWindow() noexcept {
    if (GlobalStartupDeadlineMs().load(std::memory_order_relaxed) <= 0) return;
    std::lock_guard<std::mutex> lk(GetToggleMutex());
    int64_t deadline = GlobalStartupDeadlineMs().load(std::memory_order_relaxed);
    if (deadline > 0 && NowMonoMs() >= deadline) {
        GlobalStartupDeadlineMs().store(0, std::memory_order_relaxed);
        GlobalEnabled().store(GlobalConfiguredEnabled().load(std::memory_order_relaxed), std::memory_order_relaxed);
    }
}

inline std::chrono::milliseconds NextReporterWaitMs() noexcept {
    int64_t deadline = GlobalStartupDeadlineMs().load(std::memory_order_relaxed);
    if (deadline <= 0) return std::chrono::milliseconds(2000);
    int64_t rem = deadline - NowMonoMs();
    if (rem <= 0) return std::chrono::milliseconds(10);
    if (rem < 20) return std::chrono::milliseconds(20);
    if (rem > 2000) return std::chrono::milliseconds(2000);
    return std::chrono::milliseconds(rem);
}

inline void ReporterLoop() {
    auto& lc = GetReporterLifecycle();
    bool has_warned = false;
    auto last_warn = std::chrono::steady_clock::now();
    uint64_t suppressed_failures = 0;

    while (true) {
        auto wait_ms = NextReporterWaitMs();
        {
            std::unique_lock<std::mutex> lk(lc.mu);
            uint64_t seen_gen = lc.wake_gen;
            lc.cv.wait_for(lk, wait_ms, [&lc, seen_gen]() {
                return lc.stop || lc.wake_gen != seen_gen;
            });
            if (lc.stop) {
                break;
            }
            if (lc.wake_gen != seen_gen) {
                continue;
            }
        }
        std::string hub = GetWebHubURL();
        if (hub.empty()) {
            MaybeExpireStartupWindow();
            continue;
        }

        auto start = std::chrono::steady_clock::now();
        auto now_ms = std::chrono::duration_cast<std::chrono::milliseconds>(
            std::chrono::system_clock::now().time_since_epoch()).count();
        std::string svc_id = GetLocalService();
        IngestPayload payload;
        payload.reporter = svc_id;
        payload.service_id = svc_id;
        payload.instance_id = GetInstanceID();
        payload.seq = GlobalOutgoingSeq().fetch_add(1, std::memory_order_relaxed) + 1;
        payload.timestamp = FormatIso(now_ms);
        payload.enabled = IsEnabled();
        if (payload.enabled) {
            payload.edges = LocalEdgesSnapshot();
        }

        IngestResponse resp;
        bool synced_from_hub = false;
        if (PostIngestHttp(hub, payload.to_json().dump(), resp) && !resp.status.empty()) {
            auto elapsed_ms = std::chrono::duration_cast<std::chrono::milliseconds>(
                std::chrono::steady_clock::now() - start).count();
            auto& h = GetReporterHealthAtomics();
            h.last_latency_ms.store(elapsed_ms, std::memory_order_relaxed);
            h.last_success_ms.store(now_ms, std::memory_order_relaxed);
            has_warned = false;
            suppressed_failures = 0;
            synced_from_hub = true;
            SetEnabled(resp.enabled);
        } else {
            auto& h = GetReporterHealthAtomics();
            h.dropped_reports.fetch_add(1, std::memory_order_relaxed);
            h.last_error_ms.store(now_ms, std::memory_order_relaxed);
            auto now_steady = std::chrono::steady_clock::now();
            if (!has_warned || std::chrono::duration_cast<std::chrono::seconds>(now_steady - last_warn).count() >= 60) {
                auto log = GetLogger();
                std::string suffix;
                if (suppressed_failures > 0) {
                    suffix = " (suppressed " + std::to_string(suppressed_failures) + " intermediate failures)";
                }
                suppressed_failures = 0;
                has_warned = true;
                last_warn = now_steady;
                if (log) {
                    log->Warning("WireTap background ingest push to " + hub + " failed" + suffix);
                }
            } else {
                suppressed_failures++;
            }
        }
        if (!synced_from_hub) {
            MaybeExpireStartupWindow();
        }
    }
}

} // namespace detail

inline void ShutdownReporter() {
    auto& lc = detail::GetReporterLifecycle();
    std::thread to_join;
    {
        std::lock_guard<std::mutex> lk(lc.mu);
        if (!lc.running) {
            return;
        }
        lc.stop = true;
        lc.cv.notify_all();
        if (lc.worker.joinable()) {
            to_join = std::move(lc.worker);
        }
        lc.running = false;
    }
    if (to_join.joinable()) {
        to_join.join();
    }
}

inline void ConfigureFromConfig(const std::string& serviceName, const config::AppConfig& appConfig) {
    SetLocalService(serviceName);
    SetLogger(appConfig.GetLogger());

    std::string rawEnabled = appConfig.GetLocal("wiretap_enabled");
    if (rawEnabled.empty()) {
        auto common = appConfig.GetCommon();
        if (common.contains("wiretap_enabled")) {
            const auto& v = common["wiretap_enabled"];
            if (v.is_string()) rawEnabled = v.get<std::string>();
            else if (v.is_boolean()) rawEnabled = v.get<bool>() ? "true" : "false";
        }
    }
    std::string low = rawEnabled;
    std::transform(low.begin(), low.end(), low.begin(), [](unsigned char c) {
        return static_cast<char>(std::tolower(c));
    });
    bool targetEnabled = (low == "true");
    GlobalConfiguredEnabled().store(targetEnabled, std::memory_order_relaxed);

    int64_t effWindowMs = kDefaultStartupWindowMs;
    std::string rawWin = appConfig.GetLocal("wiretap_startup_window_ms");
    if (!rawWin.empty()) {
        try {
            size_t consumed = 0;
            int64_t parsed = std::stoll(rawWin, &consumed);
            if (consumed == rawWin.size() && parsed >= 0) {
                effWindowMs = parsed;
            } else {
                GetLogger()->Warning(
                    "WireTap: invalid local.wiretap_startup_window_ms '" + rawWin +
                    "'; keeping default " + std::to_string(effWindowMs) + "ms"
                );
            }
        } catch (...) {
            GetLogger()->Warning(
                "WireTap: invalid local.wiretap_startup_window_ms '" + rawWin +
                "'; keeping default " + std::to_string(effWindowMs) + "ms"
            );
        }
    }

    std::string customHub = appConfig.GetLocal("wiretap_hub_url");
    if (!customHub.empty()) {
        SetWebHubURL(customHub);
    } else {
        try {
            std::string webAddr = appConfig.GetListenAddr("web_interface");
            if (!webAddr.empty()) {
                SetWebHubURL("http://" + webAddr);
            }
        } catch (...) {
            // Explicit failure to resolve web_interface leaves hub URL unset if omitted in isolated unit tests
        }
    }

    std::string rawTok = appConfig.GetLocal("wiretap_token");
    if (rawTok.empty()) {
        const char* envTok = std::getenv("BASTIEN_M2M_TOKEN");
        if (envTok && *envTok) rawTok = envTok;
    }
    if (!rawTok.empty()) {
        if (rawTok.rfind("ENC(", 0) == 0) {
            try {
                rawTok = appConfig.DecryptSecret(rawTok);
            } catch (...) {
                rawTok.clear();
            }
        }
        if (!rawTok.empty()) {
            SetAuthToken(rawTok);
        }
    }

    if (GetLocalService() == "web_interface") {
        SetEnabled(targetEnabled);
    } else {
        {
            std::lock_guard<std::mutex> lk(GetToggleMutex());
            GlobalConfiguredEnabled().store(targetEnabled, std::memory_order_relaxed);
            if (targetEnabled) {
                GlobalStartupDeadlineMs().store(0, std::memory_order_relaxed);
                GlobalEnabled().store(true, std::memory_order_relaxed);
            } else if (effWindowMs > 0) {
                GlobalEnabled().store(true, std::memory_order_relaxed);
                GlobalStartupDeadlineMs().store(NowMonoMs() + effWindowMs, std::memory_order_relaxed);
            } else {
                GlobalStartupDeadlineMs().store(0, std::memory_order_relaxed);
                GlobalEnabled().store(false, std::memory_order_relaxed);
            }
        }
        auto& lc = detail::GetReporterLifecycle();
        std::lock_guard<std::mutex> lk(lc.mu);
        if (!lc.running) {
            lc.stop = false;
            lc.running = true;
            lc.worker = std::thread(detail::ReporterLoop);
        } else {
            lc.wake_gen++;
            lc.cv.notify_all();
        }
    }
}

inline void configure_from_config(const std::string& serviceName, const config::AppConfig& appConfig) {
    ConfigureFromConfig(serviceName, appConfig);
}

} // namespace wiretap
} // namespace microservice_toolbox
