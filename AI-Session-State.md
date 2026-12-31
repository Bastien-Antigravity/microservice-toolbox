---
microservice: microservice-toolbox
type: session-state
status: active
tags:
- '#service/microservice-toolbox'
- '#type/session-state'
- '#state/active'
- '#zone/3-fleet'
---

# AI Session State: microservice-toolbox

Mission-ID: MISSION-AUTONOMOUS-001
Trace-ID: TRACE-AUTONOMOUS-001
Status: Active / Ready

## Session Progress (2026-10-17)
- **Role**: pythonspecialist
- **Scope**: `python/microservice_toolbox`
- **Accomplishments**:
  1. Formatted all Python modules to Style B (Granular Bastien Pattern): combined imports on single lines, minimal imports, camelCase aliasing, no unused symbols.
  2. Fixed lock release/acquire anti-pattern in `ManagedConnection.write()` and `reconnect()` (`conn_manager/connection.py`), eliminating the risk of `RuntimeError: cannot release un-acquired lock`.
  3. Replaced raw `print()` statements with standard ecosystem `Logger`.
  4. Modernized `ISerializer` -> `Serializer` and completely removed legacy `ISerializer` alias; confirmed 0 occurrences in ecosystem code.
  5. Eliminated all remaining blanket imports (`import os`, `import sys`, `import nats`, `import ssl`, `import grpc`, `import asyncio`, `import re`, `import json`, `import threading`, `import fcntl`, `import msvcrt`, `import ctypes`) in favor of granular Style B camelCase imports across the entire package.
  6. Cleaned up redundant self-aliasing (`as x`) in `utils/__init__.py` and exported proper `__all__`.
  7. Added `new_notification_client` to root `microservice_toolbox/__init__.py` `__all__`.
  8. Standardized section dividers to 95 dashes (`# -----------------------------------------------------------------------------------------------`).
  9. Implemented Go parity for `TeleClient.send_telemetry()` and recursive menu JSON generation in `teleremote/client.py`.
  10. Rebuilt CGO `libunilog` shared library and verified FFI bindings in `lib_loader.py`.
  11. Verified clean linting with `ruff check` (0 errors) and 100% test pass rate with `pytest` (50/50 passing) and `go test` (all passing).

## Session Progress (2026-11-01)
- **Roles**: gospecialist, pythonspecialist, rustspecialist, cppspecialist
- **Scope**: `microservice-toolbox/*/spec/*` (Go, Python, Rust, C++)
- **Accomplishments**:
  1. Go Specialist Parity (`go/pkg/spec/spec.go`, `spec_test.go`):
     - Complete elimination of default values and dummy fallbacks (no hardcoded layer, category, doc_link, description, icon).
     - Strict synchronous Fail-Fast validation on `Name`, `Tag`, `Layer`, `Category`, `Description`, `DocLink`, `Protocol`, `Framing`.
     - Strict endpoint validation: fails immediately if capability has no listen, rest, or grpc endpoint.
     - Synchronous validation of `web_interface` reachability before launching background retry loop.
     - Test verification: 100% pass (`go test -v -count=1 ./go/pkg/spec`).
  2. Python Specialist Parity (`python/microservice_toolbox/spec.py`, `python/tests/test_spec.py`):
     - Formatted with Shebang, Triple-Block docstring, granular aliased imports (`jsonDumps`, `sockGetHostname`, `thThread`, `timeSleep`, `urlRequest`, `urlOpen`, etc.), 95-dash section dividers.
     - Complete elimination of default fallbacks; strict Fail-Fast raises `ValueError` on missing required metadata.
     - Strict endpoint resolution; raises `RuntimeError` if no endpoints or web_interface cannot be resolved.
     - Test verification: 60/60 tests passing (`pytest python/`).
  3. Rust Safety Specialist Parity (`rust/src/spec.rs`, `rust/tests/test_spec.rs`):
     - Module-level `//!` Triple-Block doc comments with exactly one empty line before `use` statements.
     - Exactly 95-dash dividers (`//-----------------------------------------------------------------------------------------------`).
     - Strict Fail-Fast validation returning `Result<(), Box<dyn Error>>` without unwraps.
     - Test verification: 48/48 cargo tests passing (`cargo test`).
  4. C++ Low-Latency Specialist Parity (`cpp/include/microservice_toolbox/spec/spec.hpp`, `cpp/tests/test_spec.cpp`):
     - Standard Triple-Block header (`/* ... */`) immediately following include guards.
     - Exactly 77-dash horizontal dividers (`// -----------------------------------------------------------------------------`).
     - Intent-first Doxygen comments (`/** ... */`).
     - Strict Fail-Fast validation throwing `std::invalid_argument` and `std::runtime_error`.
     - Test verification: 5/5 test suites passing (`make clean && make test`).
  5. Ecosystem Microservices & Web-Interface Alignment:
     - Updated callers (`config-server`, `notif-server`, `watchdog-agent`, `tele-remote`, `08-Squad-Agent`, `09-RAG-Engine`) to supply explicit domain metadata.
     - Removed hardcoded `parseMCPPort`, fake fallbacks (`127.0.0.1:5000`, `host == "" -> 127.0.0.1`), and static capability synthesis from `web-interface/src/router/dynamic.go`. Microservices now dynamically supply their own metadata via OpenMFE.
     - Test verification: `web-interface` tests passing 100% (`make test`).

