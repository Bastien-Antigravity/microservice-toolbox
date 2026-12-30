---
microservice: microservice-toolbox
type: repository
status: active
language: polyglot
tags:
- '#service/microservice-toolbox'
- '#domain/architecture'
- '#domain/configuration'
- '#zone/3-fleet'
- '#type/repository'
- '#state/active'
---

# Microservice Toolbox

A unified infrastructure library for the Bastien-Antigravity microservices ecosystem. Supporting **Go, Python, Rust, C++, and VBA**.

## 📚 Documentation Index
- **[Architecture](ARCHITECTURE.md)**: Tier-2 layering, 11-level non-owning logger & automatic caller metadata, C ABI v1 alignment, and measured Go `-benchmem` benchmarks.
- **[Testing Guide](TESTING.md)**: Zone-1 unit/conformance suites, polyglot integration matrices, and Zone-2 logger drop-in scenarios.
- **[Quick Overview — Architecture](quick-overview/Architecture-Overview.md)**: System design, FFI bridging, and repository anatomy.
- **[Quick Overview — Features & Behavior](quick-overview/Features-Behavior.md)**: Configuration hierarchy, secret management, and data standards.
- **[Quick Overview — Testing Playbook](quick-overview/Testing-Playbook.md)**: Unit tests, integration matrix, and CI/CD validation.

---

## 🏗️ Executive Summary
The `microservice-toolbox` provides common operational patterns for the Bastien-Antigravity fleet. It ensures that regardless of the language used, all microservices share identical configuration resolution, security boundaries, and data models.

## Core Features

### 1. Smart Configuration Loader & Explicit `ConfigMode`
Implements the fleet's single authoritative configuration contract (wrapping `distributed-config` via `distributed_config.NewE` in Go and `libdistconf` FFI across Python/Rust/C++/VBA, with zero silent hardcoded capability fallbacks and strict cold-path `(IP, Port)` uniqueness enforcement — Go delegates `ValidateUniquePorts()` directly to `distributed-config`, while Python/Rust/C++ combine `libdistconf` validation with post-CLI `validate_unique_ports` checks):
1.  **Command Line Overrides** (`--name`, `--host`, `--port`, `--grpc_host`, `--grpc_port`, `--conf`, `--log_level`, `--key`, `--profile`/`-p`, `--config_mode`): Highest priority on native hosts; network flags are suppressed inside containers (`DOCKER_ENV=true`) by the **CLI Docker Guard**. In Go, prefer single-parser registration via `BootstrapService(serviceName, specificFlags...)` (`appConfig.Args.Extra`); services using stdlib `flag.CommandLine` MUST call `flag.Parse()` before `BootstrapService` (mirrored as read-only typed shadow flags preserving defaults, 1-char shorthands, and type-collision checks).
2.  **Explicit `ConfigMode` & Observable `ConfigStatus`**: Supports `LOCAL_ONLY` (disables remote sync), `REMOTE_OPTIONAL` (starts degraded if `config-server` is offline), and `REMOTE_REQUIRED` (fails fast at boot if remote sync fails), inspected via `Status()` / `get_status()` / `status()` / `GetStatus()` (`ConfigStatus` + `RemoteSyncState`: `CONNECTED`, `DEGRADED`, `DISABLED`).
3.  **Explicit Config Path Overrides** (`CONFIG_PATH`, `SHARED_CONFIG_PATH`): Direct file or directory pointer to the authoritative YAML profile (fails fast if an explicit `CONFIG_PATH` does not exist).
4.  **Local YAML Static Profile & `${VAR:default}` Expansion** (`<profile>.yaml` / `standalone.yaml`): Authoritative source for static `common`, `capabilities`, and non-shared `local:` settings (re-applied over static sections via `applyFileOverride` in non-standalone modes), with OS environment variable expansion (`${VAR:default}`, `BASTIEN_PRIVATE_KEY_PATH`).
5.  **Remote `config-server` Dynamic `LiveConfig` Sync (Atomic RCU)**: For `test`, `staging`, and `production`, `distributed-config` connects to `config-server` (`GET_SYNC` + `Watch()`) and atomically updates the lock-free `LiveConfig` snapshot and service registry without overwriting non-shared `local:` settings.

