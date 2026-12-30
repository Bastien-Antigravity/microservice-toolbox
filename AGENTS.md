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

# AGENTS.md: microservice-toolbox

## Service Mission & Architecture Role
`microservice-toolbox` is the canonical, cross-language developer framework and facade for the Bastien-Antigravity ecosystem. It standardizes mandatory microservice startup (`BootstrapService` in Go, `init_microservice` + `bootstrap_microservice` in Python, `load_config` / `LoadConfig` in Rust and C++), configuration loading (wrapping `distributed-config`), logging setup (wrapping `universal-logger`), lifecycle management, and inter-service client connectivity across Go, Python, Rust, C++, and VBA.

- **Ecosystem Role**: Universal Facade and SDK.
- **Sub-packages (Go)**:
  - `go/pkg/bootstrap`: Single-call service initialization (`BootstrapService`, `BootstrapServiceSafe`)
  - `go/pkg/config`: Layered configuration management (`LoadConfig`, CLI overrides, port validation)
  - `go/pkg/conn_manager`: Resilient network connections with backoff and retry policies
  - `go/pkg/connectivity`: Config-driven address resolution (preserving configured `AppConfig` IPs/hosts/ports verbatim)
  - `go/pkg/lifecycle`: Graceful shutdown management (`Manager.Wait`), OS signal trapping (SIGINT/SIGTERM)
  - `go/pkg/network`: gRPC server builder consuming validated `AppConfig` addresses directly
  - `go/pkg/serializers`: Unified JSON and MsgPack binary serialization
  - `go/pkg/business`: Canonical market domain models (MarketEvent, OHLCV, Signal)
  - `go/pkg/teleremote`: Telegram bot client facade and menu tree builder
  - `go/pkg/logger`: Pure 11-level non-owning `Logger` abstraction bidirectionally compatible with `flexible-logger`, `universal-logger`, `safe-socket`, and `distributed-config`
  - `go/pkg/messaging`: Resilient NATS Core and JetStream connection manager with graceful-close `LOGOUT` tracking
  - `go/pkg/notification`: Direct multi-channel notification client facade for L2/L3 services (gRPC port 1027 to `notif-server`, wired to `AppConfig` mTLS `DialTransportCredentials`)
  - `go/pkg/utils`: Hostname and base-directory helper utilities
  - `go/pkg/version`: Internal `VERSION.txt`-only engine consumed directly by `appConfig.GetVersion()`
  - `go/pkg/schemas/logger`: Canonical Cap'n Proto `logger.capnp` wire schema SSoT and embedded `LoggerCapnpSchema` (symlinked at `schemas/platform/logger.capnp`)
  - `go/pkg/schemas/notifier`: Canonical Cap'n Proto `notifier.capnp` wire schema SSoT and embedded `NotifierCapnpSchema` (symlinked at `schemas/platform/notifier.capnp`)
  - `go/pkg/spec`: Authoritative declarative `ServiceSpec`, `BuildSpecFromConfig` auto-enrichment (`URL`, `Framing` ports, `version` via `appConfig.GetVersion()`, `ports`, `node`, `Health`, `Canvas`), `PublishWithLifecycle`, and Exchange Contract models/IDL extractors (`contracts.go`, `EnvelopeOptions`, `ExtractProtoDescriptorOperations`)
  - `go/pkg/wiretap`: Atomic fast-off real-time transport telemetry aggregator (`SafeSocket`, gRPC, NATS, HTTP, MCP; mirrored in Python, Rust, and C++17 with distinct `service_id` vs `instance_id`, `MaxReporters = 256`, and `ReporterHealth`)
  - `specs/`: Single-owner responsibility map (`specs/ownership.yaml`) and 4-language executable golden test vectors (`specs/test-vectors/*.json`)
- **Configuration Link**: `standalone.yaml -> ../docker-deployment/modes/local/config/native.yaml`

