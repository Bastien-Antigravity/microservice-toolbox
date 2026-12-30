// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Unit tests for C++ microservice-toolbox modules: Connectivity, Lifecycle, Business Models, Serializers.
//
// DATA FLOW:
// Test Harness -> Module Execution -> Assertions
//
// KEY PARAMETERS:
// - None (Unit Test Suite).
// -----------------------------------------------------------------------------

#include <atomic>
#include <cassert>
#include <chrono>
#include <condition_variable>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <mutex>
#include <stdexcept>
#include <string>
#include <thread>
#include <vector>
#ifdef _WIN32
static inline int setenv(const char *name, const char *value, int) {
    return _putenv_s(name, value ? value : "");
}
static inline int unsetenv(const char *name) {
    return _putenv_s(name, "");
}
#endif

#include "../include/microservice_toolbox/connectivity/Resolver.hpp"
#include "../include/microservice_toolbox/lifecycle/LifecycleManager.hpp"
#include "../include/microservice_toolbox/business/Models.hpp"
#include "../include/microservice_toolbox/serializers/JsonSerializer.hpp"
#include "../include/microservice_toolbox/serializers/BinSerializer.hpp"
#include "../include/microservice_toolbox/logger/Logger.hpp"
#include "../include/microservice_toolbox/wiretap/WireTap.hpp"
#include "../include/microservice_toolbox/conn_manager/ManagedConnection.hpp"
#include "../include/microservice_toolbox/trace/MissionTrace.hpp"

using namespace microservice_toolbox;

void test_connectivity_resolver() {
    std::cout << "Testing Connectivity Resolver..." << std::endl;
    
    // Native mode
    connectivity::Resolver r_native(false);
    assert(r_native.resolve_bind_addr("127.0.0.1") == "127.0.0.1");
    assert(r_native.resolve_full_bind_addr("127.0.0.1:8080") == "127.0.0.1:8080");
    assert(r_native.is_loopback("127.0.0.1"));
    assert(r_native.is_loopback("localhost"));
    assert(r_native.is_loopback("LocalHost"));
    assert(r_native.resolve_full_bind_addr("::1") == "::1");
    assert(r_native.resolve_full_bind_addr("[::1]:8080") == "[::1]:8080");

    // Docker mode also relies strictly on configured IP (zero hardcoded 0.0.0.0 override)
    connectivity::Resolver r_docker(true);
    assert(r_docker.is_docker);
    assert(r_docker.resolve_bind_addr("127.0.0.2") == "127.0.0.2");
    assert(r_docker.resolve_full_bind_addr("10.0.0.5:5000") == "10.0.0.5:5000");
    assert(r_docker.resolve_full_bind_addr("[::1]:8080") == "[::1]:8080");

    bool emptyThrew = false;
    try {
        (void)r_docker.resolve_bind_addr("");
    } catch (const std::invalid_argument&) {
        emptyThrew = true;
    }
    assert(emptyThrew);

    std::cout << "  Passed (Config-driven address resolution & fail-fast verified)." << std::endl;
}

