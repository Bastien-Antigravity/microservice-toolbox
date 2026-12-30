---
microservice: microservice-toolbox
type: testing-playbook
status: active
language: polyglot
tags:
- '#service/microservice-toolbox'
- '#type/testing-playbook'
- '#state/active'
- '#zone/3-fleet'
---

# Testing Guide: `microservice-toolbox`

`microservice-toolbox` follows the ecosystem's strict **2-Zone Test Isolation** model:
- **Zone 1 (Single-Repo Standalone CI Safe)**: Every Go, Python, Rust, and C/C++ unit & conformance test inside this repository runs without sibling checkouts, `standalone.yaml` symlinks, or host private keys (using ephemeral temp configs and `openssl` fallback cert generation).
- **Zone 2 (Cross-Repo & Live-Fleet Scenarios)**: Cross-repository logger drop-in parity, anti-recursion network sink validation, and live daemon orchestration live in `sandbox-testing/02-Scenarios/`.

---

## 1. Zone-1 Unit, Conformance & Benchmark Suites

### All Languages (Root Makefile)
```bash
make test
```

### Go (Reference SDK — 15 Packages + `-race` + Benchmarks)
```bash
GOWORK=off go vet ./go/...
GOWORK=off go test -race -count=1 ./go/...

# Reproducible hot-path benchmarks (config, serialization, conn_manager, wiretap)
GOWORK=off go test -bench=. -benchmem -run=^$ ./go/pkg/config ./go/pkg/serializers ./go/pkg/conn_manager ./go/pkg/wiretap
```

### Python (Isolated `.venv` — `pytest` + `ruff`)
```bash
make setup
./.venv/bin/ruff check --select F401,F811,F821,F841 python/
./.venv/bin/python -m pytest -v python/tests
```
Covers 2-stage `.venv` bootstrap idempotency (`test_bootstrap_workspace.py`), config hierarchy & C ABI v1 `libdistconf` verification, `NoOpLogger` singleton, `UniLog` caller-frame parity (`sys._getframe(3)` without wrapper frames), and drop-in logger zero-mixed-concern isolation (`test_ensure_safe_logger.py`), `conn_manager` (`SafeSocket_SendEx` 3-state outcomes, `LOGON`/`LOGOUT`, 30s reconnect throttling), `teleremote` (local endpoint identity, mTLS + `x-tele-auth`, ephemeral port assignment), `wiretap` (default-off, bounded startup window, monotonic `seq`, ASCII fast-path redaction, multi-instance aggregation), `spec`/`contracts`, `lifecycle`, `version`, and `specs/test-vectors/*.json`.

### Rust (`cargo test --locked`)
```bash
# Default lean feature set (core + observability)
cargo test --manifest-path rust/Cargo.toml --locked

# Full feature set (transport, messaging, business, teleremote, notification)
cargo test --manifest-path rust/Cargo.toml --features full --locked

# Optional libunilog FFI integration (requires staged ~/.bastien/lib/libunilog.*)
RUSTFLAGS="-L $HOME/.bastien/lib" cargo test --manifest-path rust/Cargo.toml --features full,unilog --locked
```
Verifies `#[track_caller]` caller propagation across `Arc<dyn Logger>`, C ABI v1 `libdistconf` & `libsafesocket` bindings (`SafeSocket_ReceiveAlloc`), `ConfigMode`, `WireTap` default-off & fast-path redaction, `ConnectionMode::Indefinite`/`Blocking`, `LocalTLSConfig`, and `specs/test-vectors/*.json`.