## Key Build & Test Commands
```bash
# Test Go package (with race detector)
go test -count=1 -v -race ./go/...

# Test Python bindings inside an isolated .venv (never bare pip / global pytest)
make setup && ./.venv/bin/ruff check --select F811,F821,F401,F841 python/ && ./.venv/bin/python -m pytest python/tests

# Test Rust crate (default lean core+observability AND full feature set)
cd rust && cargo test --locked && cargo test --features full --locked

# Test C and C++17 suites via authoritative CMake + CTest (7/7 targets incl. test_specs_conformance; clean build dir after)
cmake -S cpp -B cpp/build -DCMAKE_BUILD_TYPE=Release && cmake --build cpp/build --parallel && ctest --test-dir cpp/build --output-on-failure && rm -rf cpp/build
```

## AI Development & Integration Guidelines
> **Context Hygiene**: Use `specs/ownership.yaml`, `specs/test-vectors/*.json`, `ARCHITECTURE.md`, and `TESTING.md` as authoritative behavioral references. Do not load historical session logs or unrelated ecosystem vault documents unless the task explicitly spans another repository.

1. **3-Tier Support Policy & Shared Behavioral Vectors (`specs/`)**: Follow [`specs/ownership.yaml`](specs/ownership.yaml) — **Core** modules maintain strict 4-language parity (Go, Python, Rust, C++17) verified continuously against `specs/test-vectors/*.json` and strict `integration/run_tests.sh`; **Optional Extensions** (`messaging`, `teleremote`, framework-specific extractors) are implemented only where real consumers exist; **Legacy/Bridge** targets (C11 `contracts.h`, VBA `libdistconf`/`libnotif`) keep explicitly scoped boundaries.
2. **Never Bypass Engine Abstractions & Explicit `ConfigMode`**: Go implementations wrap `distributed-config` and `universal-logger`; Python/Rust/C++/VBA bridge through `libdistconf`, `libsafesocket`, `libnotif`, and `libunilog`. Use explicit `ConfigMode` (`LOCAL_ONLY`, `REMOTE_OPTIONAL`, `REMOTE_REQUIRED`) via `--config_mode` and inspect readiness via `Status()` / `get_status()` / `status()` / `GetStatus()`. For Go CLI flags, prefer the single-parser contract `BootstrapService(serviceName, specificFlags...)` (`appConfig.Args.Extra`); services using stdlib `flag.CommandLine` MUST call `flag.Parse()` before `BootstrapService` (mirrored as read-only typed shadow flags with default/shorthand/collision checks).
3. **Cold-Path Fail-Fast Validation vs. Hot-Path Purity**: Validate required configuration, capabilities, and `VERSION.txt` once at boot/ingress, emitting explicit fatal errors on missing values instead of silent `"0.0.1"` / `"127.0.0.1"` / `"0.0.0.0"` fallbacks. Downstream hot paths MUST trust pre-validated `AppConfig` strings directly without redundant re-checks.
4. **Header Ritual**: All source files MUST contain the Triple-Block header (`ESSENTIAL PROCESS`, `DATA FLOW`, `KEY PARAMETERS`).
5. **Section Dividers**: Use appropriate section dividers (`// ----...` for Go/Rust/C++, `# ----...` for Python).
6. **Pure 11-Level Non-Owning Logger, Automatic Caller Metadata & `EnsureSafeLogger` Standard**:
   - **Tier 1 (Libraries & Reusable SDKs)**: Reusable components and constructors across Go, Python, Rust, and C++17 (`safe-socket`, `distributed-config`, `conn_manager`, `teleremote`, `spec`, etc.) accept the pure 11-level non-owning `Logger` (no `Close()`, no `AddMetadata()`) and wrap optional loggers with `EnsureSafeLogger(l)` / `ensure_safe_logger(l)`, which returns a zero-allocation silent `NoOpLogger` singleton when `nil`/`None`/`nullptr`.
   - **Automatic Caller Metadata Parity**: Caller `file`, `line`, `func`, and `module` are populated automatically without wrapper frames across Go (`runtime.Caller` in `flexible-logger`), Python (`sys._getframe(3)` via direct `unilog.facade.UniLog` re-export), Rust (`#[track_caller]` on `trait Logger` & `UniLogger`), and C++17 (default `SourceLocation()` + `UniLogAdapter<TUniLog>`).
   - **Tier 2 (Microservices)**: Production microservice entry points initialize via `BootstrapService` / `init_microservice`, which guarantees a non-nil `Logger`. Python enforces a strict 2-stage `.venv` Separation of Concerns: `bootstrap_microservice` (idempotent per `(pid, repo_root)`) handles pre-import repo-root discovery, fail-fast `.venv` re-exec, `_bastien_workspace.pth`, and `LIBUNILOG_PATH`/`LIBDISTCONF_PATH` alignment, while `init_microservice` handles `AppConfig`, `UniLog`, mission trace, and WireTap initialization. Calling `EnsureSafeLogger` in non-test microservice source code is prohibited (`PRODUCTION_MOCK_POLLUTION`), and legacy out-of-`AppConfig` env overrides (`STRICT_LOGGER`, `CONTAINER`, `BASTIEN_TLS_*`, `APP_LOGGER_PROFILE`, `BASTIEN_ALLOW_NATIVE_CONFIG_FALLBACK`, `BASTIEN_REQUIRE_FFI_CONFIG`, `"unknown-service"`) are prohibited (`TOOLBOX_ENV_OR_FALLBACK_LEAK`).
