// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// C++17 ManagedConnection SafeSocket echo probe verifying dynamic libsafesocket
// wire interoperability, full-duplex Send/Receive/Close, and WireTap SAFESOCKET telemetry.
// Failure policy: Fail-Fast with non-zero exit status on wire or telemetry mismatch.
//
// DATA FLOW:
// CLI port -> NetworkManager::ConnectWithRetry -> Send -> Receive -> Close -> Assert WireTap Snapshot
//
// KEY PARAMETERS:
// - argv[1]: Loopback TCP port of the Go SafeSocket echo server.
// -----------------------------------------------------------------------------

#include <cstdint>
#include <iostream>
#include <memory>
#include <string>
#include <vector>

#include "../cpp/include/microservice_toolbox/conn_manager/ManagedConnection.hpp"
#include "../cpp/include/microservice_toolbox/wiretap/WireTap.hpp"

// -----------------------------------------------------------------------------

int main(int argc, char* argv[]) {
    if (argc < 2) {
        std::cerr << "usage: cpp_echo <port>\n";
        return 1;
    }
    const std::string port = argv[1];

    using namespace microservice_toolbox;
    wiretap::Reset();
    wiretap::SetEnabled(true);
    wiretap::SetLocalService("cpp-echo-probe");

    try {
        auto nm = std::make_shared<conn_manager::NetworkManager>(2, 25, 100, 2000, 1.5, 0.0, nullptr);
        auto mc = nm->ConnectBlocking("127.0.0.1", port, "127.0.0.1", "tcp-hello");
        const std::string msg = "hello-from-cpp";
        std::vector<uint8_t> payload(msg.begin(), msg.end());
        mc->Send(payload);

        std::vector<uint8_t> replyBytes = mc->Receive(4096);
        std::string reply(replyBytes.begin(), replyBytes.end());
        if (reply != "ECHO:hello-from-cpp") {
            std::cerr << "CPP echo mismatch: " << reply << "\n";
            return 1;
        }
        mc->Close();

        auto snap = wiretap::Snapshot();
        bool found = false;
        for (const auto& e : snap) {
            if (e.protocol == "SAFESOCKET" && e.total_frames >= 2 && e.active_conns == 0) {
                found = true;
                break;
            }
        }
        if (!found) {
            std::cerr << "CPP WireTap missing closed SAFESOCKET edge\n";
            return 1;
        }
        std::cerr << "CPP: SafeSocket echo & WireTap OK\n";
        return 0;
    } catch (const std::exception& e) {
        std::cerr << "CPP echo exception: " << e.what() << "\n";
        return 1;
    }
}
