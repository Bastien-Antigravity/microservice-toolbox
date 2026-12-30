# Architecture: Python Microservice Toolbox

The Python implementation provides a Pythonic wrapper around the Go configuration engine using `ctypes` FFI.

## 1. FFI Bridge
Python does not re-implement the configuration resolution logic. Instead:
- It loads `libdistconf.so` (Linux) or `libdistconf.dylib` (macOS).
- It creates a Go-managed session.
- All decryption and network resolution is delegated to the Go bridge.

## 2. In-Memory Mirroring (Full Sync) & Explicit `ConfigMode`
To minimize FFI overhead, the Python toolbox performs an atomic **Full Sync** (`_sync_from_bridge`) on startup and live updates:
- It calls `DistConf_GetFullConfig()` to fetch the authoritative Go state as JSON.
- It atomically replaces remote/static keys in `self.data` (purging keys deleted remotely while preserving the non-shared `local:` namespace).
- Explicit `ConfigMode` (`LOCAL_ONLY`, `REMOTE_OPTIONAL`, `REMOTE_REQUIRED`) and `get_status()` (`ConfigStatus` / `RemoteSyncState`) expose remote sync health cleanly.
- All subsequent lookups are resolved in-memory within Python, making it as fast as native Go.

## 3. Hierarchy of Truth
- **CLI Flags**: Python parses `--key` and other flags manually using `argparse` to maintain parity with Go.
- **Environment Variables**: Managed via `os.environ`.
- **Local JSON Mirror**: Used for all high-frequency lookups.

## 4. 2-Stage `.venv` Bootstrap SoC & Local Configuration (`Local`)
- **Stage 1 (`utils.bootstrap.bootstrap_microservice`)**: Owns OS/process alignment before application imports (idempotent per `(pid, repo_root)` — fail-fast `<repo>/.venv` re-exec, deduplicated `PATH`, `_bastien_workspace.pth`, and shared `libunilog`/`libdistconf` path alignment).
- **Stage 2 (`utils.init.init_microservice`)**: Delegates Stage 1 and initializes `AppConfig`, `UniLog`, mission trace, and `WireTap`.
- `unmarshal_local(target)` maps the `local:` YAML section to a Python `dataclass` or class instance.
- **Standard Tools**: `get_version()` (`AppConfig.get_version()`), `init_microservice` (bootstrap + WireTap), `spec` & `contracts` (OpenMFE registration + `ExchangeContract` extractors), `wiretap` (default-off with config-driven `local.wiretap_startup_window_ms` discovery window + monotonic `seq`), `notification`, `connectivity.Resolver`, `LifecycleManager`, `business`, and `serializers`.

## 5. Resilient Connection Manager (`conn_manager`)
- **Unified Constructor**: `new_network_manager(app_config=..., logger=...)` binds `AppConfig` and logger pointers directly.
- **Lock-Free Atomic Endpoint Pointer Architecture**: Coordinates and precomputed `wiretap_framing` are encapsulated in an immutable `Endpoint` instance (`ip`, `port`, `public_ip`, `profile`, `address`, `wiretap_framing`). Hot-path reads access `self.endpoint.address` and `self.endpoint.wiretap_framing` directly without per-frame string formatting. Reference assignments under the Python GIL guarantee atomic coordinate swaps.
- **Direct `AppConfig` Resolution on Reconnect**: Reconnection loops handle severed sockets by querying `app_config.get_listen_addr(capability)` directly. Target coordinate changes dynamically swap the `Endpoint` pointer without requiring microservice restarts.
- **3-State Write Recovery (`SafeSocket_SendEx`)**: On broken socket writes, `NOT_SENT` (`0` wire bytes transmitted) closes/clears the severed socket, triggers inline reconnection, and retries once; `DELIVERY_UNKNOWN` (`>0` wire bytes transmitted before error) immediately closes/invalidates the socket and raises `DeliveryUnknownError` with **zero automatic replay**.
