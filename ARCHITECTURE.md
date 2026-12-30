---
microservice: microservice-toolbox
type: architecture
status: active
language: polyglot
tags:
- '#service/microservice-toolbox'
- '#type/architecture'
- '#state/active'
- '#zone/3-fleet'
---

# Architecture: `microservice-toolbox`

## 1. Tier-2 Ecosystem Role & Boundary Guarantees
`microservice-toolbox` is the **Tier-2 polyglot integration SDK** for the Bastien-Antigravity microservice ecosystem (Go, Python, Rust, C++17/C11, VBA). It sits directly above the Tier-0 (`safe-socket`), Tier-1 (`distributed-config`), and Tier-2 logging (`flexible-logger`, `universal-logger`) foundation libraries and provides a single coherent facade for Tier-3 microservices (`config-server`, `log-server`, `notif-server`, `tele-remote`, `watchdog-agent`, `web-interface`, `08-Squad-Agent`, `09-RAG-Engine`).

```mermaid
flowchart TD
    subgraph Tier3["Tier-3 Microservices (Go / Python / Rust / C++ / VBA)"]
        SVC["Microservices (BootstrapService / init_microservice / AppConfig)"]
    end

    subgraph Tier2["Tier-2: microservice-toolbox"]
        BOOT["bootstrap + config (AppConfig, ConfigMode, Lookup)"]
        LOG["logger (Pure 11-level non-owning Logger + auto caller metadata)"]
        CONN["conn_manager (Atomic Endpoint + 3-strike AppConfig sync)"]
        NET["network (gRPC DynamicTransportCredentials / TLS) + messaging (NATS)"]
        CLI["notification (libnotif / gRPC) + teleremote (gRPC bidi)"]
        OBS["spec + contracts + wiretap (default-off fast-path) + trace + lifecycle"]
        SCH["schemas/platform/{logger,notifier}.capnp (Platform Schema SSoT)"]
    end

    subgraph Tier01["Tier-0 / Tier-1 / Logging Foundations (C ABI v1)"]
        DC["distributed-config (libdistconf ABI v1)"]
        SS["safe-socket (libsafesocket ABI v1)"]
        UL["universal-logger / flexible-logger (libunilog)"]
    end

    SVC --> BOOT & LOG & CONN & NET & CLI & OBS
    BOOT --> DC
    CONN --> SS
    BOOT --> UL
    OBS --> SCH
```

### Hard Boundary Invariants
1. **Zero Upstream Reimplementation**: Configuration discovery, live RCU sync, and RSA secret decryption delegate to `distributed-config` (`libdistconf` C ABI v1); framed TCP/mTLS transport delegates to `safe-socket` (`libsafesocket` C ABI v1); structured logging delegates directly to `universal-logger` / `flexible-logger`.
2. **Zero Domain Leakage**: IDE/agent-specific utilities (such as `mcp_ai_config.py`, owned by `08-Squad-Agent`) and hardcoded service aliases (`log_shipper -> watchdog_agent`) do not live in `microservice-toolbox`.
3. **Zero Out-of-AppConfig Env Leaks or Silent Fallbacks**: Enforced mechanically by `TOOLBOX_ENV_OR_FALLBACK_LEAK` in `./fleet.sh audit` — no `STRICT_LOGGER`, no `CONTAINER`, no `BASTIEN_TLS_*` overrides, no `APP_LOGGER_PROFILE`, no `BASTIEN_ALLOW_NATIVE_CONFIG_FALLBACK`/`BASTIEN_REQUIRE_FFI_CONFIG`, no `"unknown-service"`, no `"config_server"` CLI override target fallback, no `"localhost"` hostname/SNI fallbacks, and no CWD `./public.pem` search when `APP_ENV=production` or `profile=production`.
4. **Strict 2-Stage Python `.venv` Separation of Concerns (`ADR-008` / `FEAT-010`)**: `bootstrap_microservice` (idempotent per `(pid, repo_root)`) exclusively manages pre-import OS/process concerns (repo-root discovery, fail-fast `<repo>/.venv` re-exec & `sys.prefix` verification, `_bastien_workspace.pth`, deduplicated `PATH`, and `LIBUNILOG_PATH`/`LIBDISTCONF_PATH` alignment), while `init_microservice` manages runtime SDK wiring (`AppConfig`, `UniLog`, mission trace, and WireTap).