7. **L1 Resilience, Connectivity & Self-Healing Contract**:
   - All inter-service connections must leverage `conn_manager`, `teleremote`, or `messaging` with infinite retries (`MaxRetries: -1` in `NewCriticalStrategy`) and exponential backoff with randomized jitter (`GetNextDelay`). Infinite retry is a design requirement for autonomous recovery.
   - **Unified NetworkManager, Receive Invalidation & `ReconnectMode` Parity**: Initialize `NetworkManager` via `NewNetworkManager(appConfig, logger)` (Go), `new_network_manager(app_config, logger)` (Python), `NetworkManager::New(app_config, logger)` (C++), or `NetworkManager::new_with_config(app_config, logger)` (Rust). Call `ConnectCapability(cap, mode)` to bind capability resolution directly to `AppConfig`. All 4 SDKs default to the authoritative `SafeSocket` framed transport (`libsafesocket` C ABI `SafeSocket_SendEx` in Python/Rust/C++), enforce a 3-state write outcome (`OK`, `NOT_SENT`, `DELIVERY_UNKNOWN` closing the socket with **zero automatic replay**), invalidate/close dead sockets on `Receive()` error without silent replay (next operation reconnects), expose two explicit `ReconnectMode` behaviors (`BACKGROUND` default for `max_retries = -1`, `BLOCKING` default for finite `max_retries >= 0` or explicit opt-in, both respecting `Close()` cancellation), clamp post-jitter backoff `<= max_delay`, and support cooperative lifecycle cancellation tokens (`TryRegisterContext` / `register_with_cancel` / `RegisterWithCancel`, `10s` per-hook timeout, idempotent `ExecuteCleanups`).
   - **Atomic Endpoint Pointer Architecture**: Destination coordinates (`IP`, `Port`, `PublicIP`, `Profile`, `Address`, precomputed `WireTapFraming`) are encapsulated into an immutable `Endpoint` pointer structure constructed once on the cold path. The hot path (`Write()`, `send()`, endpoint/socket reads) uses lock-free atomic loads in Go (`atomic.Pointer[Endpoint]`, `atomic.Pointer[io.WriteCloser]` with `CompareAndSwap`, lock-free `atomic.Pointer[ConfigStatus]`, lock-free `bgDone`) and C++ (`std::atomic_load`/`std::atomic_store` on `shared_ptr<const Endpoint>` and `shared_ptr<ITransportSocket>`, plus lock-free CLI override fast-check), GIL-atomic reference assignment in Python, and reader-writer locks (`Arc<RwLock<Arc<Endpoint>>>`) in Rust — with zero defensive nil checks and zero per-frame string formatting.
   - **Direct `AppConfig` Resolution on Reconnect**: On severed sockets, `ManagedConnection` resolves the target capability directly from `AppConfig` (`LiveConfig` atomic pointer updated automatically by `config-server` broadcasts). If the target service restarted on a new port or a fallback registered its address, `ManagedConnection` atomically swaps its `Endpoint` pointer and reconnects immediately without requiring microservice restarts.
   - Non-blocking execution (`ModeNonBlocking`) is mandatory for peripheral discovery and registration hooks (such as OpenMFE) so microservice boot never hangs on offline downstream dependencies.
   - Address resolution must utilize `connectivity.Resolver` / `appConfig.GetListenAddr(...)`, which preserves the IP, hostname, and port configured in `AppConfig` verbatim (failing fast if empty) and never rewrites configured addresses to `0.0.0.0`. Inside Docker (`DOCKER_ENV=true`), `config` CLI Docker Guard ignores `--host`/`--port`/`--grpc_host`/`--grpc_port` flags so container YAML DNS config is preserved.
