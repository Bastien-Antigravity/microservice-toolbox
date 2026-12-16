// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// C++17 polyglot serialization matrix consumer for JSON and MessagePack formats.
// Failure policy: Fail-Fast with non-zero exit code on deserialization error or payload mismatch.
//
// DATA FLOW:
// Binary stdin -> JsonSerializer / BinSerializer -> Payload field verification -> Exit status
//
// KEY PARAMETERS:
// - argv[1]: Serialization wire format ("json" or "msgpack", default "msgpack").
// -----------------------------------------------------------------------------

#include <cstdint>
#include <iostream>
#include <iterator>
#include <string>
#include <vector>

#include "../cpp/include/microservice_toolbox/serializers/BinSerializer.hpp"
#include "../cpp/include/microservice_toolbox/serializers/JsonSerializer.hpp"

// -----------------------------------------------------------------------------

int main(int argc, char* argv[]) {
    std::string format = (argc > 1) ? argv[1] : "msgpack";
    std::vector<uint8_t> raw(
        (std::istreambuf_iterator<char>(std::cin)),
        std::istreambuf_iterator<char>()
    );

    try {
        nlohmann::json decoded;
        if (format == "json") {
            microservice_toolbox::serializers::JsonSerializer s;
            decoded = s.Unmarshal(raw);
        } else {
            microservice_toolbox::serializers::BinSerializer s;
            decoded = s.Unmarshal(raw);
        }
        if (decoded.value("name", "") == "Integration" && decoded.value("value", 0) == 100) {
            std::cerr << "CPP: Success (" << format << ")\n";
            return 0;
        }
        std::cerr << "CPP: Data mismatch (" << format << "): " << decoded.dump() << "\n";
        return 1;
    } catch (const std::exception& e) {
        std::cerr << "CPP: Unmarshal error (" << format << "): " << e.what() << "\n";
        return 1;
    }
}