> [!NOTE]
> **Static vs. Dynamic Precedence**: Local `<profile>.yaml` (or explicit `CONFIG_PATH`) is authoritative for static `common`/`capabilities`/`local:` sections across all profiles, while `config-server` continuously governs the dynamic `LiveConfig` key/value snapshot via atomic RCU pointer swaps.

### 2. Local Configuration Namespace (`Local`)
Every implementation supports the `local:` YAML section for service-specific settings that are **never** synchronized to the fleet.
- **Go/Python/Rust/C++**: Support `UnmarshalLocal()` to map settings directly to language-native structures (VBA exposes `GetLocal(key)`).
- **Error Transparency (v0.0.1+)**: All toolboxes support raw error pass-through via the `GetLastError()` API.

### 3. RSA Secret Management (v0.0.1+)
Standardized on-demand secret decryption engine across the ecosystem:
- **On-Demand Decryption**: Secrets remain encrypted as `ENC(...)` in memory. Call `DecryptSecret()` to get the plaintext.
- **Centralized Security**: Decryption logic is centralized in the Go core; all other languages (Python, Rust, C++, VBA) bridge to this core for maximum security.
- **FFI Bridge Sync**: High-performance in-memory mirroring ensures sub-millisecond lookups in all languages.

### 4. Business Data Standards (v0.0.1+)
Unified data models for the business logic tier, defined in `schemas/business` and implemented in Go (`pkg/business`):
- **MarketEvent**: Low-latency envelope for L1/L2 data.
- **OHLCV**: Standardized time-series bar representation.
- **Signal**: Unified trading strategy signal format (Buy/Sell/Exit).

### 5. Standardized NATS Connectors (v1.3.0+)
Centralized NATS connection factories and configuration schemas to eliminate boilerplate across the fleet:
- **Resiliency-by-Default**: Standardizes reconnection attempts, timing backoffs, and client names.
- **Observability**: Automatically logs connection loss and recovery events, prefixed with the connection's `ClientID` for easy debugging.
- **SDK Parity**: Implemented natively in Go (`pkg/messaging`), Python (`microservice_toolbox/messaging`), and Rust (`src/messaging`).

### 6. Declarative `ServiceSpec` & Authoritative Exchange Contracts (`spec` & `contracts`)
Unified OpenMFE service registration and microservice-owned Exchange Contract descriptors published to `web-interface` (`POST /api/v1/register`) and exposed over HTTP (`GET /api/v1/contracts`) — never hand-rolled in microservices or fabricated in `web-interface`:
- **Auto-Enrichment via `BuildSpecFromConfig` / `PublishWithLifecycle`**: Automatically validates required metadata fail-fast and derives `URL` (from `rest_addr`/`listen_addr`), `%s` port interpolation in `Framing`, `DataStructure` (`version` via `appConfig.GetVersion()`, `capability`, `ports`, `node`), `NavRoute`, `Canvas`, and `Health` directly from `AppConfig`.
- **Typed Contract Model**: `ExchangeContract`, `ContractPeer`, `ContractOperation`, `EnvelopeOptions`, and `ContractsEnvelope` (`reliable`, `exhaustive` explicitly configurable via `NewContractsEnvelopeWithOptions`, `generatedAt` UTC, `contracts[]`).
- **Built-In Schema & Route Extractors**: Built-in comment-safe extractors for raw `.proto` IDLs (`ExtractProtoTextOperations` / `extract_proto_operations`), Cap'n Proto wire specs (`ExtractCapnpOperations` / `extract_capnp_operations`), compiled `protoreflect` descriptors (`ExtractProtoDescriptorOperations` / `RenderProtoIDL` in Go), live FastAPI routes (`extract_fastapi_operations` in Python), plus `DisplayAddress`, `ResolveContractPort`, and `NewContractsEnvelope`.
- **Polyglot Support**: Go (`go/pkg/spec`), Python (`microservice_toolbox.contracts` / `spec`), Rust (`rust/src/spec.rs` + `rust/src/lib.rs::contracts`), C++17 (`cpp/include/microservice_toolbox/spec/contracts.hpp` & `spec.hpp`), and pure C11/C99 (`cpp/include/microservice_toolbox/spec/contracts.h`).

