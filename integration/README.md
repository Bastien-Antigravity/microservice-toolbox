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
Ensure all language environments are set up and the Go shared libraries (`libdistconf`, `libsafesocket`) are compiled:

```bash
chmod +x run_tests.sh transport_echo_test.sh
./run_tests.sh
REQUIRE_SAFESOCKET=true ./transport_echo_test.sh
```

Success is mandatory for all Pull Requests. The matrix verifies the **Mirroring Mandate** at the wire-protocol level.