void test_lifecycle_manager_lifo() {
    std::cout << "Testing Lifecycle Manager LIFO execution..." << std::endl;
    lifecycle::LifecycleManager lm;

    std::vector<std::string> executed;

    lm.Register("first", [&]() {
        executed.push_back("first");
    });
    lm.Register("second", [&]() {
        executed.push_back("second");
    });
    lm.Register("third", [&]() {
        executed.push_back("third");
    });
    lm.ExecuteCleanups();
    assert(executed.size() == 3);
    assert(executed[0] == "third" && executed[1] == "second" && executed[2] == "first");

    // Pre-wait RequestShutdown must not be wiped out when Wait() starts
    bool pre_wait_ran = false;
    lifecycle::LifecycleManager lm_pre;
    lm_pre.Register("pre_wait", [&]() { pre_wait_ran = true; });
    lifecycle::LifecycleManager::RequestShutdown();
    lm_pre.Wait();
    assert(pre_wait_ran);

    // Bounded per-hook timeout must advance past hung hooks
    struct HungHookSync {
        std::mutex mu;
        std::condition_variable cv;
        bool release{false};
        bool exited{false};
    };
    auto hung_sync = std::make_shared<HungHookSync>();
    lifecycle::LifecycleManager lm_timeout(nullptr, std::chrono::milliseconds(40));
    std::mutex mu;
    std::vector<std::string> timeout_order;
    lm_timeout.Register("first_surviving", [&]() {
        std::lock_guard<std::mutex> lk(mu);
        timeout_order.push_back("first_surviving");
    });
    lm_timeout.Register("second_hung", [hung_sync, &mu, &timeout_order]() {
        {
            std::lock_guard<std::mutex> lk(mu);
            timeout_order.push_back("second_hung_started");
        }
        {
            std::unique_lock<std::mutex> lk(hung_sync->mu);
            hung_sync->cv.wait_for(lk, std::chrono::milliseconds(400), [&]() { return hung_sync->release; });
            hung_sync->exited = true;
        }
        hung_sync->cv.notify_all();
    });
    lm_timeout.Register("third_fast", [&]() {
        std::lock_guard<std::mutex> lk(mu);
        timeout_order.push_back("third_fast");
    });
    auto start = std::chrono::steady_clock::now();
    lm_timeout.ExecuteCleanups();
    auto elapsed_ms = std::chrono::duration_cast<std::chrono::milliseconds>(
        std::chrono::steady_clock::now() - start).count();
    assert(elapsed_ms < 350);
    {
        std::lock_guard<std::mutex> lk(mu);
        assert(timeout_order.size() == 3);
        assert(timeout_order[0] == "third_fast");
        assert(timeout_order[1] == "second_hung_started");
        assert(timeout_order[2] == "first_surviving");
    }
    {
        std::unique_lock<std::mutex> lk(hung_sync->mu);
        hung_sync->release = true;
        hung_sync->cv.notify_all();
        hung_sync->cv.wait_for(lk, std::chrono::milliseconds(500), [&]() { return hung_sync->exited; });
    }

    std::cout << "  Passed (Hooks registered, pre-wait shutdown, timeout & LIFO executed)." << std::endl;
}

void test_business_models() {
    std::cout << "Testing Business Models JSON serialization..." << std::endl;

    // 1. OHLCV
    business::OHLCV candle{"BTC/USDT", "1m", 1600000000, 50000.0, 50100.0, 49900.0, 50050.0, 12.5, 50025.0, 150};
    auto j_candle = candle.to_json();
    assert(j_candle["symbol"] == "BTC/USDT");
    assert(j_candle["close"] == 50050.0);
    assert(j_candle["trades"] == 150);

    // 2. Signal
    business::Signal sig{"strategy_alpha", "ETH/USDT", 1600000001, business::SignalType::Buy, 0.95f, 3500.0, "{}"};
    auto j_sig = sig.to_json();
    assert(j_sig["source"] == "strategy_alpha");
    assert(j_sig["type"] == "buy");
    assert(j_sig["price"] == 3500.0);

    // 3. MarketEvent (Base64 payload + Control + helpers)
    business::MarketEvent me{"evt_123", "SOL/USDT", "binance", 1600000002, business::MarketEventType::Trade, {1, 2, 3}};
    auto j_me = me.to_json();
    assert(j_me["event_id"] == "evt_123");
    assert(j_me["type"] == "trade");
    assert(j_me["payload"].is_string());
    assert(j_me["payload"] == "AQID");

    business::Trade tr{100.5, 1.5, business::Aggressor::Buy, "T1"};
    auto wrapped = business::WrapMarketEvent("BTC/USD", "Binance", business::MarketEventType::Control, tr);
    assert(wrapped.type == business::MarketEventType::Control);
    auto serialized = business::Serialize(wrapped);
    auto decoded = business::Deserialize<business::MarketEvent>(serialized);
    auto decoded_trade = business::Deserialize<business::Trade>(decoded.payload);
    assert(decoded_trade.price == 100.5);
    assert(decoded_trade.aggressor == business::Aggressor::Buy);
    assert(business::SystemTimestamp() > 0);

    std::cout << "  Passed." << std::endl;
}

