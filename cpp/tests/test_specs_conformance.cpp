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
