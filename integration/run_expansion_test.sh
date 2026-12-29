#!/bin/bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." >/dev/null 2>&1 && pwd)"
cd "$ROOT_DIR"

# Configuration
PROFILE="standalone"
YAML_FILE="$ROOT_DIR/integration/expansion_test.yaml"
BIN_DIR="$ROOT_DIR/bin"
mkdir -p "$BIN_DIR"

# Locate libdistconf shared library & header (~/.bastien/lib or sibling checkout)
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
        candidate="$(dirname "$candidate")"
    fi
    if [ -d "$candidate" ] && [ -f "$candidate/libdistconf.h" ]; then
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

if [ -z "$DISTCONF_DIR" ]; then
    echo "ERROR: libdistconf shared library and libdistconf.h not found (run 'make build-lib' first)." >&2
    exit 1
fi

PYTHON_BIN="${PYTHON_BIN:-python3}"
if [ -x "$ROOT_DIR/../obsidian-brain/08-Squad-Agent/.venv/bin/python" ] && ! "$PYTHON_BIN" -c "import yaml" >/dev/null 2>&1; then
    PYTHON_BIN="$ROOT_DIR/../obsidian-brain/08-Squad-Agent/.venv/bin/python"
fi

BACKUP_PATH=""
if [ -e "$ROOT_DIR/standalone.yaml" ] || [ -L "$ROOT_DIR/standalone.yaml" ]; then
    BACKUP_PATH="$ROOT_DIR/standalone.yaml.expansion_bak.$$"
    mv "$ROOT_DIR/standalone.yaml" "$BACKUP_PATH"
fi

cleanup() {
    rm -f \
        "$ROOT_DIR/standalone.yaml" \
        "$ROOT_DIR/go/standalone.yaml" \
        "$ROOT_DIR/rust/standalone.yaml" \
        "$ROOT_DIR/cpp/standalone.yaml" \
        "$BIN_DIR/go_expansion_check" \
        "$BIN_DIR/rust_expansion_check" \
        "$BIN_DIR/cpp_expansion_check"
    if [ -n "$BACKUP_PATH" ] && { [ -e "$BACKUP_PATH" ] || [ -L "$BACKUP_PATH" ]; }; then
        mv "$BACKUP_PATH" "$ROOT_DIR/standalone.yaml"
    fi
}
trap cleanup EXIT INT TERM

echo ">>> BUILDING YAML EXPANSION UTILITIES (Go, Rust, C++17) <<<"
GOWORK=off go build -o "$BIN_DIR/go_expansion_check" ./integration/expansion_check.go
cargo build --manifest-path "$ROOT_DIR/rust/Cargo.toml" --bin expansion_check --locked --quiet
cp "$ROOT_DIR/rust/target/debug/expansion_check" "$BIN_DIR/rust_expansion_check"
c++ -std=c++17 -I"$ROOT_DIR/cpp/include" -I"$DISTCONF_DIR" \
    "$ROOT_DIR/integration/expansion_check.cpp" \
    -L"$DISTCONF_DIR" -ldistconf -Wl,-rpath,"$DISTCONF_DIR" \
    -o "$BIN_DIR/cpp_expansion_check"

# Copy test file to profile locations
cp "$YAML_FILE" "$ROOT_DIR/standalone.yaml"
cp "$YAML_FILE" "$ROOT_DIR/go/standalone.yaml"
cp "$YAML_FILE" "$ROOT_DIR/rust/standalone.yaml"
cp "$YAML_FILE" "$ROOT_DIR/cpp/standalone.yaml"

export LIBDISTCONF_PATH="$DISTCONF_LIB"
export DYLD_LIBRARY_PATH="$DISTCONF_DIR:${DYLD_LIBRARY_PATH:-}"
export LD_LIBRARY_PATH="$DISTCONF_DIR:${LD_LIBRARY_PATH:-}"