void test_json_serializer() {
    std::cout << "Testing JsonSerializer..." << std::endl;
    serializers::JsonSerializer s;

    nlohmann::json data = {{"key", "value"}, {"num", 42}};
    std::vector<uint8_t> bytes = s.Marshal(data);
    assert(!bytes.empty());

    nlohmann::json deserialized = s.Unmarshal(bytes);
    assert(deserialized["key"] == "value");
    assert(deserialized["num"] == 42);

    std::cout << "  Passed." << std::endl;
}

void test_bin_serializer() {
    std::cout << "Testing BinSerializer (MsgPack)..." << std::endl;
    serializers::BinSerializer s;

    nlohmann::json data = {{"key", "binary_value"}, {"count", 100}};
    std::vector<uint8_t> bytes = s.Marshal(data);
    assert(!bytes.empty());

    nlohmann::json deserialized = s.Unmarshal(bytes);
    assert(deserialized["key"] == "binary_value");
    assert(deserialized["count"] == 100);

    std::cout << "  Passed." << std::endl;
}

void test_logger_interface() {
    std::cout << "Testing Logger interface & automatic SourceLocation metadata..." << std::endl;
    auto l1 = logger::EnsureSafeLogger(nullptr);
    auto l2 = logger::EnsureSafeLogger(nullptr);
    assert(l1 != nullptr && l1 == l2);
    l1->Debug("d");
    l1->Stream("s");
    l1->Info("i");
    l1->Logon("lo");
    l1->Logout("lx");
    l1->Trade("t");
    l1->Schedule("sc");
    l1->Report("r");
    l1->Warning("w");
    l1->Error("e");
    l1->Critical("c");

    // Verify automatic C++17 SourceLocation capture + UniLogAdapter metadata forwarding
    struct FakeUniLog {
        int last_level{0};
        std::string last_msg;
        std::string last_file;
        std::string last_line;
        std::string last_func;
        std::string last_mod;
        void log_with_metadata(int level, const std::string& msg,
                               const std::string& file, const std::string& line,
                               const std::string& func, const std::string& mod) {
            last_level = level;
            last_msg = msg;
            last_file = file;
            last_line = line;
            last_func = func;
            last_mod = mod;
        }
    };

    FakeUniLog fake;
    logger::UniLogAdapter<FakeUniLog> adapter(fake);
    adapter.Warning("hello metadata");
    assert(fake.last_level == 9);
    assert(fake.last_msg == "hello metadata");
    assert(fake.last_file.find("test_modules.cpp") != std::string::npos);
    assert(!fake.last_line.empty() && std::stoi(fake.last_line) > 0);
    assert(fake.last_func.find("test_logger_interface") != std::string::npos);
    assert(fake.last_mod == "test_modules");

    std::cout << "  Passed." << std::endl;
}

