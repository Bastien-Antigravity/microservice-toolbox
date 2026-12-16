#!/bin/bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." >/dev/null 2>&1 && pwd)"
cd "$ROOT_DIR"

TEMP_FILE="integration_data.bin"
CPP_GEN_BIN="$(mktemp)"
CPP_CON_BIN="$(mktemp)"
trap 'rm -f "integration/$TEMP_FILE" "$CPP_GEN_BIN" "$CPP_CON_BIN"' EXIT

echo ">>> Compiling C++17 Integration Matrix Binaries..."
c++ -std=c++17 -Icpp/include integration/cpp_gen.cpp -o "$CPP_GEN_BIN"
c++ -std=c++17 -Icpp/include integration/cpp_con.cpp -o "$CPP_CON_BIN"

FORMATS=("json" "msgpack")
LANGS=("go" "python" "rust" "cpp")

run_gen() {
    local lang=$1
    local format=$2
    if [ "$lang" == "go" ]; then
        go run ./integration/matrix_gen.go "$format" > "integration/$TEMP_FILE"
    elif [ "$lang" == "python" ]; then
        PYTHONPATH=python python3 integration/matrix_gen.py "$format" > "integration/$TEMP_FILE"
    elif [ "$lang" == "rust" ]; then
        cargo run --quiet --manifest-path rust/Cargo.toml --bin integration_gen -- "$format" > "integration/$TEMP_FILE"
    elif [ "$lang" == "cpp" ]; then
        "$CPP_GEN_BIN" "$format" > "integration/$TEMP_FILE"
    fi
}

run_con() {
    local lang=$1
    local format=$2
    if [ "$lang" == "go" ]; then
        go run ./integration/matrix_con.go "$format" < "integration/$TEMP_FILE"
    elif [ "$lang" == "python" ]; then
        PYTHONPATH=python python3 integration/matrix_con.py "$format" < "integration/$TEMP_FILE"
    elif [ "$lang" == "rust" ]; then
        cargo run --quiet --manifest-path rust/Cargo.toml --bin integration_con -- "$format" < "integration/$TEMP_FILE"
    elif [ "$lang" == "cpp" ]; then
        "$CPP_CON_BIN" "$format" < "integration/$TEMP_FILE"
    fi
}

echo ">>> Starting 4-Language Polyglot Serialization Integration Matrix (Go, Python, Rust, C++)..."

for format in "${FORMATS[@]}"; do
    for src in "${LANGS[@]}"; do
        for dst in "${LANGS[@]}"; do
            echo "Testing: $src -> $dst ($format)"
            run_gen "$src" "$format"
            run_con "$dst" "$format"
        done
    done
done

echo ">>> ALL 32 SERIALIZATION MATRIX TESTS PASSED! <<<"

bash ./integration/transport_echo_test.sh
