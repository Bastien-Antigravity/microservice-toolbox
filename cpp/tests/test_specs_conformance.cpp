// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Executes the shared polyglot behavioral contract specifications in specs/
// (ownership.yaml and test-vectors/*.json) against the C++17 microservice-toolbox SDK.
//
// DATA FLOW:
// ../specs/ownership.yaml + ../specs/test-vectors/*.json -> C++17 SDK calls -> Assertions
//
// KEY PARAMETERS:
// - Working directory: microservice-toolbox/cpp (CTest & Makefile standard).
// -----------------------------------------------------------------------------

#include <atomic>
#include <cassert>
#include <chrono>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <sstream>
#include <string>
#include <thread>
#include <vector>

#include "microservice_toolbox/config/AppConfig.hpp"
#include "microservice_toolbox/config/json.hpp"
#include "microservice_toolbox/conn_manager/ManagedConnection.hpp"
#include "microservice_toolbox/conn_manager/NetworkManager.hpp"
#include "microservice_toolbox/lifecycle/LifecycleManager.hpp"
#include "microservice_toolbox/wiretap/WireTap.hpp"

using namespace microservice_toolbox;

static std::string ReadFile(const std::string& path) {
    std::ifstream in(path);
    assert(in.good() && "Expected specs file to be readable");
    std::ostringstream ss;
    ss << in.rdbuf();
    return ss.str();
}

static void SetEnvVar(const char* key, const char* value) {
#ifdef _WIN32
    _putenv_s(key, value ? value : "");
#else
    if (value) {
        setenv(key, value, 1);
    } else {
        unsetenv(key);
    }
#endif
}

static void TestOwnershipMap() {
    std::string raw = ReadFile("../specs/ownership.yaml");
    assert(raw.find("schema_version: 1") != std::string::npos);
    assert(raw.find("tcp_framing_tls_handshake:") != std::string::npos);
    assert(raw.find("owner: safe-socket") != std::string::npos);
    assert(raw.find("config_resolution_live_sync:") != std::string::npos);
    assert(raw.find("owner: distributed-config") != std::string::npos);
    assert(raw.find("wiretap_telemetry:") != std::string::npos);
    assert(raw.find("lifecycle_shutdown:") != std::string::npos);
    std::cout << "[PASS] C++ specs/ownership.yaml validated" << std::endl;
}

