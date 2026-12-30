---
microservice: microservice-toolbox
type: note
status: active
tags:
- '#service/microservice-toolbox'
- '#type/note'
- '#state/active'
- '#zone/3-fleet'
---

# TODO: microservice-toolbox

## 🏗️ Architecture & Refactoring
- [x] Standardize the C++ wrapper to use the Go-bridge expansion logic (FEAT-002).
- [x] Config-driven gRPC server builders (Go, Python, Rust parity consuming `AppConfig` verbatim; CLI Docker Guard in `config`).
- [x] Log-level mapping: Simplified and standardized logic for cross-language log levels.

## 🧪 Testing & CI/CD
- [x] Cross-language parity tests for YAML expansion (Go, Python, Rust, C++ verified in integration/).
- [x] 4-Language JSON & MessagePack Serialization Matrix (`32/32` Go/Python/Rust/C++) + Live `SafeSocket` & WireTap Echo Matrix (`integration/transport_echo_test.sh`, `4/4`) + Shared `specs/test-vectors/*.json` Conformance Suites across Go, Python, Rust, and C++17.
- [ ] `[PLANNED]` Cap'n Proto & VBA Cross-Language Matrix Expansion: Extend `integration/` to verify cross-language Cap'n Proto business schemas and VBA COM client roundtrips.