8. **Direct Notification Client Standard (`go/pkg/notification`, `python/microservice_toolbox/notification`, `rust/src/notification`, `cpp/include/.../NotificationClient.hpp`, `vba/NotificationClient.cls`)**:
   - L2 and L3 microservices (trading bots, schedulers, AI agents, Excel models) emitting direct business alerts (not system logs) must use:
     - Go: `notification.NewClient(appConfig, logger)`
     - Python: `NotificationClient.from_config(app_config, logger)`
     - Rust: `NotificationClient::from_config(&app_config, logger)`
     - C++: `NotificationClient::FromConfig(app_config, logger)`
     - VBA: `Toolbox.NewNotificationClientFromConfig(cfg)`
     to push to `notif-server` over gRPC (port 1027).
   - **Zero Silent Fallback**: Address resolution must strictly query `appConfig.GetGRPCListenAddr("notif_server")` / `get_grpc_listen_addr` and fail fast immediately if the capability is unresolvable or missing. Hardcoding fallback hosts/ports (e.g. `127.0.0.1:1027`) or redundant manual parsing loops is strictly prohibited.
   - **Polyglot Bridge Parity**: Python, Rust, C++, and VBA leverage the `libnotif` C ABI bridge (`Notif_Send`, `Notif_SendWithTimeout`) built by `notif-server`, guaranteeing 100% feature and protocol parity without heavyweight native gRPC compilation overhead. Go services use the native Go gRPC client in `go/pkg/notification` directly.
   - Distinguish strictly between `notification` (one-way alert) and `teleremote` (bi-directional bot command/menu streaming).
   - **Testing Ownership Standard**: In accordance with the 3-Tier Testing Pyramid, `microservice-toolbox` is the authoritative owner of all polyglot developer facade and client unit tests (`tests/` across Go, Python, Rust, C++). Low-level daemon repositories (like `notif-server`) compile the C ABI without maintaining duplicate client test suites, and `sandbox-testing` owns multi-service E2E orchestration scenarios.
