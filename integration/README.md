# Integration Tests: Polyglot Matrix

This directory contains the cross-language validation suite that ensures serialization parity across the Bastien-Antigravity fleet.

## Business Data Standardization

The `microservice-toolbox` enforces a unified data standard for the business logic tier, enabling seamless data flow between services written in different languages.

### Implementation Status
- **Go**: Reference implementation in `pkg/business`.
- **Python**: Parity implementation in `microservice_toolbox.business.models`.
- **Rust**: Parity implementation in `src/business/models.rs`.
- **C++**: Parity implementation in `Models.hpp`.

### Integration Matrix (`run_tests.sh` & `transport_echo_test.sh`)
The suite validates cross-language parity across three layers:
1. **Serialization Matrix (`run_tests.sh`, 32/32)**: Every ordered pair across **Go, Python, Rust, and C++17** using both **JSON** and **MessagePack** formats.
2. **YAML Environment Expansion Parity (`expansion_check`)**: Verifies identical `${VAR:default}` resolution across languages.
3. **Live `SafeSocket` & WireTap Transport Echo (`transport_echo_test.sh`, 4/4)**: Boots a live Go `SafeSocket` echo server and exercises Go, Python, Rust, and C++17 `ManagedConnection` clients (`REQUIRE_SAFESOCKET=true` or `CI=true` fails fast if `libsafesocket` is unavailable).

**Validated Models:**
- **MarketEvent**: L1/L2 Market Data envelope.
- **OHLCV**: Time-series Bar representation.
- **Signal**: Strategy generated signals.

## Running the Matrix
Ensure all 4 language toolchains are available and stage pinned CGO shared libraries (`libdistconf`, `libunilog`, `libsafesocket`) with `.stamp` verification:

```bash
make build-lib
make test-integration
# Or run directly in strict mode (zero skipped languages permitted):
CI=true STRICT_INTEGRATION=true REQUIRE_SAFESOCKET=true GOWORK=off bash ./integration/run_tests.sh
```

Success is mandatory in centralized `Fleet CI` (`Polyglot Integration Matrix` job) for Core 4-language parity across Go, Python, Rust, and C++17.