void test_wiretap() {
    std::cout << "Testing WireTap lock-free telemetry & sampling..." << std::endl;
    using namespace wiretap;

    // Default state before explicit enable or ConfigureFromConfig must be disabled (false)
    assert(!IsEnabled());

    Reset();
    SetEnabled(true);
    assert(IsEnabled());

    RecordEvent(
        "cpp-service",
        "web-interface",
        "SAFESOCKET",
        "frame",
        "market:trades",
        "frame",
        "outbound",
        "test payload",
        2048,
        0.8,
        false,
        false
    );

    auto snap = Snapshot();
    assert(snap.size() == 1);
    assert(snap[0].source == "cpp_service");
    assert(snap[0].target == "web_interface");
    assert(snap[0].protocol == "SAFESOCKET");
    assert(snap[0].total_frames == 1);
    assert(snap[0].total_bytes == 2048);
    assert(snap[0].channels.size() == 1);
    assert(snap[0].channels[0].channel == "market:trades");
    assert(snap[0].channels[0].frames == 1);
    assert(snap[0].channels[0].bytes == 2048);
    assert(snap[0].channels[0].last_payload == "test payload");

    // Test sampling (mask 0x3 -> 1 in 4)
    int samples = 0;
    for (int i = 0; i < 16; ++i) {
        if (ShouldSample(0x3)) {
            samples++;
        }
    }
    assert(samples == 4);

    // Test toggle OFF
    SetEnabled(false);
    assert(!IsEnabled());
    RecordEvent("cpp-service", "web-interface", "SAFESOCKET", "frame", "market:trades", "frame", "outbound", "", 500);
    auto snap2 = Snapshot();
    assert(snap2[0].total_frames == 1); // Should not increase when disabled

    // Test local service, hub URL, framing update & MergeRemoteSnapshot
    SetEnabled(true);
    SetLocalService("cpp-svc");
    assert(GetLocalService() == "cpp_svc");
    SetWebHubURL("http://127.0.0.1:5000/");
    assert(GetWebHubURL() == "http://127.0.0.1:5000");
    RecordEvent("cpp-service", "web-interface", "SAFESOCKET", "SafeSocket/TCP", "market:trades");
    auto snap3 = Snapshot();
    assert(snap3[0].framing == "SafeSocket/TCP");

    IngestResponse resp = IngestResponse::from_json({{"status", "ok"}, {"enabled", false}});
    assert(resp.status == "ok" && !resp.enabled);

    assert(SanitizePayloadSummary("secret=ENC(abc123xyz)") == "secret=ENC([REDACTED])");
    std::string cred = SanitizePayloadSummary("Authorization: Bearer tok_xyz password=hunter2 api_key=ENC(abc) secret:top");
    assert(cred.find("Bearer [REDACTED]") != std::string::npos);
    assert(cred.find("password=[REDACTED]") != std::string::npos);
    assert(cred.find("api_key=ENC([REDACTED])") != std::string::npos);
    assert(cred.find("secret:[REDACTED]") != std::string::npos);
    assert(cred.find("tok_xyz") == std::string::npos && cred.find("hunter2") == std::string::npos);

    std::string long_payload(300, 'A');
    std::string sanitized_long = SanitizePayloadSummary(long_payload);
    assert(sanitized_long.size() == 256);
    assert(sanitized_long.substr(253) == "...");

    // Multi-reporter summation, restart reset & active_conns == 0 + _overflow channel cap
    Reset();
    IngestPayload pa{"worker-a", "2026-12-16T00:00:00Z", true, {}};
    EdgeReport ea;
    ea.source = "worker"; ea.target = "log-server"; ea.protocol = "SAFESOCKET";
    ea.framing = "SafeSocket"; ea.active_conns = 2; ea.total_frames = 100; ea.total_bytes = 1000;
    pa.edges.push_back(ea);
    MergeRemotePayload(pa);

    IngestPayload pb{"worker-b", "2026-12-16T00:00:00Z", true, {}};
    EdgeReport eb = ea;
    eb.active_conns = 1; eb.total_frames = 80; eb.total_bytes = 800;
    pb.edges.push_back(eb);
    MergeRemotePayload(pb);

    auto agg = Snapshot();
    assert(agg.size() == 1);
    assert(agg[0].total_frames == 180);
    assert(agg[0].active_conns == 3);

    pa.edges[0].active_conns = 0;
    pa.edges[0].total_frames = 5;
    MergeRemotePayload(pa);
    auto agg2 = Snapshot();
    assert(agg2[0].total_frames == 85);
    assert(agg2[0].active_conns == 1);

    Reset();
    for (size_t i = 0; i < kMaxChannelsPerEdge + 5; ++i) {
        RecordEvent("cap-src", "cap-dst", "SAFESOCKET", "SafeSocket", "ch-" + std::to_string(i));
    }
    auto cap_snap = Snapshot();
    assert(cap_snap.size() == 1);
    assert(cap_snap[0].channels.size() == kMaxChannelsPerEdge + 1);
    bool found_overflow = false;
    for (const auto& ch : cap_snap[0].channels) {
        if (ch.channel == kOverflowChannelName && ch.frames == 5) found_overflow = true;
    }
    assert(found_overflow);

    Reset();
    SetEnabled(false);
    ShutdownReporter();
    std::cout << "  Passed." << std::endl;
}

void test_mission_trace() {
    std::cout << "Testing MissionTrace inject & case-insensitive extract..." << std::endl;
    std::map<std::string, std::string> headers;
    trace::InjectHeaders(headers, "  mission-cpp-01  ");
    assert(headers["X-Bastien-Mission-ID"] == "mission-cpp-01");

    std::map<std::string, std::string> lower_headers = {{"x-bastien-mission-id", "mission-cpp-02"}};
    assert(trace::ExtractHeaders(lower_headers) == "mission-cpp-02");
    assert(trace::ExtractMissionId(lower_headers) == "mission-cpp-02");
    std::cout << "  Passed." << std::endl;
}