9. **Unified NATS Messaging & TLS Transport Standard (`go/pkg/messaging`, `python/microservice_toolbox/messaging`, `rust/src/messaging`)**:
   - **Authoritative Subject Prefix**: Standardize subject routing on `bastien-antigravity`.
   - **Unified Connection Interface**: Broker connections must be initialized via `messaging.Connect` (Go), `connector.connect` (Python), or `connector::connect` (Rust), standardizing connection event logging, reconnect intervals, and heartbeat liveness options.
   - **Multi-Node Wire Security**: When `tls.enabled: true` or connecting outside `127.0.0.1` with certificate assets, connectors inject trusted root CAs and mTLS client certificates (`nats.RootCAs` / `nats.ClientCert` in Go, `ssl.SSLContext` in Python, `async_nats::ConnectOptions::require_tls` in Rust).
   - **Polyglot Scope Boundary**: C++ and VBA intentionally omit `messaging/` to avoid dead code and heavy external C runtime dependencies (`cnats`/`libuv`). C++ communicates via `SafeSocket` TCP (`conn_manager`) or direct gRPC alerts (`notification`), and VBA communicates via `NotificationClient`.
10. **Dedicated `AppConfig` Versioning Standard (`appConfig.GetVersion()` / `app_config.get_version()`)**:
    - **Single Canonical Accessor**: Microservices ALWAYS access their version through the dedicated method on the bootstrapped `AppConfig` object:
      - Go: `appConfig.GetVersion()`
      - Python: `app_config.get_version()` (or `app_config.version`)
      - Rust: `app_config.get_version()`
      - C++: `appConfig->GetVersion()` (or `appConfig.GetVersion()`)
      - VBA: `cfg.GetVersion()` (or `cfg.Version`)
    - **`VERSION.txt` ONLY**: Backed internally by `go/pkg/version`, `microservice_toolbox/version`, `rust/src/version`, `Version.hpp`, and `Toolbox.bas`, version resolution reads strictly from `VERSION.txt` (or build constants compiled directly from `VERSION.txt`), failing fast if missing — with zero runtime `APP_VERSION`/`SERVICE_VERSION` env overrides and zero `"0.0.1"` fallbacks.
    - **Zero Reinvention**: Microservices MUST NOT write bespoke `VERSION.txt` file-scanning loops (`[]string{"VERSION.txt", "../VERSION.txt"}`), hand-rolled env lookups, or direct internal `version` package boilerplate when `appConfig` is available. Hardcoding static versions in code or telemetry is strictly prohibited (`HARDCODED_VERSION_VIOLATION`).