echo ">>> RUNNING YAML EXPANSION PARITY TEST (Go, Python, Rust, C++17) <<<"

get_val() {
    local lang="$1"
    local key="$2"
    case "$lang" in
        go)
            "$BIN_DIR/go_expansion_check" "$PROFILE" "$key" | grep -o 'VALUE:.*' | cut -d: -f2-
            ;;
        py)
            PYTHONPATH="$ROOT_DIR/python:$ROOT_DIR/../distributed-config/distconf/python:${PYTHONPATH:-}" \
                "$PYTHON_BIN" "$ROOT_DIR/integration/expansion_check.py" "$PROFILE" "$key" | grep -o 'VALUE:.*' | cut -d: -f2-
            ;;
        rust)
            "$BIN_DIR/rust_expansion_check" "$PROFILE" "$key" | grep -o 'VALUE:.*' | cut -d: -f2-
            ;;
        cpp)
            "$BIN_DIR/cpp_expansion_check" "$PROFILE" "$key" | grep -o 'VALUE:.*' | cut -d: -f2-
            ;;
        *)
            echo "ERROR: unsupported language '$lang'" >&2
            exit 1
            ;;
    esac
}

# Test Case 1: Use Defaults
unset VAR_A || true
unset VAR_B || true
unset VAR_C || true

echo "Case 1: Defaults"
GO_VAL="$(get_val "go" "with_default")"
PY_VAL="$(get_val "py" "with_default")"
RS_VAL="$(get_val "rust" "with_default")"
CPP_VAL="$(get_val "cpp" "with_default")"

echo "  Go:     $GO_VAL"
echo "  Python: $PY_VAL"
echo "  Rust:   $RS_VAL"
echo "  C++17:  $CPP_VAL"

if [ "$GO_VAL" != "default_abc" ] || [ "$PY_VAL" != "default_abc" ] || [ "$RS_VAL" != "default_abc" ] || [ "$CPP_VAL" != "default_abc" ]; then
    echo "ERROR: YAML expansion parity failure in Case 1 (Defaults)!" >&2
    exit 1
fi

# Test Case 2: Environment Overrides
export VAR_A="overridden_val"
export VAR_C="nested_overridden"

echo "Case 2: Overrides"
GO_VAL="$(get_val "go" "with_default")"
PY_VAL="$(get_val "py" "with_default")"
RS_VAL="$(get_val "rust" "with_default")"
CPP_VAL="$(get_val "cpp" "with_default")"

GO_NESTED="$(get_val "go" "nested.val")"
PY_NESTED="$(get_val "py" "nested.val")"
RS_NESTED="$(get_val "rust" "nested.val")"
CPP_NESTED="$(get_val "cpp" "nested.val")"

echo "  Go:     (A)=$GO_VAL, (C)=$GO_NESTED"
echo "  Python: (A)=$PY_VAL, (C)=$PY_NESTED"
echo "  Rust:   (A)=$RS_VAL, (C)=$RS_NESTED"
echo "  C++17:  (A)=$CPP_VAL, (C)=$CPP_NESTED"

if [ "$GO_VAL" != "overridden_val" ] || [ "$PY_VAL" != "overridden_val" ] || [ "$RS_VAL" != "overridden_val" ] || [ "$CPP_VAL" != "overridden_val" ]; then
    echo "ERROR: YAML expansion parity failure in Case 2 (A)!" >&2
    exit 1
fi

if [ "$GO_NESTED" != "nested_overridden" ] || [ "$PY_NESTED" != "nested_overridden" ] || [ "$RS_NESTED" != "nested_overridden" ] || [ "$CPP_NESTED" != "nested_overridden" ]; then
    echo "ERROR: YAML expansion parity failure in Case 2 (C)!" >&2
    exit 1
fi

echo ">>> YAML EXPANSION PARITY PASSED FOR ALL 4 LANGUAGES (Go, Python, Rust, C++17)! <<<"
