// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// C++17 polyglot serialization matrix generator for JSON and MessagePack formats.
// Failure policy: Fail-Fast with non-zero exit code on serialization or stdout write failure.
//
// DATA FLOW:
// CLI format argument ("json" | "msgpack") -> JsonSerializer / BinSerializer -> Binary stdout
//
// KEY PARAMETERS:
// - argv[1]: Serialization wire format ("json" or "msgpack", default "msgpack").
// -----------------------------------------------------------------------------

#include <cstdint>
#include <iostream>
#include <string>
#include <vector>

#include "../cpp/include/microservice_toolbox/serializers/BinSerializer.hpp"
#include "../cpp/include/microservice_toolbox/serializers/JsonSerializer.hpp"

// -----------------------------------------------------------------------------

int main(int argc, char* argv[]) {
    std::string format = (argc > 1) ? argv[1] : "msgpack";
    nlohmann::json payload = {
        {"name", "Integration"},
        {"value", 100}
    };

    try {
        std::vector<uint8_t> encoded;
        if (format == "json") {
            microservice_toolbox::serializers::JsonSerializer s;
            encoded = s.Marshal(payload);
        } else {
            microservice_toolbox::serializers::BinSerializer s;
            encoded = s.Marshal(payload);
        }
        std::cout.write(reinterpret_cast<const char*>(encoded.data()), static_cast<std::streamsize>(encoded.size()));
        if (!std::cout.good()) {
            std::cerr << "CPP: Failed writing serialized bytes to stdout\n";
            return 1;
        }
        return 0;
    } catch (const std::exception& e) {
        std::cerr << "CPP: Marshal error (" << format << "): " << e.what() << "\n";
        return 1;
    }
}