11. **Standardized Declarative `ServiceSpec`, OpenMFE & Exchange Contracts (`spec` & `contracts` — Never Reimplement)**:
    - **Standard Tools Provide Metadata & Enrichment Automatically**: Calling `BuildSpecFromConfig` / `PublishWithLifecycle` automatically populates `Version` (via `appConfig.GetVersion()`), `URL` (from `rest_addr` / `listen_addr` in `AppConfig`), `DataStructure` (`version`, `capability`, `ports`, `node`), `%s` port substitution in `Framing`, `NavRoute`, `Canvas`, and `Health`. Do NOT manually hand-roll `VERSION.txt` reads, `os.Hostname()`, `SplitHostPort`, or custom HTTP `/api/v1/register` loops.
    - **Canonical API Access Across Languages**:
      - Go: `spec.PublishWithLifecycle(appConfig, logger, lm, capability, spec.ServiceSpec{...})` + `go/pkg/spec/contracts.go` (`ExchangeContract`, `ContractPeer`, `ContractOperation`, `EnvelopeOptions`, `NewContractsEnvelope`, `NewContractsEnvelopeWithOptions`, `DisplayAddress`, `ResolveContractPort`, `ExtractProtoTextOperations`, `ExtractProtoDescriptorOperations`, `ExtractCapnpOperations`, `RenderProtoIDL`)
      - Python: `spec.publish_with_lifecycle(app_config, logger, lm, capability, spec=ServiceSpec(...))` + `microservice_toolbox.contracts` (`ExchangeContract`, `ContractsEnvelope`, `new_contracts_envelope`, `build_contracts_envelope`, `display_address`, `resolve_contract_port`, `extract_fastapi_operations`, `extract_proto_operations`, `extract_capnp_operations`)
      - Rust: `spec::publish_with_lifecycle(&app_config, logger, Some(&lm), capability, ServiceSpec{...})` + `microservice_toolbox::contracts` (`ExchangeContract`, `ContractsEnvelope`, `new_contracts_envelope`, `build_contracts_envelope`, `display_address`, `resolve_contract_port`, `extract_proto_operations`, `extract_capnp_operations`)
      - C++17: `SpecPublisher::PublishWithLifecycle(appConfig, logger, &lm, capability, ServiceSpec{...})` + `contracts.hpp` (`ExchangeContract`, `ContractsEnvelope`, `NewContractsEnvelope`, `BuildContractsEnvelope`, `DisplayAddress`, `ResolveContractPort`, `ExtractProtoTextOperations`, `ExtractCapnpOperations`)
      - C11/C99: `cpp/include/microservice_toolbox/spec/contracts.h` (`MtExchangeContract`, `MtContractsEnvelope`, `mt_exchange_contract_to_json`, `mt_contracts_envelope_to_json`, `mt_spec_free_string`)
    - **Microservice Specification & Contract Ownership**: Microservices declare their static identity metadata (`Name`, `Tag`, `Layer`, `Category`, `Description`, `DocLink`, `Protocol`, `Framing`) and build `ExchangeContract[]` descriptors using the toolbox extractors over embedded `.proto`, `.capnp`, SQL DDLs, and live routes/tools. HTTP-capable services expose `GET /api/v1/contracts` (`ContractsEnvelope`); non-HTTP services publish `ServiceSpec.Contracts` directly to `web-interface` (never fabricated in UI code).
    - **Platform Schema SSoT (`logger.capnp` & `notifier.capnp`)**: Canonical Cap'n Proto wire schemas reside exclusively in `microservice-toolbox` (`go/pkg/schemas/logger` `LoggerCapnpSchema`, `go/pkg/schemas/notifier` `NotifierCapnpSchema`, cross-language `schemas/platform/{logger,notifier}.capnp`, and Rust `microservice_toolbox::contracts::{LOGGER_CAPNP_SCHEMA, NOTIFIER_CAPNP_SCHEMA}`). Services pass these SSoT constants directly into `ExtractCapnpOperations` / `extract_capnp_operations` for dynamic `web-interface` contract inspection and MUST NEVER duplicate `logger.capnp` or `notifier.capnp` locally.
    - **Fail-Fast Synchronous Validation**: `PublishWithLifecycle` / `publish` strictly validates mandatory metadata synchronously on the cold startup path; missing metadata or unresolvable `web_interface` capability aborts boot immediately (fail-fast) before launching the background retry worker.
    - **Infinite Retry Background Registration**: Spec publication to `web-interface` runs in a non-blocking background thread/goroutine with exponential backoff and randomized jitter (`MaxRetries: -1`) so microservice boot never hangs on offline downstream UI dependencies.