void test_conn_manager_reload() {
    std::cout << "Testing ConnManager lock-free Endpoint atomic swap..." << std::endl;
    auto nm = std::make_shared<conn_manager::NetworkManager>(3, 5, 20, 10, 1.5, 0.0, nullptr);

    conn_manager::ManagedConnection mc("127.0.0.1", "8080", "1.2.3.4", "test", nm);
    assert(mc.GetEndpoint().first == "127.0.0.1");
    assert(mc.GetEndpoint().second == "8080");
    assert(mc.GetEndpointPtr()->address == "127.0.0.1:8080");

    mc.UpdateEndpoint("10.0.0.1", "5000");
    assert(mc.GetEndpoint().first == "10.0.0.1");
    assert(mc.GetEndpoint().second == "5000");
    assert(mc.GetEndpointPtr()->address == "10.0.0.1:5000");
    assert(mc.GetEndpointPtr()->public_ip == "1.2.3.4");

    std::cout << "  Passed (ConnManager lock-free Endpoint atomic swap verified)." << std::endl;
}

void test_conn_manager_app_config_binding() {
    std::cout << "Testing ConnManager AppConfig attachment..." << std::endl;
    const std::string tmp_yaml = (std::filesystem::temp_directory_path() / "mtb_cpp_test_modules_standalone.yaml").string();
    {
        std::ofstream out(tmp_yaml);
        out << "common:\n  name: cpp-modules-test\n  public_ip: 127.0.0.1\ncapabilities:\n  log_server:\n    ip: 127.0.0.1\n    port: '19020'\n";
    }
    setenv("CONFIG_PATH", tmp_yaml.c_str(), 1);
    auto ac = config::LoadConfigWithLogger("standalone", std::make_shared<utils::StdOutLogger>());
    assert(ac != nullptr);

    auto nm = conn_manager::NetworkManager::NewWithConfig(std::move(ac));
    assert(nm->app_config != nullptr);
    assert(nm->app_config->GetProfile() == "standalone");
    assert(nm->app_config->GetServiceName() == "cpp-modules-test");
    auto missing_key = nm->app_config->Lookup("nonexistent_section", "missing_key");
    assert(!missing_key.has_value());
    assert(nm->max_retries == -1);

    // Test missing capability throws cleanly
    bool threw = false;
    try {
        nm->ConnectCapability("non-existent-capability-1234");
    } catch (const std::exception& e) {
        threw = true;
    }
    assert(threw);
    std::cout << "  Passed (ConnManager AppConfig attachment verified)." << std::endl;
}

class MockDuplexSocket : public conn_manager::ITransportSocket {
public:
    std::function<void(const std::vector<uint8_t>&)> on_send;
    std::function<std::vector<uint8_t>(int)> on_receive;
    std::atomic<bool> closed{false};
    std::atomic<int> send_calls{0};
    std::atomic<int> recv_calls{0};
    std::mutex cv_mu;
    std::condition_variable close_cv;

    void send(const std::vector<uint8_t>& data) override {
        send_calls.fetch_add(1);
        if (closed.load()) throw std::runtime_error("mock socket closed");
        if (on_send) on_send(data);
    }

    std::vector<uint8_t> receive(int max_length = 65535) override {
        recv_calls.fetch_add(1);
        if (closed.load()) throw std::runtime_error("mock socket closed");
        if (on_receive) return on_receive(max_length);
        return {'o', 'k'};
    }

    void close() override {
        closed.store(true);
        {
            std::lock_guard<std::mutex> lk(cv_mu);
        }
        close_cv.notify_all();
    }
};