### 7. Real-Time Transport WireTap (`wiretap`)
Switchable, low-overhead real-time inter-service connection and segregated channel telemetry across **SafeSocket TCP**, **gRPC**, **NATS**, **HTTP REST**, and **External Gateways/MCP Clients** in **Go, Python, Rust, and C++17**:
- **Default Disabled (`false`), Bounded Boot Discovery Window & Zero-Alloc Fast-Off**: WireTap starts disabled (`false`) across all 4 SDKs until `ConfigureFromConfig` or `SetEnabled(true)` runs. On non-hub microservices where `wiretap_enabled` is `false` or omitted, `ConfigureFromConfig` opens a bounded boot discovery window (`local.wiretap_startup_window_ms`, default `6000ms`, `0` disables; `web_interface` stays strictly disabled) and automatically closes back to `false` inside the 2s background reporter with zero hot-path clock checks. Disabled paths execute a single relaxed atomic load (`1.58 ns/op, 0 B/op` disabled gRPC interceptor; `5.06–11.05 ns/op, 0 B/op` disabled `RecordEvent`), with `sync.Map` + struct `edgeKey` + atomic CAS in Go, read-mostly `RwLock`/`shared_mutex` + cache-padded atomic counters in Rust and C++, and a thread-safe `threading.Lock` store in Python.
- **Instance Identity, Monotonic `seq`, Bounded Cardinality & `ReporterHealth`**: Separates logical `service_id` from per-process `instance_id` (`<service>@<host>:<pid>:<boot_nonce>`), rejects stale out-of-order reports via monotonic `seq`, tracks per-edge logical sub-channels (`safesocket:lifecycle`, `safesocket:frame`, `RegisterService`, NATS subjects) with hard caps (`MaxEdges = 512`, `MaxChannelsPerEdge = 128` + `_overflow`, `MaxReporters = 256` oldest-eviction), accurate `ActiveConns == 0` / restart handling, 60s-throttled push failure `WARNING`s, deterministic `Shutdown()` / `shutdown_reporter()` / `ShutdownReporter()`, and `ReporterHealth` diagnostics (`last_success_ms`, `last_error_ms`, `dropped_reports`, `last_latency_ms`).
- **UTF-8 256-Byte Payload Cap & Zero-Regex Fast-Path Secret Redaction**: `SanitizePayloadSummary` runs an ASCII case-folding pre-scan (`0 allocs/op` on clean payloads) before invoking regexes to redact `ENC(...)` blocks (`ENC([REDACTED])`), `Bearer` tokens, and credential key-value pairs (`password=`, `secret=`, `api_key=`, `token=`), truncating strictly at UTF-8 codepoint boundaries to at most 256 bytes (`...`).
- **Zero-Touch Mesh Integration & HTTPS Reporting**: Automatically initialized by `BootstrapService` (Go) and `init_microservice` (Python), or configured via `ConfigureFromConfig` / `configure_from_config` in C++ and Rust, streaming `EdgeReport` snapshots to `web-interface` (`/api/v1/system/wiretap/ingest`) with optional M2M Bearer authentication and HTTPS support across Go (`net/http`), Python (`urllib`), Rust (`rustls`), and C++ (optional `libcurl`).