12. **Real-Time Transport WireTap Standard (`go/pkg/wiretap`, `python/microservice_toolbox/wiretap.py`, `rust/src/wiretap/mod.rs`, `cpp/.../wiretap/WireTap.hpp`)**:
    - **Default Disabled (`false`), Bounded Boot Discovery Window & Zero-Alloc Fast-Off**: WireTap starts disabled (`false`) across Go, Python, Rust, and C++17 until `ConfigureFromConfig` (`common.wiretap_enabled` / `local.wiretap_enabled`) or `SetEnabled(true)` runs. On non-hub services when `wiretap_enabled` is false/omitted, `ConfigureFromConfig` opens a bounded boot discovery window (`local.wiretap_startup_window_ms`, default `6000ms`, `0` disables; `web_interface` stays strictly disabled) and closes automatically in the 2s background reporter with zero hot-path clock checks. Controlled via `wiretap.SetEnabled(bool)` / `wiretap.IsEnabled()` (Go), `set_enabled(bool)` / `is_enabled()` (Python/Rust), and `SetEnabled(bool)` / `IsEnabled()` (C++). Uses lock-free `sync.Map` + struct `edgeKey` + atomic CAS edge-slot reservation in Go, read-mostly `RwLock`/`shared_mutex` + atomics in Rust and C++, `threading.Lock` in Python, monotonic `seq` ordering, 60s-throttled push failure `WARNING`s, and deterministic `Shutdown()` / `shutdown_reporter()` / `ShutdownReporter()`. Hot-reloadable via `OnLiveConfUpdate` or `web-interface` (`POST /api/v1/system/wiretap/toggle`).
    - **Instance Identity, Capacity Bounds & HTTPS Reporting**: Separates logical `service_id` from per-process `instance_id` (`<service>@<host>:<pid>:<boot_nonce>`), enforces `MaxEdges = 512`, `MaxChannelsPerEdge = 128`, and `MaxReporters = 256` oldest-eviction, exposes `ReporterHealth` metrics, and supports HTTPS reporting across Go (`net/http`), Python (`urllib`), Rust (`rustls`), and C++ (optional `libcurl`).
    - **Zero-Fallback `AppConfig` Contract**: `ConfigureFromConfig` (Go/C++) and `configure_from_config` (Python/Rust/C++) MUST read pre-validated string parameters directly from `AppConfig` (`GetListenAddr("web_interface")`, `GetLocal("wiretap_enabled")`, `common.wiretap_enabled`). Never add defensive `hasattr` chains, `try/except: pass` blocks, `os.Getenv` overrides, or hardcoded `"http://127.0.0.1:5000"` fallbacks.
    - **Explicit Error Logging on Init**: In `python/microservice_toolbox/utils/init.py`, any exception during `configure_from_config` initialization MUST be logged via `logger.error(f"Failed to initialize WireTap transport telemetry: {e}")` — silent `except Exception: pass` is strictly prohibited.
    - **Automatic Multi-Transport Wiring**:
      - `bootstrap.BootstrapService` (Go) and `init_microservice` (Python) automatically initialize WireTap and bind the `safe-socket` telemetry hook (`safesocket.SetTelemetryHook`).
      - `go/pkg/teleremote` (`client.go`), `go/pkg/notification` (`client.go`), `go/pkg/network` (`grpc.go` unary and stream server interceptors), and `go/pkg/messaging` (`connector.go` NATS wrapper) automatically emit real-time `EdgeReport`s with segregated sub-channels (`ChannelStat` with `frames` and `bytes`) when WireTap is enabled.
      - External clients and gateways (such as `antigravity_ide` MCP requests in `09-RAG-Engine` and `telegram_cloud` Bot API calls in `tele-remote` / `notif-server`) report live edges with `Layer: "EXT"`.
13. **Polyglot Local-First Workspace Resolution & Clean Manifests (`go.work`, `.cargo/config.toml`, `_bastien_workspace.pth`)**:
    - **Zero Local Path Pollution**: Committed `go.mod`, `Cargo.toml`, `pyproject.toml`, and `requirements*.txt` files MUST use canonical GitHub module paths / Git URLs (`github.com/Bastien-Antigravity/...`, `git = "https://github.com/..."`, `git+https://github.com/...#subdirectory=...`) and NEVER commit local filesystem path overrides (`GO_LOCAL_REPLACE_POLLUTION`, `RUST_LOCAL_PATH_POLLUTION`, `PYTHON_LOCAL_PATH_POLLUTION`).
    - **Local-First Resolution**: When developing inside the `Bastien-Antigravity` workspace, local sibling code resolves first via root `go.work` (Go), root `.cargo/config.toml` `paths = [...]` (Rust), and `bootstrap_microservice` / `.venv` `_bastien_workspace.pth` (Python). Standalone CI and Docker builds omit those workspace-level overrides and resolve cleanly from GitHub.


