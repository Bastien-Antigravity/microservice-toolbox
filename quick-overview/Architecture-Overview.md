---
microservice: microservice-toolbox
type: architecture
status: active
language: polyglot
tags:
- '#service/microservice-toolbox'
- '#type/architecture'
- '#state/active'
- '#ai/ignore'
- '#zone/3-fleet'
---
# 🏗️ Architecture Overview

## Executive Summary
The `microservice-toolbox` is a unified, polyglot infrastructure library designed to provide common operational patterns and shared abstractions for the Bastien-Antigravity microservices ecosystem. It ensures a standardized developer experience and consistent orchestration across five primary languages:

- **Go**: The reference implementation and core execution engine (lock-free `atomic.Pointer[ConfigStatus]` & `bgDone`).
- **Python**: FFI/ctypes-based wrapper with strict 2-stage `.venv` Separation of Concerns (`bootstrap_microservice` vs `init_microservice`).
- **Rust**: Native type-safe client with serde mapping and `tokio::spawn` lifecycle panic isolation.
- **C++**: Header-only C++17 SDK with pure runtime `dlopen`/`LoadLibraryA` loading of `libdistconf`/`libsafesocket`/`libnotif` (zero compile/link library dependency), lock-free `std::atomic_load` on endpoints/sockets, and pure C11 `contracts.h`.
- **VBA**: COM-compatible integration for Excel/Access.

## Global System Architecture

```mermaid
graph TD
    subgraph Core Reference (Go)
        GoCore[Go Core Library]
        ConfLoader[Config Loader]
        RSAEngine[RSA Decryption Engine]
        ConnMgr[Connection Manager]
    end

    subgraph Cross-Language FFI Bridging
        PythonSDK[Python SDK] -- "ctypes (libdistconf, libsafesocket, libnotif, libunilog)" --> GoCore
        RustSDK[Rust SDK] -- "dlopen / cargo linkage" --> GoCore
        CPPSDK[C++ SDK] -- "dlopen / shared lib bind" --> GoCore
        VBASDK[VBA Module] -- "DLL import" --> GoCore
    end

    subgraph Data Standards
        CapnP[Cap'n Proto Schemas] --> GoCore
        CapnP --> PythonSDK
        CapnP --> RustSDK
    end
```

## Core Component Pillars
The toolbox consolidates shared infrastructure into reusable polyglot modules so microservices never reimplement common plumbing:

1. **Configuration & Bootstrap (`config`, `bootstrap`)**: Implements the "Hierarchy of Truth", `local:` private namespace, CLI Docker Guard, and single-call service initialization.
2. **Versioning (`version` via `AppConfig.GetVersion()`)**: Dedicated `AppConfig` method resolving `VERSION.txt` strictly (fail-fast if absent; zero `"0.0.1"` fallbacks or runtime env overrides).
3. **Secret Management**: Standardized on-demand RSA decryption via `libdistconf`; secrets remain encrypted as `ENC(...)` in memory.
4. **Connectivity & Lifecycle (`connectivity`, `conn_manager`, `lifecycle`, `network`)**: Config-verbatim `Resolver`, infinite-retry `conn_manager`, LIFO `LifecycleManager`, and gRPC server builders.
5. **Declarative Specs, Contracts & WireTap (`spec`, `wiretap`, `specs/`)**: Auto-enriched OpenMFE `ServiceSpec` registration, `ExchangeContract`/IDL extractors (`EnvelopeOptions`, `ExtractProtoDescriptorOperations`, pure C11 `contracts.h`), atomic fast-off `WireTap` telemetry (with `service_id`/`instance_id`, `MaxReporters = 256`, `ReporterHealth`, HTTPS), and shared executable golden vectors (`specs/ownership.yaml`, `specs/test-vectors/*.json`).
6. **Direct Alerts, Bot Control & Messaging (`notification`, `teleremote`, `messaging`, `business`, `serializers`)**: Multi-channel `notif-server` client, Telegram menu streams, NATS connectors, canonical domain models, and JSON/MsgPack serializers.

## Repository Anatomy
The repository follows a standardized modular design:

```text
microservice-toolbox/
├── go/pkg/               # Go Reference Implementation
│   ├── bootstrap/        # BootstrapService / BootstrapServiceSafe
│   ├── business/         # MarketEvent, OHLCV, Signal models & helpers
│   ├── config/           # AppConfig (LoadConfig, GetVersion, GetListenAddr...)
│   ├── conn_manager/     # Reconnection loops with jitter & backoff
│   ├── connectivity/     # Config-verbatim address Resolver
│   ├── lifecycle/        # LIFO cleanup Manager & signal trapping
│   ├── logger/           # Pure 11-level non-owning Logger & zero-alloc NoOpLogger
│   ├── messaging/        # Resilient NATS Core / JetStream connector (graceful LOGOUT)
│   ├── network/          # gRPC DynamicTransportCredentials & WireTap interceptors
│   ├── notification/     # Direct multi-channel alert client (notif-server + AppConfig mTLS)
│   ├── serializers/      # JSON and MessagePack handlers
│   ├── spec/             # ServiceSpec, BuildSpecFromConfig & contracts.go
│   ├── teleremote/       # TeleRemote bi-di gRPC client (local identity + WaitGroup teardown)
│   ├── trace/            # Mission ID HTTP/map propagation
│   ├── utils/            # Hostname & executable base-directory helpers
│   ├── version/          # Internal VERSION.txt engine backing AppConfig.GetVersion()
│   └── wiretap/          # Default-off zero-alloc real-time transport telemetry aggregator
├── python/               # Python SDK (incl. contracts.py, spec.py, wiretap.py)
├── rust/                 # Rust SDK (incl. spec/, contracts re-export, wiretap, safesock_ffi)
├── cpp/                  # C++17 header SDK & pure C11 spec/contracts.h
├── vba/                  # COM-compatible Excel modules (AppConfig, NotificationClient)
├── specs/                # ownership.yaml & 4-language executable JSON golden test vectors
├── schemas/              # Unified Cap'n Proto definitions
└── integration/          # Multi-language serialization (32/32) & SafeSocket echo (4/4) suite
```

## Language Bridging Strategy
To prevent logic drift and ensure security alignment, non-Go implementations interact with the authoritative Go infrastructure engines via validated **CGO Shared Libraries** (`libdistconf` for configuration/RSA decryption, `libsafesocket` for framed TCP/mTLS transport & `SafeSocket_SendEx`, `libnotif` for direct gRPC alerts, and `libunilog` for structured logging).

- **FFI Memory Mirroring (Full Sync)**: To eliminate FFI latency, Python, Rust, and C++ implement a "Full Sync" pattern where the entire Go-managed configuration is mirrored locally in memory at startup.
- **Single Cryptographic Boundary**: Complex logic like RSA decryption remains centralized in the Go core.
- **Container Isolation (Docker Guard)**: Ensures that CLI network overrides are securely ignored inside containerized environments to preserve orchestrated internal service discovery (DNS).
- **Mirroring Mandate**: New features added to the Go (Reference) implementation must be ported to other languages in the same cycle to maintain parity.
