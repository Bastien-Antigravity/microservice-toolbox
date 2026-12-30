#!/bin/bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." >/dev/null 2>&1 && pwd)"
cd "$ROOT_DIR"

STRICT_MODE=false
if [ "${CI:-false}" = "true" ] || [ "${STRICT_INTEGRATION:-false}" = "true" ] || [ "${REQUIRE_SAFESOCKET:-false}" = "true" ]; then
    STRICT_MODE=true
    export STRICT_INTEGRATION=true
    export REQUIRE_SAFESOCKET=true
fi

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

TEMP_FILE="$(mktemp)"
CPP_GEN_BIN="$(mktemp)"
CPP_CON_BIN="$(mktemp)"
GO_GEN_BIN="$(mktemp)"
GO_CON_BIN="$(mktemp)"
trap 'rm -f "$TEMP_FILE" "$CPP_GEN_BIN" "$CPP_CON_BIN" "$GO_GEN_BIN" "$GO_CON_BIN"' EXIT INT TERM

echo ">>> Compiling Go, Rust & C++17 Serialization Matrix Binaries..."
GOWORK=off go build -o "$GO_GEN_BIN" ./integration/matrix_gen.go
GOWORK=off go build -o "$GO_CON_BIN" ./integration/matrix_con.go
cargo build --quiet --manifest-path "$ROOT_DIR/rust/Cargo.toml" --locked --bin integration_gen --bin integration_con
c++ -std=c++17 -I"$ROOT_DIR/cpp/include" "$ROOT_DIR/integration/cpp_gen.cpp" -o "$CPP_GEN_BIN"
c++ -std=c++17 -I"$ROOT_DIR/cpp/include" "$ROOT_DIR/integration/cpp_con.cpp" -o "$CPP_CON_BIN"

FORMATS=("json" "msgpack")
LANGS=("go" "python" "rust" "cpp")

run_gen() {
    local lang="$1"
    local format="$2"
    if [ "$lang" = "go" ]; then
        "$GO_GEN_BIN" "$format" > "$TEMP_FILE"
    elif [ "$lang" = "python" ]; then
        PYTHONPATH="$ROOT_DIR/python:${PYTHONPATH:-}" "$PYTHON_BIN" "$ROOT_DIR/integration/matrix_gen.py" "$format" > "$TEMP_FILE"
    elif [ "$lang" = "rust" ]; then
        "$ROOT_DIR/rust/target/debug/integration_gen" "$format" > "$TEMP_FILE"
    elif [ "$lang" = "cpp" ]; then
        "$CPP_GEN_BIN" "$format" > "$TEMP_FILE"
    fi
}

run_con() {
    local lang="$1"
    local format="$2"
    if [ "$lang" = "go" ]; then
        "$GO_CON_BIN" "$format" < "$TEMP_FILE"
    elif [ "$lang" = "python" ]; then
        PYTHONPATH="$ROOT_DIR/python:${PYTHONPATH:-}" "$PYTHON_BIN" "$ROOT_DIR/integration/matrix_con.py" "$format" < "$TEMP_FILE"
    elif [ "$lang" = "rust" ]; then
        "$ROOT_DIR/rust/target/debug/integration_con" "$format" < "$TEMP_FILE"
    elif [ "$lang" = "cpp" ]; then
        "$CPP_CON_BIN" "$format" < "$TEMP_FILE"
    fi
}

echo ">>> [Phase 1/3] Starting 4-Language Polyglot Serialization Integration Matrix (Go, Python, Rust, C++17)..."

for format in "${FORMATS[@]}"; do
    for src in "${LANGS[@]}"; do
        for dst in "${LANGS[@]}"; do
            echo "Testing: $src -> $dst ($format)"
            run_gen "$src" "$format"
            run_con "$dst" "$format"
        done
    done
done

echo ">>> [Phase 1/3] ALL 32 SERIALIZATION MATRIX TESTS PASSED! <<<"

echo ">>> [Phase 2/3] Running 4-Language YAML Expansion Parity Test..."
PYTHON_BIN="$PYTHON_BIN" bash "$ROOT_DIR/integration/run_expansion_test.sh"

echo ">>> [Phase 3/3] Running 4-Language Live SafeSocket & WireTap Transport Echo Matrix..."
rc=0
PYTHON_BIN="$PYTHON_BIN" bash "$ROOT_DIR/integration/transport_echo_test.sh" || rc=$?
if [ "$rc" -eq 2 ]; then
    if [ "$STRICT_MODE" = "true" ]; then
        echo "ERROR: Live SafeSocket transport matrix was skipped in strict/CI mode!" >&2
        exit 1
    fi
    echo ">>> [PARTIAL / NON-STRICT] Serialization + YAML expansion passed, but Live SafeSocket transport was SKIPPED (run 'make build-lib' and set STRICT_INTEGRATION=true for full validation)." >&2
    exit 0
elif [ "$rc" -ne 0 ]; then
    exit "$rc"
fi

echo ">>> ALL 3 POLYGLOT INTEGRATION PHASES PASSED (32 Serialization + 4 YAML Expansion + 4 SafeSocket Echo)! <<<"
