#!/bin/bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." >/dev/null 2>&1 && pwd)"
cd "$ROOT_DIR"

STRICT_MODE=false
if [ "${CI:-false}" = "true" ] || [ "${STRICT_INTEGRATION:-false}" = "true" ] || [ "${REQUIRE_SAFESOCKET:-false}" = "true" ]; then
    STRICT_MODE=true
fi

# Locate libsafesocket in ~/.bastien/lib or sibling workspace checkouts
SAFESOCK_LIB=""
for candidate in \
    "${LIBSAFESOCKET_PATH:-}" \
    "${HOME:-}/.bastien/lib/libsafesocket.dylib" \
    "${HOME:-}/.bastien/lib/libsafesocket.so" \
    "$ROOT_DIR/../safe-socket/safesock/libsafesocket/libsafesocket.dylib" \
    "$ROOT_DIR/../safe-socket/safesock/libsafesocket/libsafesocket.so"; do
    if [ -n "$candidate" ] && [ -f "$candidate" ]; then
        SAFESOCK_LIB="$candidate"
        break
    fi
done

if [ -z "$SAFESOCK_LIB" ]; then
    if [ "$STRICT_MODE" = "true" ]; then
        echo "ERROR: libsafesocket shared library not found and required in strict/CI mode!" >&2
        exit 1
    fi
    echo ">>> [SKIP] libsafesocket shared library not found; skipping live SafeSocket transport echo matrix (non-strict mode)." >&2
    exit 2
fi

# Locate libdistconf shared library (mandatory for [4/4] C++17 in strict mode)
DISTCONF_DIR=""
DISTCONF_LIB=""
for candidate in \
    "${LIBDISTCONF_PATH:-}" \
    "${HOME:-}/.bastien/lib" \
    "$ROOT_DIR/../distributed-config/distconf/libdistconf"; do
    if [ -z "$candidate" ]; then
        continue
    fi
    if [ -f "$candidate" ]; then
        DISTCONF_LIB="$candidate"
        DISTCONF_DIR="$(dirname "$candidate")"
        break
    fi
    if [ -d "$candidate" ]; then
        if [ -f "$candidate/libdistconf.dylib" ]; then
            DISTCONF_DIR="$candidate"
            DISTCONF_LIB="$candidate/libdistconf.dylib"
            break
        elif [ -f "$candidate/libdistconf.so" ]; then
            DISTCONF_DIR="$candidate"
            DISTCONF_LIB="$candidate/libdistconf.so"
            break
        fi
    fi
done

if [ -z "$DISTCONF_LIB" ] && [ "$STRICT_MODE" = "true" ]; then
    echo "ERROR: libdistconf shared library not found; all 4 languages (Go, Python, Rust, C++17) are mandatory in strict/CI mode!" >&2
    exit 1
fi

SAFESOCK_DIR="$(dirname "$SAFESOCK_LIB")"
if [ -z "${PYTHON_BIN:-}" ]; then
    if [ -x "$ROOT_DIR/.venv/bin/python" ]; then
        PYTHON_BIN="$ROOT_DIR/.venv/bin/python"
    elif [ -x "$ROOT_DIR/python/.venv/bin/python" ]; then
        PYTHON_BIN="$ROOT_DIR/python/.venv/bin/python"
    elif [ -x "$ROOT_DIR/../obsidian-brain/08-Squad-Agent/.venv/bin/python" ]; then
        PYTHON_BIN="$ROOT_DIR/../obsidian-brain/08-Squad-Agent/.venv/bin/python"
    else
        PYTHON_BIN="python3"
    fi
fi

export LIBSAFESOCKET_PATH="$SAFESOCK_LIB"
if [ -n "$DISTCONF_DIR" ]; then
    export LIBDISTCONF_PATH="$DISTCONF_LIB"
    export DYLD_LIBRARY_PATH="$SAFESOCK_DIR:$DISTCONF_DIR:${DYLD_LIBRARY_PATH:-}"
    export LD_LIBRARY_PATH="$SAFESOCK_DIR:$DISTCONF_DIR:${LD_LIBRARY_PATH:-}"
else
    export DYLD_LIBRARY_PATH="$SAFESOCK_DIR:${DYLD_LIBRARY_PATH:-}"
    export LD_LIBRARY_PATH="$SAFESOCK_DIR:${LD_LIBRARY_PATH:-}"
fi

PORT_FILE="$(mktemp)"
CPP_ECHO_BIN="$(mktemp)"
SERVER_PID=""

cleanup() {
    if [ -n "$SERVER_PID" ] && kill -0 "$SERVER_PID" 2>/dev/null; then
        kill "$SERVER_PID" 2>/dev/null || true
        wait "$SERVER_PID" 2>/dev/null || true
    fi
    rm -f "$PORT_FILE" "$CPP_ECHO_BIN"
}
trap cleanup EXIT INT TERM

echo ">>> Starting 4-Language Live SafeSocket Transport & WireTap Echo Matrix (using $SAFESOCK_LIB)..."
rm -f "$PORT_FILE"
GOWORK=off go run ./integration/transport_echo_server.go "$PORT_FILE" &
SERVER_PID=$!

for _ in $(seq 1 50); do
    if [ -s "$PORT_FILE" ]; then
        break
    fi
    sleep 0.1
done

if [ ! -s "$PORT_FILE" ]; then
    echo "ERROR: SafeSocket echo server failed to bind ephemeral port" >&2
    exit 1
fi
PORT="$(cat "$PORT_FILE")"

echo "  [1/4] Go ManagedConnection -> SafeSocket server (:$PORT)"
GOWORK=off go run ./integration/echo_client.go "$PORT"

echo "  [2/4] Python ManagedConnection -> SafeSocket server (:$PORT)"
PYTHONPATH="$ROOT_DIR/python:$ROOT_DIR/../safe-socket/safesock/python:${PYTHONPATH:-}" \
    "$PYTHON_BIN" ./integration/echo_client.py "$PORT"

echo "  [3/4] Rust ManagedConnection -> SafeSocket server (:$PORT)"
cargo run --quiet --manifest-path "$ROOT_DIR/rust/Cargo.toml" --features transport --locked --bin transport_echo -- "$PORT"

if [ -n "$DISTCONF_LIB" ]; then
    echo "  [4/4] C++17 ManagedConnection -> SafeSocket server (:$PORT)"
    c++ -std=c++17 -pthread -I"$ROOT_DIR/cpp/include" \
        "$ROOT_DIR/integration/cpp_echo.cpp" \
        -ldl \
        -o "$CPP_ECHO_BIN"
    "$CPP_ECHO_BIN" "$PORT"
else
    echo ">>> [SKIP] libdistconf missing; skipped [4/4] C++17 (non-strict mode)." >&2
    exit 2
fi

echo ">>> ALL 4 LIVE SAFESOCKET TRANSPORT & WIRETAP MATRIX TESTS PASSED (Go, Python, Rust, C++17)! <<<"