---

## 2. Pure 11-Level Non-Owning Logger & Automatic Caller Metadata

All four compiled/interpreted SDKs align on the exact **11 active canonical severity levels** defined by `flexible-logger/src/models/level.go` (`DEBUG=1`, `STREAM=2`, `INFO=3`, `LOGON=4`, `LOGOUT=5`, `TRADE=6`, `SCHEDULE=7`, `REPORT=8`, `WARNING=9`, `ERROR=10`, `CRITICAL=11`; `NOTSET=0` is threshold-only):
- **Non-Owning Contract**: `Logger` exposes **no `Close()`** and **no `AddMetadata(...)`** — toolbox modules never close caller-owned loggers and never mutate shared process-wide logger state from concurrent request handlers (`trace.HTTPMiddleware` propagates `mission_id` strictly via request `context.Context` and headers).
- **Zero-Alloc `EnsureSafeLogger(nil)`**: Returns a shared silent `NoOpLogger` singleton across Go, Python, Rust (`OnceLock`), and C++17 (`std::shared_ptr`).
- **Live Propagation**: `AppConfig.SetLogger` propagates atomically into `distributed-config`, and `conn_manager` injects `nm.Logger` directly into `safe-socket` `SocketConfig.Logger`.

### Cross-Language Automatic Caller Metadata Harmonization

| Language | Capture Mechanism | Fields Populated Automatically | Notes |
| :--- | :--- | :--- | :--- |
| **Go** | `runtime.Caller` inside `flexible-logger` `LogEngine` | `filename`, `pathName`, `lineNumber`, `functionName`, `module`, `hostname`, `processID`, `processName` | Zero wrapper frames: `flexible-logger` and `universal-logger` plug straight into `toolbox_logger.Logger`. |
| **Python** | `sys._getframe(3)` inside `unilog.facade.UniLog` | `file`, `line`, `func`, `module` (+ Go `LogEngine` host/PID) | `microservice_toolbox.logger.UniLog` re-exports `unilog.facade.UniLog` directly (zero wrapper frame). |
| **Rust** | `#[track_caller]` on all 11 `trait Logger` & `UniLogger` methods | `file`, `line`, derived `module` (`derive_rust_module_from_file`) (+ Go `LogEngine` host/PID) | Propagates real call-site `Location::caller()` even through `Arc<dyn Logger>`. |
| **C++17** | Default `SourceLocation()` (`__builtin_FILE`, `__builtin_LINE`, `__builtin_FUNCTION`) + `UniLogAdapter<TUniLog>` | `file`, `line`, `func`, derived `module` (`DeriveCppModule`) (+ Go `LogEngine` host/PID) | Zero macro syntax required; caller writes `logger->Warning("msg")`. |

---

## 3. C ABI v1 Alignment (`libdistconf`, `libsafesocket`, `libnotif`)

