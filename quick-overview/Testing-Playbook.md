---
microservice: microservice-toolbox
type: testing-playbook
status: active
language: polyglot
tags:
- '#service/microservice-toolbox'
- '#type/testing-playbook'
- '#state/active'
- '#ai/ignore'
- '#zone/3-fleet'
---
# 🧪 Testing Playbook

## Comprehensive Verification Framework
The `microservice-toolbox` is guarded by a multi-layered verification framework ensuring feature parity and stability across all supported languages.

### 1. Go Unit Testing
Ensures reference logic correctness for the core engine:
- **Framework**: `testing` (Standard Library) + `testify/assert`.
- **Command**: `cd go && go test -count=1 -v -race ./pkg/...` (or from `microservice-toolbox/` root: `go test -count=1 -v -race ./go/...`)
- **Key Focus**: Config layering, deep merging, TCP connection management, and **MsgPack/JSON round-trips**.

### 2. Python Unit Testing
Validates wrapper logic and pythonic type conversions using `pytest`:
- **Framework**: `pytest`.
- **Command**: `cd python && PYTEST_DISABLE_PLUGIN_AUTOLOAD=1 pytest` (or `pytest tests`)
- **Key Focus**: Type-hint validation, `input_args` decoupling, `ExchangeContract` extractors, `WireTap`, `version` fail-fast checks, and async connection logic.

### 3. Rust Unit Testing
Verifies memory-safe Cargo compilation and unit coverage:
- **Framework**: Native `cargo test`.
- **Command**: `cd rust && cargo test`
- **Key Focus**: Thread-safety (`Arc/Mutex`), `tokio` async task management, and `serde` compatibility.
- **On-Demand RSA**: Verified explicit decryption parity with Go and Python.

### 4. C++17 & C11 Parity Testing
Validates C++17 headers, pure C11 contract headers, and dynamic `libdistconf`/`libsafesocket`/`libnotif` FFI links via the authoritative CMake + CTest build:
- **Command (Authoritative CI route)**: `cd cpp && cmake -B build -DCMAKE_BUILD_TYPE=Release && cmake --build build --parallel && ctest --test-dir build --output-on-failure`
- **Alternative Makefile route**: `make -C cpp test && make -C cpp clean`
- **Key Focus**: All 6 test suites (`test_version`, `test_contracts_c` under `-std=c11`, `test_config`, `test_spec`, `test_modules` covering Connectivity/Lifecycle/Business/Serializers/Logger/WireTap/ConnManager, and `test_notification`).

### 5. Multi-Language Serialization & Transport Integration Matrix
This suite validates cross-language roundtrip capability across all 4 compiled/interpreted SDKs (Go ⇄ Python ⇄ Rust ⇄ C++) using JSON and MessagePack, plus live `SafeSocket` framed transport echo & WireTap `SAFESOCKET` recording when `libsafesocket` is available.

```bash
./integration/run_tests.sh
```

**Compatibility Matrix Coverage (JSON & MsgPack + Live SafeSocket Echo):**
- **Go ⇄ Python ⇄ Rust ⇄ C++** (16 ordered pairs per format = 32 serialization roundtrips)
- **Live `SafeSocket` Transport Echo (`integration/transport_echo_test.sh`)**: Go `SafeSocket` server verified against Go, Python, Rust, and C++ `ManagedConnection` clients.

## CI/CD Integration
The entire pipeline is automated via GitHub Actions (`.github/workflows/ci.yml` delegating to `Bastien-Antigravity/fleet-operation-brain/.github/workflows/master-ci.yml@develop` and `.github/workflows/release.yml`).

### CI Build Gates
- **Go**: `gofmt -l`, `go.mod` hygiene & exact Go toolchain pin check, `GOWORK=off go mod verify`, `GOWORK=off go vet ./go/...`, `GOWORK=off go build ./go/...`, `GOWORK=off go test -v -race ./go/...`.
- **Python**: `ruff check --select F811,F821 .`, editable install + full `pytest` suite.
- **Rust**: `cargo check --all-targets --locked`, `cargo test --locked --verbose`.
- **C/C++**: Authoritative CMake + CTest running all 6 C11/C++17 test suites.
- **Local Fleet Mechanical Audit**: `./fleet.sh audit --repo microservice-toolbox` enforces `validate-compliance`, `audit-dead-code` (`staticcheck`, `cargo check --all-targets`, `ruff F401/F811/F841`), `debloat-audit`, `audit-architecture` (0-removed-tests), and `audit-toolbox`.