### 8. Authoritative `SafeSocket` Connection Manager & Cooperative Lifecycle (`conn_manager`, `lifecycle`)
- **Unified `SafeSocket` Transport, 3-State Write Safety & Receive Invalidation**: Go, Python, Rust (`safesock_ffi.rs`), and C++ (`SafeSocketBridge.hpp`) all default to the authoritative `SafeSocket` framed TCP/mTLS transport (`LocalTLSConfig` propagation, post-jitter backoff clamped `<= max_delay`, 3-state write classification: `OK`, `NOT_SENT`, and `DELIVERY_UNKNOWN` with zero automatic replay). On `Receive()` failure, all 4 SDKs atomically invalidate and close the broken socket, emit `LOGOUT` + WireTap `-1`, and return/raise the original read error without silently replaying `Receive()` (the next call reconnects cleanly).
- **Two Explicit `ReconnectMode` Behaviors (`BACKGROUND` vs `BLOCKING`)**: Operational I/O (`Write`/`Send`/`Receive`) supports `ReconnectBackground` (default when `max_retries = -1`: 1 immediate dial attempt + deduplicated background recovery, returning error immediately) and `ReconnectBlocking` (default for finite `max_retries >= 0` or explicit opt-in via `WithReconnectMode`: blocks with backoff/jitter until recovered, `max_retries` is exhausted, or `Close()` cancels immediately).
- **Cooperative `LifecycleManager` Shutdown**: Standardized `10s` per-hook timeout, idempotent `ExecuteCleanups()`, post-shutdown hook rejection, and native cancellation tokens (`TryRegisterContext` in Go, `register_with_cancel` in Python/Rust, `RegisterWithCancel` in C++17).

### 9. Shared Behavioral Specifications (`specs/`) & Modular Packaging
- **Single-Owner Map & Executable Golden Vectors**: [`specs/ownership.yaml`](specs/ownership.yaml) defines one authoritative owner per concern (`safe-socket`, `distributed-config`, `universal-logger`, `microservice-toolbox`, official client SDKs), and [`specs/test-vectors/`](specs/test-vectors/) runs identical JSON conformance vectors across Go, Python, Rust, and C++17.
- **Lean Opt-In Packaging**: Python base install (`pip install ./python`) requires only `pyyaml` and `cryptography` (with lazy `msgpack` in `[serialization]` and optional `[grpc]`, `[messaging]`, `[ecosystem]`, `[all]`); Rust defaults to `default = ["core", "observability"]` with opt-in `transport`, `messaging`, `business`, `teleremote`, `notification`, and `full` features.

---

## Polyglot Parity Matrix

| Feature | Go | Python | Rust | C/C++ | VBA |
| :--- | :---: | :---: | :---: | :---: | :---: |
| Layered YAML Loading & `AppConfig` | ✅ | ✅ | ✅ | ✅ | ✅ |
| Dedicated Version (`appConfig.GetVersion()` / `get_version()`) | ✅ | ✅ | ✅ | ✅ | ✅ |
| CLI Flag Overrides & Docker Guard (`config`) | ✅ | ✅ | ✅ | ✅ | ✅ |
| Environment Var Expansion & RSA Decryption | ✅ | ✅ | ✅ | ✅ | ✅ |
| **Error Transparency (`GetLastError`)** | ✅ | ✅ | ✅ | ✅ | ✅ |
| **In-Memory Mirroring & `UnmarshalLocal`** | ✅ | ✅ | ✅ | ✅ | ✅ (`GetLocal`) |
| **Local TLS Config (`GetLocalTLSConfig`)** | ✅ | ✅ | ✅ | ✅ | ❌ |
| **Mission Trace Correlation (`trace`)** | ✅ | ✅ | ✅ | ✅ | ❌ |
| **Config-Verbatim Connectivity (`Resolver`)** | ✅ | ✅ | ✅ | ✅ | ❌ |
| **LIFO Graceful Shutdown (`LifecycleManager`)** | ✅ | ✅ | ✅ | ✅ | ❌ |
| **Business Data Models & Helpers (`WrapMarketEvent`)** | ✅ | ✅ | ✅ | ✅ | ❌ |
| Connection Manager (`conn_manager`) | ✅ | ✅ | ✅ | ✅ | ❌ |
| NATS Standard Connector (`messaging`) | ✅ | ✅ | ✅ | ❌ | ❌ |
| Direct Alerting Client (`notification` via `libnotif`) | ✅ | ✅ | ✅ | ✅ | ✅ |
| `ServiceSpec` & `PublishWithLifecycle` (`spec`) | ✅ | ✅ | ✅ | ✅ | ❌ |
| `ExchangeContract` & IDL Extractors (`contracts`) | ✅ | ✅ | ✅ | ✅ (`C++17 + C11`) | ❌ |
| `Real-Time WireTap` Telemetry (`wiretap`) | ✅ | ✅ | ✅ | ✅ | ❌ |