| Library | C ABI v1 Guarantees in `microservice-toolbox` |
| :--- | :--- |
| **`libdistconf`** (`DISTCONF_ABI_VERSION = 1`) | Verified on load in Python (`lib_loader.py`), Rust (`config/ffi.rs`), C++ (`DistConf.hpp` pure runtime `dlopen`/`LoadLibraryA` — zero compile/link dependency on `libdistconf`), and VBA (`DistConf.bas`); exposes explicit `Lookup(section, key)` distinguishing missing key (`DISTCONF_ERR_KEY_NOT_FOUND = 3`) from FFI/handle errors; C++ `~DistConfig()` cleans up callback registry entries; Python reuses already-loaded `libunilog` when exporting DistConf symbols to prevent dual Go runtime TLS collisions on Darwin/Linux. |
| **`libsafesocket`** (`SAFESOCKET_ABI_VERSION = 1`) | Verified on load in Rust (`safesock_ffi.rs`) and C++ (`SafeSocketBridge.hpp`); `Receive()` uses `SafeSocket_ReceiveAlloc` + RAII `SafeSocket_FreeBuffer` (eliminating fixed 64 KB stack/heap truncation); `Send()` uses `SafeSocket_SendEx` 3-state outcome (`OK`, `NOT_SENT`, `DELIVERY_UNKNOWN` with zero replay); never calls `dlclose()` on Go `c-shared` libraries (`ADR-002`). |
| **`libnotif`** | Python uses lazy `ThreadPoolExecutor` cleaned up via `atexit`; C++ `NotifBridgeLoader` dispatches onto a single persistent worker thread (zero per-call OS thread spawns + isolates `libnotif`'s Go runtime TLS from `libdistconf` on macOS). |

---

## 4. Hot-Path Architecture & Measured Benchmarks

### Key Hot-Path Optimizations
1. **WireTap Default Disabled (`false`), Bounded Boot Discovery Window & Zero-Alloc Fast-Off**: WireTap starts disabled (`false`) across Go, Python, Rust, and C++17. On non-hub microservices when `wiretap_enabled` is false/omitted, `ConfigureFromConfig` opens a bounded boot discovery window (`local.wiretap_startup_window_ms`, default `6000ms`, `0` disables; `web_interface` stays strictly disabled) and closes automatically in the 2s background reporter with zero hot-path clock checks and monotonic `seq` ordering. Disabled gRPC interceptors execute a single relaxed atomic load and invoke the handler directly (`0 B/op, 0 allocs/op`).
2. **WireTap Zero-Regex ASCII Pre-Scan & Struct Keys**: `SanitizePayloadSummary` runs a zero-allocation ASCII case-folding pre-scan (`ENC(`, `bearer`, and `:`/`=` paired with the 7 credential keywords, including JSON quoted keys) across all 4 languages, skipping regex compilation/matching on clean payloads. Go uses comparable struct `edgeKey{source, target, protocol}` keys, pre-formatted `SafeSocket` framing strings, compare-before-store framing/payload pointers, and zero-alloc `NormalizeServiceID` fast-path.
3. **Lock-Free `AppConfig` & `conn_manager` Hot Paths**:
   - Go `AppConfig.Status()` uses lock-free `atomic.Pointer[ConfigStatus]` (`7.47 ns/op, 0 B/op, 0 allocs/op`).
   - Go `ManagedConnection` uses lock-free `atomic.Pointer[io.WriteCloser]`, `atomic.Pointer[Endpoint]`, and `bgDone atomic.Pointer[chan struct{}]` + `closed atomic.Bool` (`0` mutexes on hot-path `Write()` or background worker drain).
   - C++17 `AppConfig::resolveCLIOverrideAddr` checks immutable `cli_override_target_.empty()` lock-free before acquiring `data_mutex_`, and `ManagedConnection::LoadSocket()` uses lock-free `std::atomic_load(&socket_)`.
   - Python, Rust, and C++17 precompute immutable `wiretap_framing` on `Endpoint` construction to eliminate per-frame string formatting.
   - Rust `LifecycleManager` uses native `tokio::spawn` `JoinError::is_panic()` panic isolation (zero custom `Future::poll` wrapper).
4. **Canonical Session & Shutdown Semantics**:
   - `conn_manager`, `messaging` (NATS), and `teleremote` (Go, Python, Rust) emit `LOGON` on session establishment/re-establishment, `LOGOUT` on clean close or unexpected mid-stream disconnect, `INFO` only on initial `attempt == 0` dial (`DEBUG` on retries), and 30s-throttled reconnect `WARNING`s with suppressed retry counts (`MarkClosing` / `CloseGracefully` / `DrainGracefully` prevent false `ERROR` logs in TimescaleDB).
   - `teleremote` Go client uses `sync.WaitGroup` + `closeCh` (eliminating `send on closed channel` races under `-race`), `grpc.NewClient`, and authentic local `(host, port)` registration identity (`SetLocalEndpoint` / `NewTeleClientFromConfig` / `TeleClient.from_config`).
   - `wiretap` background reporters emit 60s-throttled `WARNING`s on ingest push failures and expose deterministic `Shutdown()` / `shutdown_reporter()` / `ShutdownReporter()`.

### Measured Go Micro-Benchmarks (`go test -bench=. -benchmem`)
Measured on `darwin/amd64` (`Intel(R) Core(TM) i5-7360U CPU @ 2.30GHz`, Go `1.26.12`, `GOWORK=off`):

| Benchmark | Package | Latency (`ns/op`) | Memory (`B/op`) | Allocations (`allocs/op`) |
| :--- | :--- | ---: | ---: | ---: |
| `BenchmarkUnaryClientInterceptor_Disabled` | `go/pkg/wiretap` | `0.59–1.58 ns/op` | `0 B/op` | `0 allocs/op` |
| `BenchmarkAppConfig_Status` | `go/pkg/config` | `7.47 ns/op` | `0 B/op` | `0 allocs/op` |
| `BenchmarkManagedConnectionWrite_AtomicFastPath` | `go/pkg/conn_manager` | `7.46–19.97 ns/op` | `0 B/op` | `0 allocs/op` |
| `BenchmarkWireTapRecordEvent_Disabled` | `go/pkg/wiretap` | `5.06–11.05 ns/op` | `0 B/op` | `0 allocs/op` |
| `BenchmarkWireTapRecordEvent_EnabledFastPath` | `go/pkg/wiretap` | `257.5–675.0 ns/op` | `0 B/op` | `0 allocs/op` |
| `BenchmarkAppConfig_GetListenAddr` | `go/pkg/config` | `594.0 ns/op` | `16 B/op` | `1 allocs/op` |
| `BenchmarkSanitizePayloadSummary_FastPathClean` | `go/pkg/wiretap` | `509.5–1,424 ns/op` | `0 B/op` | `0 allocs/op` |
| `BenchmarkJSONSerializer_Marshal` | `go/pkg/serializers` | `677.6–1,400 ns/op` | `176 B/op` | `1 allocs/op` |
| `BenchmarkBinSerializer_Marshal` (MsgPack) | `go/pkg/serializers` | `757.6–1,613 ns/op` | `496 B/op` | `4 allocs/op` |
| `BenchmarkBinSerializer_Unmarshal` (MsgPack) | `go/pkg/serializers` | `987.1–2,070 ns/op` | `96 B/op` | `5 allocs/op` |
| `BenchmarkJSONSerializer_Unmarshal` | `go/pkg/serializers` | `2,802–7,067 ns/op` | `264 B/op` | `8 allocs/op` |
| `BenchmarkSanitizePayloadSummary_SecretRedaction` | `go/pkg/wiretap` | `8,339–16,493 ns/op` | `1,142 B/op` | `19 allocs/op` |

Reproduce anytime via:
```bash
GOWORK=off go test -bench=. -benchmem -run=^$ ./go/pkg/config ./go/pkg/serializers ./go/pkg/conn_manager ./go/pkg/wiretap
```

---

## 5. Platform Schema SSoT & Declarative Contracts
- Canonical wire schemas live exclusively in `go/pkg/schemas/logger` (`LoggerCapnpSchema`), `go/pkg/schemas/notifier` (`NotifierCapnpSchema`), cross-language `schemas/platform/{logger,notifier}.capnp`, and Rust `microservice_toolbox::contracts::{LOGGER_CAPNP_SCHEMA, NOTIFIER_CAPNP_SCHEMA}`.
- `spec` (`BuildSpecFromConfig` / `PublishWithLifecycle`) depends strictly on the pure 11-level `logger.Logger` interface (decoupled from `universal-logger`), auto-enriches `URL`, `%s` `Framing` ports, `Version` (`appConfig.GetVersion()`), `DataStructure`, `NavRoute`, `Canvas`, and `Health`, and exports `ExchangeContract` extractors across Go, Python, Rust, C++17, and pure C11 (`cpp/include/microservice_toolbox/spec/contracts.h`).