static void TestTransportBackoffCeiling() {
    auto vec = nlohmann::json::parse(ReadFile("../specs/test-vectors/transport_retry.json"));
    auto bc = vec["backoff_ceiling_case"];
    auto nm = conn_manager::NetworkManager::New();
    nm->base_delay = std::chrono::milliseconds(bc["base_delay_ms"].get<int>());
    nm->max_delay = std::chrono::milliseconds(bc["max_delay_ms"].get<int>());
    nm->backoff = bc["multiplier"].get<double>();
    nm->jitter = bc["jitter"].get<double>();

    int max_probe = bc["max_probe_attempt"].get<int>();
    for (int attempt = 0; attempt <= max_probe; ++attempt) {
        auto d = nm->GetNextDelay(attempt);
        assert(d <= nm->max_delay);
    }

    struct MockSock : public conn_manager::ITransportSocket {
        std::function<void(const std::vector<uint8_t>&)> on_send;
        std::atomic<bool> closed{false};
        void send(const std::vector<uint8_t>& data) override {
            if (on_send) on_send(data);
        }
        std::vector<uint8_t> receive(int) override { return {}; }
        void close() override { closed.store(true); }
    };

    // retry_attempt_cases vector parity
    for (const auto& tc : vec["retry_attempt_cases"]) {
        int max_attempts = tc["max_attempts"].get<int>();
        int fail_count = tc["fail_count"].get<int>();
        int expected_attempts = tc["expected_attempts"].get<int>();
        bool expect_success = tc["expect_success"].get<bool>();

        auto attempts = std::make_shared<std::atomic<int>>(0);
        auto nm_tc = std::make_shared<conn_manager::NetworkManager>(max_attempts, 1, 2, 1000, 1.0, 0.0);
        nm_tc->WithDialer([attempts, fail_count](const conn_manager::Endpoint&) -> std::shared_ptr<conn_manager::ITransportSocket> {
            int n = attempts->fetch_add(1) + 1;
            if (n <= fail_count) {
                throw std::runtime_error("simulated dial failure");
            }
            return std::make_shared<MockSock>();
        });
        auto ep = std::make_shared<const conn_manager::Endpoint>("127.0.0.1", "1", "", "auto");
        auto mc = std::make_shared<conn_manager::ManagedConnection>(ep, nm_tc);
        bool ok = true;
        try {
            mc->Reconnect();
        } catch (const std::exception&) {
            ok = false;
        }
        assert(ok == expect_success);
        assert(attempts->load() == expected_attempts);
        mc->Close();
    }

    // Retry-write partial failure throws DeliveryUnknownError & invalidates socket
    {
        auto s1 = std::make_shared<MockSock>();
        s1->on_send = [](const std::vector<uint8_t>&) {
            throw std::runtime_error("initial 0-byte disconnect");
        };
        auto s2 = std::make_shared<MockSock>();
        s2->on_send = [](const std::vector<uint8_t>&) {
            throw conn_manager::DeliveryUnknownError("retry partial write", 5);
        };
        auto dial_n = std::make_shared<std::atomic<int>>(0);
        auto nm_du = std::make_shared<conn_manager::NetworkManager>(3, 1, 2, 1000, 1.0, 0.0);
        nm_du->WithDialer([dial_n, s1, s2](const conn_manager::Endpoint&) -> std::shared_ptr<conn_manager::ITransportSocket> {
            return dial_n->fetch_add(1) == 0 ? s1 : s2;
        });
        auto mc = nm_du->ConnectBlocking("127.0.0.1", "1", "", "auto");
        bool caught_du = false;
        try {
            mc->Send({1, 2, 3, 4, 5, 6});
        } catch (const conn_manager::DeliveryUnknownError& e) {
            caught_du = (e.bytes_written() == 5);
        }
        assert(caught_du);
        assert(s1->closed.load());
        assert(s2->closed.load());
        assert(!mc->IsConnected());
        mc->Close();
    }

    // ConnectNonBlocking MUST NOT block caller on slow initial dial (CD-6)
    {
        auto nm_nb = std::make_shared<conn_manager::NetworkManager>(1, 1, 2, 1000, 1.0, 0.0);
        nm_nb->WithDialer([](const conn_manager::Endpoint&) -> std::shared_ptr<conn_manager::ITransportSocket> {
            std::this_thread::sleep_for(std::chrono::milliseconds(250));
            throw std::runtime_error("slow blackhole");
        });
        auto start = std::chrono::steady_clock::now();
        auto mc_nb = nm_nb->ConnectNonBlocking("127.0.0.1", "1", "", "auto");
        auto elapsed_ms = std::chrono::duration_cast<std::chrono::milliseconds>(
            std::chrono::steady_clock::now() - start).count();
        assert(elapsed_ms < 100);
        mc_nb->Close();
    }

    std::cout << "[PASS] C++ specs/test-vectors/transport_retry.json validated" << std::endl;
}