---

## Polyglot Support Tiers (`specs/ownership.yaml`)
Rather than blindly porting every utility into every language, `microservice-toolbox` maintains three explicit support levels anchored in [`specs/ownership.yaml`](specs/ownership.yaml) and [`specs/test-vectors/`](specs/test-vectors/):
1. **Core (Mandatory 4-Language Parity — Go, Python, Rust, C++17)**: `AppConfig` (`ConfigMode`, `Lookup`, `DecryptSecret`, `GetVersion`), 11-level non-owning `Logger`, `conn_manager` (`SafeSocket`, 3-state writes, `Receive()` invalidation, `ReconnectMode`), `connectivity.Resolver`, `lifecycle`, `wiretap`, `spec`/`contracts`, and `trace`. Validated continuously by `specs/test-vectors/*.json` and strict `integration/run_tests.sh`.
2. **Optional Extensions (Consumer-Driven Only)**: Implemented only where real ecosystem consumers exist (e.g., `messaging` NATS connector in Go/Python/Rust; `teleremote` gRPC client in Go/Python/Rust; `extract_fastapi_operations` in Python; `ExtractProtoDescriptorOperations` in Go). Do not port optional extensions without an active consumer.
3. **Legacy / Bridge Integrations (Explicitly Scoped — C11 & VBA)**: Pure C11 `contracts.h` (ABI contract JSON serialization) and Excel/Office VBA (`AppConfig.cls`, `NotificationClient.cls` bridging `libdistconf`/`libnotif` DLLs) with explicitly documented boundaries.

## Release Platform Validation Matrix

| Platform | Go SDK | Python SDK | Rust Crate | C11 / C++17 | Native FFI (`fleet-ffi.lock`) & Strict Integration |
| :--- | :---: | :---: | :---: | :---: | :---: |
| **Linux (`ubuntu-latest`)** | ✅ (`-race`) | ✅ (wheel + full `pytest` + `ruff`) | ✅ (default + `full` + `unilog`) | ✅ (CMake/CTest 7/7) | ✅ Full (`make build-lib` + `integration/run_tests.sh`) |
| **macOS (`macos-latest`)** | ✅ (`-race`) | ✅ (`.venv` full `pytest` + `ruff`) | ✅ (default + `full` + `unilog`) | ✅ (CMake/CTest 7/7) | ✅ Full (`.dylib` FFI staging) |
| **Windows (`windows-latest`)** | ✅ (`go vet` + `go test`) | ✅ (full `[all,ecosystem]` `pytest` + `ruff`) | ✅ (default + `full`) | ✅ (MinGW CMake/CTest 7/7) | ✅ Full (MinGW static-runtime `.dll` FFI staging) |

---

## Language Support

### C++
Located in `/cpp` (header-only C++17 SDK with pure runtime `dlopen`/`LoadLibraryA` loading of `libdistconf`/`libsafesocket`/`libnotif` — zero compile/link library dependency — plus pure C11 `contracts.h`). Uses `nlohmann/json` for high-speed mirroring and lock-free `std::atomic_load` on `ManagedConnection` endpoints/sockets.
```cpp
auto ac = LoadConfig("standalone");
std::string ver  = ac->GetVersion();
std::string addr = ac->GetListenAddr("svc");
std::string secret = ac->DecryptSecret("ENC(...)");
```