## ✅ Completed (Verified)
- [x] Phase 0 Shared Ownership Map & Executable Golden Vectors (`specs/ownership.yaml`, `specs/test-vectors/{transport_retry,config_modes,wiretap_aggregation,lifecycle_shutdown}.json`) executed by Go, Python, Rust, and C++17 conformance suites.
- [x] Authoritative `SafeSocket_SendEx` 3-State Write Contract (`OK`, `NOT_SENT`, `DELIVERY_UNKNOWN` with socket invalidation & zero automatic replay) and post-jitter `max_delay` backoff ceiling clamp across Go, Python, Rust, and C++17.
- [x] Explicit `ConfigMode` (`LOCAL_ONLY`, `REMOTE_OPTIONAL`, `REMOTE_REQUIRED`), `--config_mode`, and observable `ConfigStatus` (`RemoteSyncState`) across Go, Python, Rust, and C++17, paired with Go typed stdlib `flag.CommandLine` read-only shadow flags (preserving defaults, 1-char shorthands, detached custom `flag.Value` validation, and type-collision fail-fast).
- [x] WireTap Instance Identity & Hardening: Separated `service_id` vs per-process `instance_id`, enforced `MaxReporters = 256` oldest-eviction, added `ReporterHealth` metrics, Go atomic CAS edge-slot reservation, offline Rust `rustls` HTTPS reporting, and optional C++ `libcurl` HTTPS reporting.
- [x] Cooperative Lifecycle Shutdown Cancellation: Standardized `TryRegisterContext` (Go), `register_with_cancel` (Python/Rust), `RegisterWithCancel` (C++17), idempotent `ExecuteCleanups()`, and post-shutdown hook rejection.
- [x] Lean Modular Packaging & Debloat Cleanup: Slimmed Python base dependencies (`pyyaml`, `cryptography` + lazy `msgpack` in `[serialization]` + optional `[grpc]`/`[messaging]`/`[all]`), slimmed Rust defaults (`default = ["core", "observability"]` + `--features full`, removed unused `bincode`), hardened `master-ci.yml` & `release.yml`, and drove `debloat-audit` High/Medium findings to `0`.
- [x] Initial BDD Spec migration: Moved all legacy specs to Obsidian vault.
- [x] Standardize Business Data Models: MarketEvent, OHLCV, and Signal models are 1:1 across Go, Python, Rust, and C++.
- [x] Standardize Lifecycle Manager across Go, Python, Rust, and C++.
- [x] Resilience Standard: Added randomized jitter and backoff to Reconnect loops (Go, Python, Rust, and C++ policy).
- [x] C++ Parity: Implemented ManagedConnection and orchestration methods (ConnectBlocking, etc).
- [x] Networking Hardening: Implemented "Docker Guard" CLI override suppression (`--host`/`--port` ignored in containers) and config-verbatim bind resolution (`connectivity.Resolver` preserves configured `AppConfig` IP/host/port).
- [x] Direct Notification Client Standard: Go, Python, Rust, C++, and VBA parity pushing direct alerts to notif-server (gRPC port 1027) via libnotif CGO bridge.
- [x] Connection Manager Concurrency & Policy Hardening: `sync.Once` channel close protection on `ManagedConnection.Close()`, post-dial shutdown race re-check in `reconnect()`, policy clamping in `WithPolicy()`/`GetNextDelay()`, and observable warning logging in `ConnectEndpoint(ep, ModeBlocking)`.
- [x] WireTap Payload Sanitization & Cap: Disabled (`false`) by default until `ConfigureFromConfig`/`SetEnabled(true)`, with zero-regex ASCII fast-path `SanitizePayloadSummary` redacting `ENC(...)`, `Bearer`, and credential key-value pairs (`ENC([REDACTED])`) and capping payload summaries to 256 UTF-8 bytes across Go, Python, Rust, and C++17.
- [x] RC Hardening (`ADR-006`): Pure 11-level non-owning `Logger` with harmonized automatic caller metadata across Go (`runtime.Caller`), Python (`unilog.facade.UniLog` zero-wrapper `sys._getframe(3)`), Rust (`#[track_caller]` on `trait Logger` + `UniLogger`), and C++17 (`SourceLocation` + `UniLogAdapter`), C ABI v1 alignment (`DISTCONF_ABI_VERSION`, `Lookup`, `SafeSocket_GetABIVersion`, `SafeSocket_ReceiveAlloc` + RAII free, zero `dlclose`), dead-code removal & `mcp_ai_config.py` relocation to `08-Squad-Agent`, WireTap zero-alloc fast-path & Go `-benchmem` benchmarks, C++ persistent `NotifBridgeLoader` worker thread, canonical `LOGON`/`LOGOUT` & 30s-throttled reconnect `WARNING`s, `TOOLBOX_ENV_OR_FALLBACK_LEAK` compliance gate, and Zone-2 `TestMicroserviceToolboxLoggerDropIn_*` scenarios.
- [x] RC2 Stabilization & Lock-Free Hardening (`ADR-008`, `FEAT-010`): Strict 2-stage Python `.venv` SoC (`bootstrap_microservice` idempotent per `(pid, repo_root)` vs `init_microservice`), C++ `DistConf.hpp` pure runtime `dlopen`/`LoadLibraryA` decoupling (zero link-time `libdistconf`), lock-free Go `atomic.Pointer[ConfigStatus]` & `bgDone` + C++ `std::atomic_load(&socket_)` & CLI fast-check, precomputed `Endpoint` WireTap framing across Python/Rust/C++, Rust native `tokio::spawn` lifecycle panic isolation, config-only WireTap `6s` boot discovery window (`local.wiretap_startup_window_ms`) + monotonic `seq`, Go & Rust `TeleClient` 30s-throttled reconnects + unexpected-drop `LOGOUT`, deletion of `integration/go.mod` + zero-consumer wrappers + legacy env overrides (`APP_LOGGER_PROFILE`, `BASTIEN_ALLOW_NATIVE_CONFIG_FALLBACK`, `BASTIEN_REQUIRE_FFI_CONFIG`), and expanded 4-language drop-in logger zero-mixed-concern tests.
- [x] Lifecycle Per-Hook Timeout Guard: Added `HookTimeout` (default `10s`) to `lifecycle.Manager` so a hung cleanup hook logs an error and advances to remaining LIFO hooks without deadlocking process shutdown.
- [x] Cross-Language FFI Memory Safety & Zero-Leak String Marshaling: Configured `ctypes.c_void_p` return types with guaranteed `DistConf_FreeString` cleanup in Python `lib_loader.py`/`config/loader.py`, and added VBA `StaticPtrToString` for static `DistConf_GetLastError` buffers.
- [x] C++17 & Rust Full Feature Parity: Added `LocalTLSConfig` (`GetLocalTLSConfig`), `CommandLine` Docker Guard, `ResolveMFEURL`, `brain_id`, `MissionTrace::ExtractHeaders`, canonical `StdOutLogger` tokens, `WireTap::SanitizePayloadSummary`, and `ManagedConnection` close/reconnect guards.
- [x] Zone-1 Standalone Unit Test Isolation: Replaced shared fixture/CWD mutations with `t.TempDir()` + `CONFIG_PATH` in Go, pure `openssl` CLI fallback in Rust TLS tests, and non-destructive `CONFIG_PATH` fixtures in C++.