static void TestConfigModes() {
    auto vec = nlohmann::json::parse(ReadFile("../specs/test-vectors/config_modes.json"));
    std::string tmp_yaml = (std::filesystem::temp_directory_path() / ("toolbox_cpp_spec_cfg_" + std::to_string(std::chrono::steady_clock::now().time_since_epoch().count()) + ".yaml")).string();
    {
        std::ofstream out(tmp_yaml);
        out << "common:\n"
            << "  name: spec-cpp-svc\n"
            << "capabilities:\n"
            << "  config_server:\n"
            << "    ip: \"127.0.0.1\"\n"
            << "    port: \"1\"\n"
            << "    protocol: \"tcp-hello\"\n"
            << "  log_server:\n"
            << "    ip: \"127.0.0.1\"\n"
            << "    port: \"19915\"\n"
            << "  spec_cpp_svc:\n"
            << "    ip: \"127.0.0.1\"\n"
            << "    port: \"19914\"\n";
    }

    SetEnvVar("CONFIG_PATH", tmp_yaml.c_str());
    for (const auto& tc : vec["mode_cases"]) {
        std::string mode = tc["config_mode"].get<std::string>();
        std::string profile = tc["profile"].get<std::string>();
        bool expect_err = tc["expect_error"].get<bool>();
        SetEnvVar("CONFIG_MODE", mode.c_str());

        bool threw = false;
        try {
            auto ac = config::LoadConfig(profile);
            auto st = ac->GetStatus();
            if (!expect_err) {
                assert(st.ready);
                assert(config::ConfigModeToString(st.mode) == tc["expected_mode"].get<std::string>());
                assert(config::RemoteSyncStateToString(st.remote_sync) == tc["expected_remote_sync"].get<std::string>());
            }
        } catch (const std::exception&) {
            threw = true;
        }
        assert(threw == expect_err);
    }
    SetEnvVar("CONFIG_MODE", nullptr);
    SetEnvVar("CONFIG_PATH", nullptr);
    std::remove(tmp_yaml.c_str());
    std::cout << "[PASS] C++ specs/test-vectors/config_modes.json validated" << std::endl;
}

