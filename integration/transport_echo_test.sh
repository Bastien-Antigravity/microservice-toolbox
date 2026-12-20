#!/bin/bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." >/dev/null 2>&1 && pwd)"
cd "$ROOT_DIR"

# Locate libsafesocket & libdistconf in ~/.bastien/lib or sibling workspace checkouts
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
    if [ "${CI:-false}" = "true" ] || [ "${REQUIRE_SAFESOCKET:-false}" = "true" ]; then
        echo "ERROR: libsafesocket shared library not found and required in CI/strict mode!" >&2
        exit 1
    fi
    echo ">>> [SKIP] libsafesocket shared library not found; skipping live SafeSocket transport echo matrix."
    exit 0
fi

DISTCONF_DIR="$ROOT_DIR/../distributed-config/distconf/libdistconf"
if [ ! -d "$DISTCONF_DIR" ] && [ -d "${HOME:-}/.bastien/lib" ]; then
    DISTCONF_DIR="${HOME}/.bastien/lib"
fi
SAFESOCK_DIR="$(dirname "$SAFESOCK_LIB")"

export LIBSAFESOCKET_PATH="$SAFESOCK_LIB"
export DYLD_LIBRARY_PATH="$SAFESOCK_DIR:$DISTCONF_DIR:${DYLD_LIBRARY_PATH:-}"
export LD_LIBRARY_PATH="$SAFESOCK_DIR:$DISTCONF_DIR:${LD_LIBRARY_PATH:-}"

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
trap cleanup EXIT

echo ">>> Starting Live SafeSocket Transport & WireTap Echo Matrix (using $SAFESOCK_LIB)..."
rm -f "$PORT_FILE"
go run ./integration/transport_echo_server.go "$PORT_FILE" &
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
go run ./integration/echo_client.go "$PORT"

echo "  [2/4] Python ManagedConnection -> SafeSocket server (:$PORT)"
PYTHONPATH="python:$ROOT_DIR/../safe-socket/safesock/python:${PYTHONPATH:-}" python3 ./integration/echo_client.py "$PORT"

echo "  [3/4] Rust ManagedConnection -> SafeSocket server (:$PORT)"
cargo run --quiet --manifest-path rust/Cargo.toml --features transport --bin transport_echo -- "$PORT"

if [ -f "$DISTCONF_DIR/libdistconf.h" ]; then
    echo "  [4/4] C++17 ManagedConnection -> SafeSocket server (:$PORT)"
    c++ -std=c++17 -pthread -Icpp/include -I"$DISTCONF_DIR" ./integration/cpp_echo.cpp -L"$DISTCONF_DIR" -ldistconf -Wl,-rpath,"$DISTCONF_DIR" -ldl -o "$CPP_ECHO_BIN"
    "$CPP_ECHO_BIN" "$PORT"
fi

echo ">>> LIVE SAFESOCKET TRANSPORT & WIRETAP MATRIX PASSED! <<<"