## Session Progress (2026-11-02)
- **Roles**: architect, gospecialist, pythonspecialist, rustspecialist, cppspecialist
- **Scope**: `go/pkg/spec/spec.go`, `python/microservice_toolbox/spec.py`, `rust/src/spec.rs`, `cpp/include/microservice_toolbox/spec/spec.hpp`
- **Accomplishments**:
  1. Polyglot Spec Dynamic Re-Registration & 30s Heartbeat Engine:
     - **Go Specialist (`go/pkg/spec/spec.go`)**: Background retry loop maintains periodic 30-second re-registration heartbeats with `web-interface`, honoring context cancellation on service shutdown.
     - **Python Specialist (`python/microservice_toolbox/spec.py`)**: Upgraded `_background_publisher` to build and validate the spec payload once, handle exponential backoff on connection retries, and heartbeat every 30s with non-blocking `stop_event` cancellation.
     - **Rust Safety Specialist (`rust/src/spec.rs`)**: Updated `publish_service_spec` and `publish_with_lifecycle` to loop every 30s after HTTP 200/201, auto-recovering spec state upon `web-interface` restart.
     - **C++ Low-Latency Specialist (`cpp/include/microservice_toolbox/spec/spec.hpp`)**: Implemented non-blocking detached `std::thread` worker in `Publish` and `PublishWithLifecycle` maintaining 30-second heartbeats with atomic stop flag integration.
  2. Multi-Language Test Verification:
     - Go unit tests: 100% pass (`go test -v ./go/pkg/spec/...`).
     - Python unit tests: 61/61 tests passing (`pytest -v`).
     - Rust unit tests: 48/48 cargo tests passing (`cargo test`).
     - C++ unit tests: 5/5 test suites passing (`make test`).