static void TestWireTapVectors() {
    auto vec = nlohmann::json::parse(ReadFile("../specs/test-vectors/wiretap_aggregation.json"));
    wiretap::Reset();
    wiretap::SetEnabled(true);
    wiretap::SetReporterTTL(std::chrono::seconds(15));

    const auto& mc = vec["multi_instance_case"];
    std::string svc_id = mc["service_id"].get<std::string>();
    std::string target = mc["target"].get<std::string>();
    std::string protocol = mc["protocol"].get<std::string>();
    std::string framing = mc["framing"].get<std::string>();

    for (const auto& inst : mc["instances"]) {
        wiretap::IngestPayload p;
        p.reporter = svc_id;
        p.service_id = svc_id;
        p.instance_id = inst["instance_id"].get<std::string>();
        p.timestamp = "2026-12-17T00:00:00Z";
        p.enabled = true;
        wiretap::EdgeReport e;
        e.source = svc_id;
        e.target = target;
        e.protocol = protocol;
        e.framing = framing;
        e.active_conns = inst["active_conns"].get<int64_t>();
        e.total_frames = inst["total_frames"].get<uint64_t>();
        e.total_bytes = inst["total_bytes"].get<uint64_t>();
        e.total_errors = inst["total_errors"].get<uint64_t>();
        p.edges.push_back(e);
        wiretap::MergeRemotePayload(p);
    }

    auto snap = wiretap::Snapshot();
    assert(snap.size() == 1);
    assert(snap[0].active_conns == mc["expected_initial"]["active_conns"].get<int64_t>());
    assert(snap[0].total_frames == mc["expected_initial"]["total_frames"].get<uint64_t>());
    assert(snap[0].total_bytes == mc["expected_initial"]["total_bytes"].get<uint64_t>());
    assert(snap[0].total_errors == mc["expected_initial"]["total_errors"].get<uint64_t>());

    const auto& ru = mc["restart_update"];
    wiretap::IngestPayload p_restart;
    p_restart.reporter = svc_id;
    p_restart.service_id = svc_id;
    p_restart.instance_id = ru["instance_id"].get<std::string>();
    p_restart.timestamp = "2026-12-17T00:00:05Z";
    p_restart.enabled = true;
    wiretap::EdgeReport er;
    er.source = svc_id;
    er.target = target;
    er.protocol = protocol;
    er.framing = framing;
    er.active_conns = ru["active_conns"].get<int64_t>();
    er.total_frames = ru["total_frames"].get<uint64_t>();
    er.total_bytes = ru["total_bytes"].get<uint64_t>();
    er.total_errors = ru["total_errors"].get<uint64_t>();
    p_restart.edges.push_back(er);
    wiretap::MergeRemotePayload(p_restart);

    auto snap2 = wiretap::Snapshot();
    assert(snap2[0].active_conns == mc["expected_after_restart"]["active_conns"].get<int64_t>());
    assert(snap2[0].total_frames == mc["expected_after_restart"]["total_frames"].get<uint64_t>());

    wiretap::Reset();
    int insert_count = vec["max_reporters_case"]["insert_count"].get<int>();
    size_t max_retained = vec["max_reporters_case"]["expected_max_retained"].get<size_t>();
    for (int i = 0; i < insert_count; ++i) {
        wiretap::IngestPayload p;
        p.reporter = "worker_pool";
        p.service_id = "worker_pool";
        p.instance_id = "worker_pool@host:" + std::to_string(i) + ":nonce";
        p.enabled = true;
        wiretap::EdgeReport e;
        e.source = "src_" + std::to_string(i);
        e.target = "db";
        e.protocol = "TCP";
        e.active_conns = 1;
        e.total_frames = 1;
        p.edges.push_back(e);
        wiretap::MergeRemotePayload(p);
    }
    assert(wiretap::Snapshot().size() <= max_retained);

    // JSON quoted key redaction & out-of-order seq protection
    std::string json_redacted = wiretap::SanitizePayloadSummary(R"({"password":"topsecret","api_key":"sk_999","user":"alice"})");
    assert(json_redacted.find("topsecret") == std::string::npos);
    assert(json_redacted.find("sk_999") == std::string::npos);
    assert(json_redacted.find("\"user\":\"alice\"") != std::string::npos);

    wiretap::Reset();
    wiretap::IngestPayload p_new;
    p_new.reporter = "worker_ord";
    p_new.service_id = "worker_ord";
    p_new.instance_id = "worker_ord@host:1:aaa";
    p_new.seq = 10;
    p_new.timestamp = "2026-12-30T12:00:10Z";
    p_new.enabled = true;
    wiretap::EdgeReport e_new;
    e_new.source = "worker_ord";
    e_new.target = "db";
    e_new.protocol = "TCP";
    e_new.active_conns = 2;
    e_new.total_frames = 100;
    p_new.edges.push_back(e_new);
    wiretap::MergeRemotePayload(p_new);

    wiretap::IngestPayload p_old = p_new;
    p_old.seq = 5;
    p_old.timestamp = "2026-12-30T12:00:05Z";
    p_old.edges[0].active_conns = 99;
    p_old.edges[0].total_frames = 1;
    wiretap::MergeRemotePayload(p_old);

    auto ord_snap = wiretap::Snapshot();
    assert(ord_snap.size() == 1);
    assert(ord_snap[0].total_frames == 100);
    assert(ord_snap[0].active_conns == 2);

    // Bounded startup discovery window auto-closes to configuredEnabled=false
    wiretap::ShutdownReporter();
    wiretap::SetWebHubURL("");
    std::string tmp_wt = (std::filesystem::temp_directory_path() / ("toolbox_cpp_wt_" + std::to_string(std::chrono::steady_clock::now().time_since_epoch().count()) + ".yaml")).string();
    {
        std::ofstream out(tmp_wt);
        out << "common:\n  name: demo_svc\n"
            << "capabilities:\n  demo_svc:\n    ip: \"127.0.0.1\"\n    port: \"19918\"\n"
            << "local:\n  wiretap_enabled: \"false\"\n  wiretap_startup_window_ms: \"80\"\n";
    }
    SetEnvVar("CONFIG_PATH", tmp_wt.c_str());
    auto wt_ac = config::LoadConfig("standalone");
    SetEnvVar("CONFIG_PATH", nullptr);
    std::remove(tmp_wt.c_str());

    wiretap::ConfigureFromConfig("web_interface", *wt_ac);
    assert(!wiretap::IsEnabled());

    wiretap::ConfigureFromConfig("demo_svc", *wt_ac);
    assert(wiretap::IsEnabled());
    auto wt_deadline = std::chrono::steady_clock::now() + std::chrono::seconds(1);
    while (std::chrono::steady_clock::now() < wt_deadline && wiretap::IsEnabled()) {
        std::this_thread::sleep_for(std::chrono::milliseconds(15));
    }
    assert(!wiretap::IsEnabled());
    wiretap::ShutdownReporter();
    wiretap::SetEnabled(false);
    wiretap::Reset();
    std::cout << "[PASS] C++ specs/test-vectors/wiretap_aggregation.json validated" << std::endl;
}