### VBA
Located in `/vba`. Enabling Excel/Access integration.
```vba
Dim ac As New AppConfig
ac.LoadConfig "standalone"
Debug.Print ac.GetVersion()
Debug.Print ac.GetListenAddr("svc")
```

### Rust
Located in `/rust`. Type-safe configuration via `serde`.
```rust
let ac = AppConfig::load_config("standalone", None)?;
let ver = ac.get_version();
let cfg: MyLocalConfig = ac.unmarshal_local()?;
```

### Python
Located in `/python`. Enforces strict 2-stage `.venv` Separation of Concerns:
- **Stage 1 (`bootstrap_microservice`)**: Pre-import process alignment (owning repo-root discovery, fail-fast `<repo>/.venv` re-exec & `sys.prefix` check, `_bastien_workspace.pth` local-first SDK priority, and `LIBUNILOG_PATH`/`LIBDISTCONF_PATH` alignment; idempotent in-process).
- **Stage 2 (`init_microservice`)**: Runtime initialization (delegates Stage 1, loads `AppConfig` via `ctypes` `libdistconf`, initializes `UniLog`, mission trace, and WireTap).
```python
from microservice_toolbox import bootstrap_microservice, init_microservice

bootstrap_microservice(__file__, app_name="my-svc")
cfg, logger = init_microservice("my-svc", file_path=__file__)
ver = cfg.get_version()
secret = cfg.decrypt_secret("ENC(...)")
```

### Go
Located in `/go`. The reference implementation.
```go
cfg, appLogger, err := bootstrap.BootstrapService("my-svc")
if err != nil {
    os.Exit(1)
}
ver := cfg.GetVersion()
addr, _ := cfg.GetListenAddr("svc")
appLogger.Info("my-svc %s listening on %s", ver, addr)
```

---

## Development & Testing

This repository uses a comprehensive, cross-language test suite to ensure architectural parity.

### Running Unit Tests
- **All Languages (Root)**: `make test`
- **Go**: `GOWORK=off go test -count=1 -v -race ./go/...`
- **Python (Isolated `.venv`)**: `make setup && ./.venv/bin/ruff check --select F811,F821,F401,F841 python/ && ./.venv/bin/python -m pytest -v python/tests`
- **Rust**: `cd rust && cargo test --locked && cargo test --features full --locked`
- **C++ (Authoritative CMake + CTest — 7/7 suites)**: `cmake -S cpp -B cpp/build -DCMAKE_BUILD_TYPE=Release && cmake --build cpp/build --parallel && ctest --test-dir cpp/build --output-on-failure && rm -rf cpp/build`

### Integration Tests
Cross-language serialization compatibility (`32/32` Go/Python/Rust/C++ × JSON/MsgPack), 4-language YAML `${VAR:default}` expansion parity (`4/4`), and live 4-language `SafeSocket` + WireTap transport echo (`4/4` Go/Python/Rust/C++17) are validated via:
```bash
make build-lib
make test-integration
# Equivalent strict command executed automatically by centralized Fleet CI:
CI=true STRICT_INTEGRATION=true REQUIRE_SAFESOCKET=true GOWORK=off bash ./integration/run_tests.sh
```

### CI/CD
All pull requests and pushes to `main` or `develop` are automatically validated via GitHub Actions in `.github/workflows/ci.yml` delegating to centralized `master-ci.yml@develop`. This includes:
- Dedicated `Verify Go Toolchain & Manifest Policy` preflight (separated from application tests).
- Parallel unit & conformance test legs for Go, Python, Rust, and C++.
- Mandatory `Polyglot Integration Matrix` job executing strict `integration/run_tests.sh` across all 4 languages.

## Security Best Practices
Services using this toolbox should NOT publish internal ports in `docker-compose.yaml`. Inter-service discovery is handled via the internal `teleremote_network` using service names.