## Wave 4: Shared Polyglot SDK SoC Decomposition (2026-12-06)
- **Roles**: architect, gospecialist, pythonspecialist, rustspecialist
- **Scope**: `go/pkg/{config,wiretap,teleremote}`, `python/microservice_toolbox/{spec*,config/*}`, `rust/src/{config,wiretap,teleremote,spec}`
- **Accomplishments** (100% frozen public imports, zero removed tests):
  1. **Go SDK**: Extracted `go/pkg/config/accessors.go` from `loader.go` (-330L), `go/pkg/wiretap/{models,snapshot}.go` from `wiretap.go` (-402L), and `go/pkg/teleremote/menu.go` from `client.go` (-154L).
  2. **Python SDK**: Extracted `python/microservice_toolbox/{spec_models,spec_builder}.py` from `spec.py` (-531L) and `python/microservice_toolbox/config/yaml_helpers.py` from `config/loader.py` (-76L) while preserving `spec.publish` and `config.loader.lib` patch targets.
  3. **Rust SDK**: Extracted `rust/src/config/tls_and_ports.rs`, `rust/src/wiretap/models.rs`, `rust/src/teleremote/menu.rs`, and decomposed `rust/src/spec.rs` (1,002L) into `rust/src/spec/{models,contracts_extract,builder,publisher,mod}.rs` with flat `pub use` re-exports.
  4. **Rust `test_messaging.rs` Fix**: Added missing `NatsConfig` fields (`disable_reconnect`, `ping_interval_secs`, `ping_max`) in `rust/tests/test_messaging.rs`; full `cargo test` now passes **72/72** across unit tests and all 8 integration suites (`validate-compliance` `ALL CLEAR`).

## Hybrid Security Phase 2: Polyglot Split Bind/Advertise Discovery & Scoped RSA Decryption (2026-12-06)
- **Go (`go/pkg/config/accessors.go`, `loader_test.go`)**: Updated `AppConfig.DecryptSecret` to pass `ac.Common.Name` into `distributed_config.DecryptForService`, ensuring multi-service in-process callers resolve their own `<service>.pem`, and added `TestAppConfig_ScopedSecretDecryptionAndSplitAdvertiseHost`.
- **Python (`python/microservice_toolbox/config/loader.py`, `tests/test_config.py`)**: Added scoped `<BASTIEN_PUBLIC_KEYS_DIR>/<slug>.pub` lookup plus `bind_*` (own) vs `advertise_*` (peer) resolution across `_get_addr` and `get_capability` (`98/98` pytest passing).
- **Rust (`rust/src/config/loader.rs`)**: Mirrored scoped public key discovery and `bind_*` vs `advertise_*` resolution in `get_addr` and native `get_capability` (`73/73` cargo test passing).
- **Verification**: `go test -race ./...` (14/14 pkgs), `pytest -q tests` (98/98), `cargo test` (73/73), and `validate-compliance --strict-imports --strict-lean` ALL CLEAR; 0 removed tests.




---

## 2026-12-06 — Hybrid Distributed Security Phase 3 (`conn_manager` TLS & `spec` M2M Auth)
- Wired `AppConfig.GetLocalTLSConfig` + `local.tls.mode` into `go/pkg/conn_manager/manager.go` (`EstablishConnection`).
- Added optional `Authorization: Bearer <m2m_token>` support across Go (`go/pkg/spec/spec.go`), Python (`python/microservice_toolbox/spec.py`), and Rust (`rust/src/spec/publisher.rs`) OpenMFE spec publishers.
- Verified Go (`go test -race ./...`), Python (`98/98 PASS`), Rust (`73/73 PASS`), and `validate-compliance microservice-toolbox --strict-imports --strict-lean` (`ALL CLEAR`, 0 removed tests).

- **2026-12-07 (Phase 4 Data-Plane Security)**: Added polyglot NATS auto-mTLS AppConfig resolvers (`ResolveNatsConfig` in Go `pkg/messaging` and `build_nats_config_from_app_config` in Python `microservice_toolbox.messaging`) merging `local.<svc>.tls` / `local.tls` while keeping `127.0.0.1` native dev plaintext and auto-enabling mTLS on Docker/remote hosts, with fail-fast missing-cert checks and unit tests.

- **2026-12-07 (Dead-Code Pruning)**: Removed unused unexported `(*Resolver).getPrimaryInterfaceIP()` wrapper in `go/pkg/connectivity/resolver.go` (`staticcheck U1000` clean).