static void TestLifecycleVectors() {
    auto vec = nlohmann::json::parse(ReadFile("../specs/test-vectors/lifecycle_shutdown.json"));
    auto lm = lifecycle::NewManager();
    std::vector<std::string> order;
    for (const auto& item : vec["lifo_order_case"]["register_order"]) {
        std::string name = item.get<std::string>();
        bool ok = lm->Register(name, [&order, name]() { order.push_back(name); });
        assert(ok);
    }
    lm->ExecuteCleanups();
    lm->ExecuteCleanups();
    std::vector<std::string> expected = vec["lifo_order_case"]["expected_execution_order"].get<std::vector<std::string>>();
    assert(order == expected);
    assert(!lm->Register("late", []() {}));

    const auto& tc = vec["cooperative_timeout_case"];
    auto lm_to = lifecycle::NewManager();
    lm_to->SetHookTimeoutMs(tc["hook_timeout_ms"].get<int64_t>());
    std::atomic<bool> cancel_seen{false};
    std::atomic<bool> next_ran{false};

    lm_to->Register("subsequent", [&next_ran]() { next_ran.store(true); });
    int sleep_ms = tc["blocking_hook_sleep_ms"].get<int>();
    lm_to->RegisterWithCancel("blocking", [&cancel_seen, sleep_ms](const lifecycle::CancelToken& tok) {
        auto deadline = std::chrono::steady_clock::now() + std::chrono::milliseconds(sleep_ms);
        while (std::chrono::steady_clock::now() < deadline) {
            if (tok->load(std::memory_order_acquire)) {
                cancel_seen.store(true, std::memory_order_release);
                return;
            }
            std::this_thread::sleep_for(std::chrono::milliseconds(5));
        }
    });
    lm_to->ExecuteCleanups();
    std::this_thread::sleep_for(std::chrono::milliseconds(50));
    assert(cancel_seen.load() == tc["expect_cancel_signaled"].get<bool>());
    assert(next_ran.load() == tc["expect_subsequent_hook_executed"].get<bool>());

    // Concurrent ExecuteCleanups barrier: second caller waits until leader finishes hooks
    auto lm_conc = lifecycle::NewManager();
    lm_conc->SetHookTimeoutMs(500);
    std::atomic<bool> slow_started{false};
    std::atomic<bool> slow_finished{false};
    lm_conc->Register("slow", [&slow_started, &slow_finished]() {
        slow_started.store(true, std::memory_order_release);
        std::this_thread::sleep_for(std::chrono::milliseconds(60));
        slow_finished.store(true, std::memory_order_release);
    });
    std::thread t1([&lm_conc]() { lm_conc->ExecuteCleanups(); });
    while (!slow_started.load(std::memory_order_acquire)) {
        std::this_thread::sleep_for(std::chrono::milliseconds(2));
    }
    lm_conc->ExecuteCleanups();
    assert(slow_finished.load(std::memory_order_acquire));
    t1.join();

    std::cout << "[PASS] C++ specs/test-vectors/lifecycle_shutdown.json validated" << std::endl;
}

int main() {
    TestOwnershipMap();
    TestTransportBackoffCeiling();
    TestConfigModes();
    TestWireTapVectors();
    TestLifecycleVectors();
    std::cout << "ALL C++ SPECS CONFORMANCE VECTORS PASSED!" << std::endl;
    return 0;
}