### C11 & C++17 (Authoritative CMake + CTest — 7/7 Targets)
```bash
cmake -S cpp -B cpp/build -DCMAKE_BUILD_TYPE=Release
cmake --build cpp/build --parallel
ctest --test-dir cpp/build --output-on-failure
rm -rf cpp/build
```
Executes all 7 targets:
1. `test_version` (`VERSION.txt`-only resolution)
2. `test_contracts_c` (pure `-std=c11` `contracts.h`)
3. `test_config` (`AppConfig`, `ConfigMode`, `LocalTLSConfig`, `Lookup`)
4. `test_spec` (`ServiceSpec`, `ExchangeContract` extractors)
5. `test_modules` (`Resolver`, `LifecycleManager`, `Business`, `Serializers`, `SourceLocation` + `UniLogAdapter`, `WireTap` default-off + fast-path, `MissionTrace`, `ManagedConnection`)
6. `test_notification` (`NotificationClient` persistent worker thread + `libnotif` C ABI)
7. `test_specs_conformance` (`specs/test-vectors/*.json`)

---

## 2. Polyglot Integration Matrices (`integration/`)

Requires pinned native FFI libraries in `~/.bastien/lib` verified by `.stamp` (`make build-lib`, aligned with `fleet-ffi.lock` and Go toolchain version):
```bash
# Runs all 3 phases strictly across Go, Python, Rust, and C++17 (also enforced in centralized Fleet CI):
#   Phase 1: 32/32 JSON & MessagePack serialization matrix
#   Phase 2: 4/4 YAML ${VAR:default} expansion parity (integration/run_expansion_test.sh)
#   Phase 3: 4/4 live SafeSocket framed TCP echo + WireTap telemetry (integration/transport_echo_test.sh)
make test-integration

# Equivalent direct invocation:
CI=true STRICT_INTEGRATION=true REQUIRE_SAFESOCKET=true GOWORK=off bash ./integration/run_tests.sh
```

> **Platform Validation Boundary**: Full 4-language + native FFI verification runs across Linux (`ubuntu-latest`), macOS (`macos-latest`), and Windows (`windows-latest`, building static-runtime MinGW CGO `.dll`s and running Go, Python `[all,ecosystem]`, Rust default+`full`, and MinGW C11/C++17 CTest `7/7` in `.github/workflows/release.yml`).

---

## 3. Zone-2 Cross-Repository Scenarios (`sandbox-testing`)

Executed from the workspace root:
```bash
go test -race -count=1 ./sandbox-testing/02-Scenarios/go -run "TestMicroserviceToolboxLoggerDropIn|TestSafeSocketLoggerDropIn|TestDistributedConfigLoggerDropIn|TestEcosystemToolingParity"
```
`TestMicroserviceToolboxLoggerDropIn_*` proves:
1. Compile-time bidirectional satisfaction across `flexible-logger`, `universal-logger`, `safe-socket`, `distributed-config`, and `microservice-toolbox` with zero adapters.
2. Direct `flexible-logger` `*engine.LogEngine` injection across `AppConfig`, `conn_manager`, `lifecycle`, `notification`, `wiretap`, `network.GRPCServer`, `teleremote`, and `spec.PublishSync` records real caller `Filename`/`LineNumber`/`FunctionName` (zero logger-shim frames), verifies throttled reconnects, and survives teardown of every toolbox module.
3. Streaming Cap'n Proto logs over `conn_manager` / `safe-socket` while exchanging 100 application frames + 100 hot-path config reads produces zero deadlock and zero recursive log amplification (`< 40` total frames).
4. Companion Zone-1 drop-in logger zero-mixed-concern tests enforce the same non-owning + caller-location invariants in Python (`test_ensure_safe_logger.py`), Rust (`test_specs_conformance.rs`), and C++17 (`test_modules.cpp`).

---

## 4. Mechanical Compliance & Anti-Regression Gate

```bash
./fleet.sh audit --repo microservice-toolbox
```
Runs `validate-compliance` (including `TOOLBOX_ENV_OR_FALLBACK_LEAK`), `audit-dead-code` (`staticcheck`, `cargo check --all-targets`, `ruff`), `debloat-audit`, `audit-architecture`, and `audit-toolbox`.