- **2026-12-09 (Standalone CI Isolation & Commit-Pinned FFI/Python Locks)**: Added `fleet-ffi.lock` with exact 40-char library SHAs, updated `Makefile` `build-lib` to fetch pinned SHAs instead of `-b develop`, pinned `python/pyproject.toml` ecosystem Git URLs to exact 40-char SHAs, replaced sibling `../../distributed-config/bin/config-tool` calls with self-contained ephemeral X.509 v3 `openssl` cert generation in `python/tests/test_teleremote.py` and `rust/tests/test_teleremote.rs`, and added isolated `CONFIG_PATH` fixture to `python/tests/test_version.py`.

- **2026-12-09 (CI Hotfix — C++ Self-Contained `libdistconf.h` & Isolated `test_spec.cpp`)**: Updated bundled `cpp/include/microservice_toolbox/config/libdistconf.h` with the self-contained generated header (0 `../../src/cgo_bridge/helpers.h` includes), hardened `Makefile` `ensure_lib` to rebuild stale cached `.h` files, and isolated `cpp/tests/test_spec.cpp` with self-contained `/tmp` YAML fixtures (`CONFIG_PATH`) so all 4/4 CTest targets (`test_version`, `test_contracts_c`, `test_config`, `test_spec`) pass in single-repo CI.

- **2026-12-14 (Fail-Fast `NewE`, Deduplicated `ValidateUniquePorts` & Offline CLI Override Parity)**:
  - Migrated `go/pkg/config/loader.go` to `distributed_config.NewE()`, added explicit `SetLocalOnly()` fallback in `applyCLIOverrides` / `applyCLIGRPCOverrides` when offline cloud boot rejects remote `Set()`, and deduplicated `AppConfig.ValidateUniquePorts()` (`go/pkg/config/accessors.go`) to delegate directly to `distributed-config`'s canonical `core.Config.ValidateUniquePorts()`.
  - Isolated `go/pkg/config/loader_test.go` (`127.0.0.2:19306` / `19020`, removing 4 silent `t.Skip` guards), `cpp/tests/test_spec.cpp`, and `python/tests/test_config.py` (`monkeypatch.chdir(tmp_path)`).
  - Verified: Go (`go test -race ./go/...`), Python (`101/101`), Rust (`cargo test`), C++ (`make test`), and `validate-compliance --strict-imports --strict-lean` (`ALL CLEAR`).


---

## 2026-12-14 (UTC) — Code-vs-Documentation Parity & Zero-Overclaim Alignment (Mission: `CODE-DOC-PARITY-2026-12-14`)
- **Role**: `DocMaintainer` / `Sentinel` / `FleetCommander`
- **Summary**: Aligned `README.md`, `AGENTS.md`, and `quick-overview/Features-Behavior.md` with actual implementation truth:
  - Removed the `"100% lock-free ... Arc<RwLock<...>>"` overclaim in `conn_manager` documentation (accurately separating lock-free atomic loads in Go/C++, GIL-atomic reads in Python, and `Arc<RwLock<...>>` read locks in Rust).
  - Updated `README.md` to reflect `distributed_config.NewE`, `(IP, Port)` uniqueness validation across Go/Python/Rust/C++, C++ `UnmarshalLocal` support (VBA `GetLocal`), and C++ CI coverage under `master-ci.yml@develop`.


---