void test_conn_manager_receive_invalidation_and_reconnect_modes() {
    std::cout << "Testing ConnManager Receive invalidation, concurrent I/O, Close & ReconnectMode..." << std::endl;

    // 1. Remote disconnect during Receive invalidates socket without silent retry; next call reconnects
    auto nm = std::make_shared<conn_manager::NetworkManager>(3, 5, 20, 50, 1.0, 0.0, nullptr);
    auto sock1 = std::make_shared<MockDuplexSocket>();
    sock1->on_receive = [](int) -> std::vector<uint8_t> {
        throw std::runtime_error("peer EOF");
    };
    auto sock2 = std::make_shared<MockDuplexSocket>();
    sock2->on_receive = [](int) -> std::vector<uint8_t> {
        return {'r', 'e', 'c', 'o', 'v', 'e', 'r', 'e', 'd'};
    };
    std::atomic<int> dials{0};
    nm->WithDialer([&](const conn_manager::Endpoint&) -> std::shared_ptr<conn_manager::ITransportSocket> {
        return (dials.fetch_add(1) == 0) ? sock1 : sock2;
    });

    auto mc = nm->ConnectBlocking("127.0.0.1", "9200", "", "tcp");
    assert(mc->IsConnected());
    bool got_eof = false;
    try {
        (void)mc->Receive();
    } catch (const std::runtime_error& e) {
        got_eof = std::string(e.what()).find("peer EOF") != std::string::npos;
    }
    assert(got_eof);
    assert(sock1->closed.load());
    assert(!mc->IsConnected());
    assert(dials.load() == 1);

    auto recovered_bytes = mc->Receive();
    assert(std::string(recovered_bytes.begin(), recovered_bytes.end()) == "recovered");
    assert(dials.load() == 2);
    assert(sock1->recv_calls.load() == 1);
    mc->Close();

    // Send & Receive after Close must throw (no silent drop / empty return)
    bool send_threw_closed = false;
    try { mc->Send({'a'}); } catch (const std::exception&) { send_threw_closed = true; }
    assert(send_threw_closed);
    bool recv_threw_closed = false;
    try { (void)mc->Receive(); } catch (const std::exception&) { recv_threw_closed = true; }
    assert(recv_threw_closed);

    // 2. Concurrent Receive + Send and Close() interrupting blocked Receive()
    auto nm_dup = std::make_shared<conn_manager::NetworkManager>(2, 5, 20, 50, 1.0, 0.0, nullptr);
    auto blocking_sock = std::make_shared<MockDuplexSocket>();
    std::atomic<bool> recv_entered{false};
    std::vector<uint8_t> sent_payload;
    blocking_sock->on_send = [&](const std::vector<uint8_t>& d) { sent_payload = d; };
    blocking_sock->on_receive = [&](int) -> std::vector<uint8_t> {
        recv_entered.store(true);
        std::unique_lock<std::mutex> lk(blocking_sock->cv_mu);
        blocking_sock->close_cv.wait_for(lk, std::chrono::seconds(2), [&]() { return blocking_sock->closed.load(); });
        throw std::runtime_error("socket closed");
    };
    nm_dup->WithDialer([&](const conn_manager::Endpoint&) { return blocking_sock; });
    auto mc_dup = nm_dup->ConnectBlocking("127.0.0.1", "9201", "", "tcp");

    std::atomic<bool> recv_threw{false};
    std::thread reader([&]() {
        try {
            (void)mc_dup->Receive();
        } catch (const std::exception&) {
            recv_threw.store(true);
        }
    });
    while (!recv_entered.load()) {
        std::this_thread::sleep_for(std::chrono::milliseconds(5));
    }
    mc_dup->Send({'o', 'k'});
    assert(sent_payload.size() == 2);

    auto close_start = std::chrono::steady_clock::now();
    mc_dup->Close();
    reader.join();
    auto close_ms = std::chrono::duration_cast<std::chrono::milliseconds>(
        std::chrono::steady_clock::now() - close_start).count();
    assert(recv_threw.load());
    assert(close_ms < 300);
    assert(blocking_sock->closed.load());

    // 3. ReconnectMode::Background (default when max_retries == -1) fast-fails & recovers in background
    auto nm_bg = std::make_shared<conn_manager::NetworkManager>(-1, 10, 20, 50, 1.0, 0.0, nullptr);
    assert(nm_bg->EffectiveReconnectMode() == conn_manager::ReconnectMode::Background);
    std::atomic<bool> peer_online{false};
    auto bg_sock = std::make_shared<MockDuplexSocket>();
    nm_bg->WithDialer([&](const conn_manager::Endpoint&) -> std::shared_ptr<conn_manager::ITransportSocket> {
        if (!peer_online.load()) throw std::runtime_error("peer offline");
        return bg_sock;
    });
    auto mc_bg = nm_bg->ConnectNonBlocking("127.0.0.1", "9202", "", "tcp");
    auto bg_start = std::chrono::steady_clock::now();
    bool bg_fast_failed = false;
    try {
        mc_bg->Send({'h', 'i'});
    } catch (const std::exception&) {
        bg_fast_failed = true;
    }
    auto bg_ms = std::chrono::duration_cast<std::chrono::milliseconds>(
        std::chrono::steady_clock::now() - bg_start).count();
    assert(bg_fast_failed && bg_ms < 200);

    peer_online.store(true);
    auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(1);
    while (!mc_bg->IsConnected() && std::chrono::steady_clock::now() < deadline) {
        std::this_thread::sleep_for(std::chrono::milliseconds(10));
    }
    assert(mc_bg->IsConnected());
    mc_bg->Send({'h', 'i'});
    assert(bg_sock->send_calls.load() == 1);
    mc_bg->Close();

    // 4. Explicit ReconnectMode::Blocking with max_retries == -1 waits until recovered & cancels on Close()
    auto nm_blk = std::make_shared<conn_manager::NetworkManager>(-1, 10, 20, 50, 1.0, 0.0, nullptr);
    nm_blk->WithReconnectMode(conn_manager::ReconnectMode::Blocking);
    assert(nm_blk->EffectiveReconnectMode() == conn_manager::ReconnectMode::Blocking);
    std::atomic<int> blk_dials{0};
    auto blk_sock = std::make_shared<MockDuplexSocket>();
    nm_blk->WithDialer([&](const conn_manager::Endpoint&) -> std::shared_ptr<conn_manager::ITransportSocket> {
        if (blk_dials.fetch_add(1) < 2) throw std::runtime_error("booting");
        return blk_sock;
    });
    conn_manager::ManagedConnection mc_blk("127.0.0.1", "9203", "", "tcp", nm_blk);
    mc_blk.Send({'g', 'o'});
    assert(blk_dials.load() == 3);
    assert(blk_sock->send_calls.load() == 1);
    mc_blk.Close();

    // Blocking cancellation via Close() during long retry sleep
    auto nm_cancel = std::make_shared<conn_manager::NetworkManager>(-1, 2000, 2000, 50, 1.0, 0.0, nullptr);
    nm_cancel->WithReconnectMode(conn_manager::ReconnectMode::Blocking);
    std::atomic<bool> first_dial_seen{false};
    nm_cancel->WithDialer([&](const conn_manager::Endpoint&) -> std::shared_ptr<conn_manager::ITransportSocket> {
        first_dial_seen.store(true);
        throw std::runtime_error("offline");
    });
    auto mc_cancel = std::make_shared<conn_manager::ManagedConnection>("127.0.0.1", "9204", "", "tcp", nm_cancel);
    std::atomic<bool> cancel_threw{false};
    std::thread writer([&]() {
        try {
            mc_cancel->Send({'x'});
        } catch (const std::exception&) {
            cancel_threw.store(true);
        }
    });
    while (!first_dial_seen.load()) {
        std::this_thread::sleep_for(std::chrono::milliseconds(5));
    }
    std::this_thread::sleep_for(std::chrono::milliseconds(15));
    auto c_start = std::chrono::steady_clock::now();
    mc_cancel->Close();
    writer.join();
    auto c_ms = std::chrono::duration_cast<std::chrono::milliseconds>(
        std::chrono::steady_clock::now() - c_start).count();
    assert(cancel_threw.load() && c_ms < 300);

    std::cout << "  Passed (Receive invalidation, concurrent I/O, Close & ReconnectMode verified)." << std::endl;
}