## 2026-12-16 (UTC) — 6-Phase Polyglot SDK Audit Parity & Operational Hardening (Mission: `TOOLBOX-AUDIT-2026-12-16`)
- **Role**: `Architect` / `GoSystemsSpecialist` / `PythonIntegrationSpecialist` / `RustSafetySpecialist` / `CPPLowLatencySpecialist` / `FleetCommander`
- **Summary**:
  1. **Unified `SafeSocket` Transport & Full-Duplex `conn_manager`**: Added Go `ManagedConnection.Receive()`, migrated Rust `conn_manager` default from raw `TcpStream` to dynamic `libsafesocket` FFI (`rust/src/conn_manager/safesock_ffi.rs`, opt-in `.with_raw_tcp()`), replaced C++ relative header coupling with `dlopen` `SafeSocketBridge.hpp` and split `send_mutex_`/`recv_mutex_`/`dial_mutex_`/`socket_state_mutex_`, added Rust/Python partial-write non-replay guards, standardized `max_retries = -1` / `i < max_retries` bounds, propagated `LocalTLSConfig` + `tls.mode` across all 4 SDKs, and emitted `SAFESOCKET` WireTap telemetry across Go/Python/Rust/C++.
  2. **Cold-Path Fail-Fast Config & Port Validation**: Added Go `ParseCLIArgsE` and fail-fast explicit config overrides (`CONFIG_PATH`/`SHARED_CONFIG_PATH`/`--conf`); enforced mandatory `libdistconf` in `production`/`staging`, atomic `sync_from_bridge` (removing deleted remote keys while preserving `local`), and strict `1..65535` integer port validation across Python, Rust, and C++.
  3. **Lifecycle Parity**: Added Go `RegisterContext` / `ExecuteCleanupsWithContext`, standardized `10s` per-hook timeouts across Python/Rust/C++, and eliminated pre-wait shutdown signal races in Rust (`AtomicBool` latch + pinned `notified()`) and C++ (post-wakeup `exchange(false)`).
  4. **WireTap Hardening**: Implemented per-reporter `MergeRemotePayload` + `DefaultReporterTTL = 15s` (multi-reporter summation, restart resets, `active_conns == 0`), cardinality bounds (`MaxEdges = 512`, `MaxChannelsPerEdge = 128` + `_overflow`), UTF-8 256-byte cap, expanded `Bearer`/credential redaction, HTTPS no-downgrade guards, M2M `Authorization`/`X-Bastien-Service` headers, and updated `README.md`.
  5. **Contracts, CMake CTest, CI & 4-Language Integration Matrix**: Added `EnvelopeOptions` (`reliable`/`exhaustive`), Go `ExtractProtoDescriptorOperations`, comment-safe `.proto`/`.capnp` extractors; registered all 6 C/C++ suites in `cpp/CMakeLists.txt` (`test_modules`, `test_notification`); upgraded `.github/workflows/release.yml` and `quick-overview/Testing-Playbook.md`; expanded `integration/run_tests.sh` to 32 Go/Python/Rust/C++ JSON/MsgPack roundtrips plus live `SafeSocket` + WireTap echo verification (`integration/transport_echo_test.sh`).
  6. **Internal Feature Boundaries**: Added Cargo feature flags (`core`, `observability`, `transport`, `messaging`, `business`, `teleremote`, `notification`) with optional `async-nats` and conditional `build.rs`, plus Python optional extras (`messaging`, `grpc`, `all`).
- **Verification**: Go (`go vet` + `-race`), Python (`111/111`), Rust (`--no-default-features --features core` + `--all-targets` + full `cargo test`), CMake CTest (`6/6`), integration matrix (`32/32` + `4/4` live SafeSocket echo), and `./fleet.sh audit --fleet` (`0` blocking errors).
- **CI Verification Hotfix (2026-12-17 UTC)**: Updated `cpp/tests/test_notification.cpp` (`ScopedTestConfigFile` sets/unsets `CONFIG_PATH` and checks `system()` return value for clean out-of-tree CMake/CTest execution) and refined `rust/src/config/loader.rs` (`should_fail_missing_ffi_bridge`) so pure-Rust deployments without packaged `libdistconf` (e.g., `log-server` musl container & Zone-1 CI) load validated local `production.yaml` with an explicit offline-mode `WARNING` while failing fast whenever FFI is configured or loaded and fails initialization.
- **Go Stdlib CLI Flag Compatibility Hotfix (2026-12-17 UTC)**: Updated `go/pkg/config/args.go` (`registerStdlibFlags` + `normalizeCLIArgs`) so `ParseCLIArgsE` mirrors service-owned flags already defined on Go's `flag.CommandLine` (e.g., `watchdog-agent`'s `-build=false`/`-mode` and `web-interface`'s `-https`) and normalizes single-dash long flags while still failing fast on unknown flags and malformed flag values (`TestAppConfig_StdlibCommandLineFlagsAndSingleDashCompatibility`).

---

## 2026-12-20 (UTC) — Standards-First Polyglot Conformance, Go Typed CLI Guard & Full Documentation Parity (Mission: `TOOLBOX-CONFORMANCE-2026-12-20`)
- **Roles**: `Architect` / `GoSystemsSpecialist` / `PythonIntegrationSpecialist` / `RustSafetySpecialist` / `CPPLowLatencySpecialist` / `DocMaintainer`
- **Summary**:
  1. **Phase 0 Shared Specifications & Golden Vectors (`specs/`)**: Added `specs/ownership.yaml` single-owner boundary map and 4 executable JSON vector suites (`transport_retry.json`, `config_modes.json`, `wiretap_aggregation.json`, `lifecycle_shutdown.json`) executed by Go (`go/pkg/bootstrap/specs_conformance_test.go`), Python (`python/tests/test_specs_conformance.py`), Rust (`rust/tests/test_specs_conformance.rs`), and C++17 (`cpp/tests/test_specs_conformance.cpp`, 7/7 CTest). Caught and fixed a 4-language backoff jitter-ceiling overshoot bug and `distributed-config` `CloudStrategy.Sync()` silent offline return.
  2. **Cycles 1–3 Hardening**: Propagated `SafeSocket_SendEx` 3-state write outcome (`OK`, `NOT_SENT`, `DELIVERY_UNKNOWN` zero-replay) across Go/Python/Rust/C++; implemented explicit `ConfigMode` (`LOCAL_ONLY`, `REMOTE_OPTIONAL`, `REMOTE_REQUIRED`) and `ConfigStatus`; separated WireTap `service_id` vs `instance_id`, enforced `MaxReporters = 256`, added `ReporterHealth`, Go atomic CAS edge reservation, offline Rust `rustls` HTTPS, and C++ optional `libcurl` HTTPS; added cooperative lifecycle cancellation tokens; slimmed Python (`pyproject.toml`, lazy `msgpack`) and Rust (`default = ["core", "observability"]`, `--features full`, removed dead `bincode`); hardened `master-ci.yml`, `release.yml`, and fail-fast `transport_echo_test.sh`; drove `debloat-audit` High/Medium findings from `34 -> 0`.
  3. **Go Stdlib CLI Typed Shadow Flags (`go/pkg/config/args.go`, `loader_test.go`, `bootstrap.go`)**: Preserved exact stdlib flag types (`bool`, `int*`, `uint*`, `float64`, `time.Duration`, `string`, detached custom `flag.Value` clones with zero double-`Set()` mutation), real `DefValue` defaults, 1-char shorthands (`-v`, `-n`, `-v=false`, `-p=standalone`), type-collision fail-fast against reserved toolbox flags, and end-to-end `flag.CommandLine.Parse()` -> `LoadConfig()` startup-order tests.
  4. **Full Documentation Parity**: Aligned `AGENTS.md` (fixed broken frontmatter & Rust constructor name), `README.md`, `TODO.md`, `AI-Project-DNA.md`, `quick-overview/*`, `integration/README.md`, `python/{ARCHITECTURE,README,TESTING}.md`, `safe-socket/README.md`, `distributed-config/README.md`, and `obsidian-brain/03-Tech-Stack/03-Project-Coding/Core-Libraries-and-Toolbox.md` with 100% codebase truth.

## 2026-12-20 (UTC) — Topological FleetCommander Push (Mission: `MISSION-20261220-MICROTOOLBOX-PUSH`)
- **Roles**: `FleetArchitect` / `FleetCommander`
- **Summary**: Published `safe-socket` (Tier 0), `distributed-config` (Tier 1), and `microservice-toolbox` (Tier 2) to `develop` in dependency order. FleetCommander synced toolbox dependency pins and passed the standalone Go build before pushing.
- **Verification**: Toolbox strict compliance passed; targeted Python tests passed (20/20). Full Python test collection remains blocked by missing `libsafesocket.dylib`; GitHub Actions status lookup returned HTTP 401. All three repositories reported clean worktrees after push.