void test_dropin_logger_zero_mixed_concerns() {
    std::cout << "Testing Drop-In Custom Logger Zero-Mixed-Concerns & SourceLocation..." << std::endl;

    struct CapturedLog {
        std::string level;
        std::string msg;
        std::string file;
        int line;
    };

    class DropInCapturingLogger : public utils::Logger {
    public:
        std::mutex mu;
        std::vector<CapturedLog> entries;

        void record(const char* lvl, const std::string& msg, const utils::SourceLocation& loc) {
            std::lock_guard<std::mutex> lk(mu);
            entries.push_back({lvl, msg, loc.file ? loc.file : "", loc.line});
        }

        void Debug(const std::string& m, utils::SourceLocation l = utils::SourceLocation()) override { record("DEBUG", m, l); }
        void Stream(const std::string& m, utils::SourceLocation l = utils::SourceLocation()) override { record("STREAM", m, l); }
        void Info(const std::string& m, utils::SourceLocation l = utils::SourceLocation()) override { record("INFO", m, l); }
        void Logon(const std::string& m, utils::SourceLocation l = utils::SourceLocation()) override { record("LOGON", m, l); }
        void Logout(const std::string& m, utils::SourceLocation l = utils::SourceLocation()) override { record("LOGOUT", m, l); }
        void Trade(const std::string& m, utils::SourceLocation l = utils::SourceLocation()) override { record("TRADE", m, l); }
        void Schedule(const std::string& m, utils::SourceLocation l = utils::SourceLocation()) override { record("SCHEDULE", m, l); }
        void Report(const std::string& m, utils::SourceLocation l = utils::SourceLocation()) override { record("REPORT", m, l); }
        void Warning(const std::string& m, utils::SourceLocation l = utils::SourceLocation()) override { record("WARNING", m, l); }
        void Error(const std::string& m, utils::SourceLocation l = utils::SourceLocation()) override { record("ERROR", m, l); }
        void Critical(const std::string& m, utils::SourceLocation l = utils::SourceLocation()) override { record("CRITICAL", m, l); }
    };

    auto custom = std::make_shared<DropInCapturingLogger>();

    // LifecycleManager + ManagedConnection + WireTap all share caller-owned custom logger
    {
        auto lm = std::make_shared<lifecycle::LifecycleManager>(custom);
        lm->Register("cpp-dropin-hook", []() {});
        lm->ExecuteCleanups();

        auto nm = std::make_shared<conn_manager::NetworkManager>(1, 5, 10, 50, 1.0, 0.0, custom);
        nm->WithDialer([](const conn_manager::Endpoint&) -> std::shared_ptr<conn_manager::ITransportSocket> {
            throw std::runtime_error("simulated offline peer");
        });
        auto mc = nm->ConnectBlocking("127.0.0.1", "19454", "", "tcp");
        mc->Close();

        wiretap::SetLogger(custom);
        wiretap::ShutdownReporter();
        wiretap::SetLogger(nullptr);
    }

    // Caller-owned logger stays alive and usable after all toolbox modules are destroyed
    custom->Info("post-teardown-cpp-logger-alive");

    bool saw_lifecycle = false;
    bool saw_conn_err = false;
    bool saw_post_alive = false;
    {
        std::lock_guard<std::mutex> lk(custom->mu);
        assert(!custom->entries.empty());
        for (const auto& e : custom->entries) {
            assert(!e.file.empty());
            assert(e.line > 0);
            assert(e.file.find("Logger.hpp") == std::string::npos);
            if (e.level == "INFO" && e.msg.find("cpp-dropin-hook") != std::string::npos) saw_lifecycle = true;
            if (e.level == "ERROR" && e.msg.find("19454") != std::string::npos) saw_conn_err = true;
            if (e.level == "INFO" && e.msg.find("post-teardown-cpp-logger-alive") != std::string::npos) saw_post_alive = true;
        }
    }
    assert(saw_lifecycle);
    assert(saw_conn_err);
    assert(saw_post_alive);
    std::cout << "  Passed." << std::endl;
}

int main() {
    try {
        test_connectivity_resolver();
        test_lifecycle_manager_lifo();
        test_business_models();
        test_json_serializer();
        test_bin_serializer();
        test_logger_interface();
        test_wiretap();
        test_mission_trace();
        test_conn_manager_reload();
        test_conn_manager_app_config_binding();
        test_conn_manager_receive_invalidation_and_reconnect_modes();
        test_dropin_logger_zero_mixed_concerns();

        std::cout << "\n=======================================" << std::endl;
        std::cout << "  All C++ Modules Tests Passed!" << std::endl;
        std::cout << "=======================================" << std::endl;
    } catch (const std::exception& e) {
        std::cerr << "\n!!! TEST FAILED: " << e.what() << std::endl;
        return 1;
    }
    return 0;
}