---

## 2026-12-22 (UTC) — TeleClient Reconnect Hardening & gRPC TLS Promotion (Mission: `ECOSYSTEM-STABILIZATION-2026-12-22`)
- **Summary**: Propagated handshake `stream.write` errors in `python/microservice_toolbox/teleremote/client.py` before logging registration, downgraded mid-stream `push_menu_update` write failures to `WARNING`, added rate-limited reconnect warning throttling (`tests/test_teleclient_reconnect.py`, `13 passed`), and promoted `HasProvisionedTLSKeypair`, `ResolveAppConfigTLSPolicy`, and `NewAppConfigServerCredentialsOption` into `go/pkg/network/tls.go` (`GOWORK=off go test -race ./go/pkg/network/...` green; `0` promotion candidates fleet-wide).

---

## 2026-12-30 (UTC) — RC2 Lock-Free Hardening, Workspace Go `1.26.12` Alignment, 2-Stage Python `.venv` SoC & Cross-OS Validation (`ADR-008`, `FEAT-010`)
- **Roles**: `Architect` / `DebloatSentinel` / `GoSystemsSpecialist` / `PythonIntegrationSpecialist` / `RustSafetySpecialist` / `CPPLowLatencySpecialist` / `DocMaintainer`
- **Summary**:
  1. **Workspace `go.work` `1.26.12` Alignment**: Updated root `go.work`, `docker-deployment/scripts/operations.py` (dynamic max `go.mod` detection + `private-go`), `setup_ide.py`, `AI-CONTEXT.md`, and `Global-Architecture-Rules.md`; unblocked multi-module workspace builds across all 6 Go fleet services (`WORKSPACE_GO_BUILD_OK`).
  2. **Lock-Free & Concurrency Hardening**: Replaced Go `AppConfig.statusMu` with `atomic.Pointer[ConfigStatus]` (`7.47 ns/op, 0 allocs/op`) and `ManagedConnection.bgMu`/`bgClosed`/`bgWg` with `closed atomic.Bool` + `bgDone atomic.Pointer[chan struct{}]`; made C++17 `AppConfig::resolveCLIOverrideAddr` and `ManagedConnection::LoadSocket()` (`std::atomic_load(&socket_)`) lock-free; precomputed `Endpoint.wiretap_framing` across Python, Rust, and C++17; replaced Rust's manual `CatchUnwindFuture` with native `tokio::spawn` `JoinError::is_panic()`.
  3. **Python 2-Stage `.venv` SoC, Dynamism & Surface Pruning**: Made `bootstrap_microservice` idempotent per `(pid, repo_root)` with deduplicated `PATH` and ordered Stage 1 ahead of `libunilog` probing in `init_microservice`; deleted `integration/go.mod`, `python/build/`, zero-consumer wrappers (`new_network_manager_with_config`, `new_network_manager_with_logger`, `new_client_with_target`), public `SetStartupWindow`/`GetStartupWindow` (retaining config-only `local.wiretap_startup_window_ms` with `WARNING` on malformed values), and retired `APP_LOGGER_PROFILE`, `BASTIEN_ALLOW_NATIVE_CONFIG_FALLBACK`, and `BASTIEN_REQUIRE_FFI_CONFIG`; aligned Go & Rust `TeleClient` 30s-throttled reconnects + `LOGOUT`, downgraded C++ `SyncFromBridge` to `DEBUG`, and resolved `_WIN32` `COMPUTERNAME`/`_getpid()` in C++ `WireTap.hpp`.
  4. **Expanded Drop-In Logger Zero-Mixed-Concern Coverage & Docs/ADR**: Extended Zone-2 Go `TestMicroserviceToolboxLoggerDropIn_*` (`wiretap`, `network.GRPCServer`, `teleremote`), added companion Zone-1 drop-in non-ownership + caller-location tests in Python, Rust, and C++17, synced all repo/vault docs, and published `ADR-008` + `FEAT-010`.
  5. **`DebloatSentinel` RC Review & Linux Cross-OS Fixes**: Resolved all 7 `DebloatSentinel` findings plus a Linux glibc strict-C11 (`-std=c11`) `gmtime_r` compilation failure in `cpp/include/microservice_toolbox/spec/contracts.h` (strict ISO C11 civil-date fallback); fixed C++ IPv6 CLI override bracketing & removed 4 redundant locks on immutable `local_data_` (`AppConfig.hpp`), broke `PublishWithLifecycle` `shared_ptr` cycle via RAII `WorkerHandle` (`spec.hpp`), added cancellation/exception-safe `CleanupDoneGuard`/`ScopeDone` (`rust/src/lifecycle/manager.rs`, `LifecycleManager.hpp`), serialized cold-path WireTap toggle/startup-window expiry with monotonic clocks & reporter wakeup (`wiretap.go`/`snapshot.go`/`wiretap.py`/`wiretap/mod.rs`/`WireTap.hpp`), removed dead `closeOnce` in `grpc_wrapper.go` & fixed LIFO `defer` order in `connection.go`, and deduplicated `detect_go_version` into `docker-deployment/scripts/common.py`.
- **Verification**:
  - **macOS (`darwin/amd64`, Go `1.26.12`, Python `3.12`, Rust `1.91`, AppleClang `14.0.3`)**: Go standalone `GOWORK=off -race` (`16/16` packages PASS), Go Zone-2 Drop-In (`2/2` PASS), Go `-benchmem` (`0 B/op, 0 allocs/op` on hot paths), Python `pytest` (`132/132` PASS), Rust default + `--features full` (`100%` PASS), C11/C++17 CTest (`7/7` PASS), strict 4-language integration (`40/40` PASS), `docker-deployment` tests (`106/106` OK).
  - **Linux (`linux/amd64` Docker `golang:1.26` + `squad-agent:develop` + fresh `libdistconf.so`)**: Go `1.26.12` `-race` (`16/16` + re-verified `4/4` modified pkgs PASS), `gcc -std=c11 -Wall -Werror` `test_contracts_c` PASS, `g++ -std=c++17` `test_version` PASS, Python `3.12.16` `pytest` (`132/132` PASS, `0` skipped).
  - **Squad Compliance & Governance**: `validate-compliance --strict-imports --strict-lean` (`ALL CLEAR`), `debloat-audit --diff` (`0` High/Medium errors, `221` Safe-by-Design invariants), `./fleet.sh audit --repo microservice-toolbox` & `sandbox-testing` (`ALL 6 GATES CLEAR`), `brain-health-audit` (`358` files, `0` errors).

## 2026-12-31 (UTC) — `universal-logger` RC (`ADR-009`) Synergy Integration
- **Go (`go/pkg/bootstrap/bootstrap.go`)**: Wired `BootstrapServiceSafe` to `universal-logger` RC (`ddabdc26fc1c`) via `unilog.InitWithOptionsE`, `BootstrapOptions.AppConfig`, and fail-fast `unilog_utils.ParseLevelStrict(logLevel)` so `AppConfig.Local` (`local.<svc>.tls`, `local.log_dir`) propagates directly into logger profiles and non-canonical `LOG_LEVEL` aliases fail fast.
- **Rust (`rust/src/utils/logger.rs`, `rust/src/config/loader.rs`, `Cargo.toml`/`Cargo.lock`)**: Added `self.inner.should_log(level)` short-circuit and safe stack-allocated line formatting in `UniLogger::log_at`, aligned `AppConfig::load_config` with Go/Python/C++ SoC parity via `ensure_safe_logger(logger)` (keeping `--features unilog` strictly additive under ADR-009 fail-fast `UniLog_Init`), and pinned `unilog-rs`, `fleet-ffi.lock`, and `python/pyproject.toml` to `universal-logger@ddabdc26fc1c`.
