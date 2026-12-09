VERSION := $(strip $(shell cat VERSION.txt 2>/dev/null))
$(if $(VERSION),,$(error VERSION.txt is missing or empty))

.PHONY: all build build-lib test verify-standalone version clean

all: build

version:
	@echo $(VERSION)

verify-standalone:
	@echo "Verifying standalone Go build & tests (GOWORK=off)..."
	GOWORK=off go build ./go/...
	GOWORK=off go test ./go/...

build-lib:
	@echo "Ensuring shared ecosystem CGO libraries in $(HOME)/.bastien/lib..."
	@mkdir -p "$(HOME)/.bastien/lib"
	@OS=$$(uname -s); \
	case "$$OS" in \
		Darwin) EXT="dylib" ;; \
		MINGW*|MSYS*|CYGWIN*|Windows_NT) EXT="dll" ;; \
		*) EXT="so" ;; \
	esac; \
	if [ -f "fleet-ffi.lock" ]; then \
		set -a; . ./fleet-ffi.lock; set +a; \
	fi; \
	ensure_lib() { \
		repo="$$1"; lib="$$2"; pkg="$$3"; sibdir="$$4"; sha="$$5"; \
		dest="$(HOME)/.bastien/lib/$${lib}.$${EXT}"; \
		if [ -f "$$dest" ] && [ -f "$(HOME)/.bastien/lib/$${lib}.h" ] && ! grep -q '\.\./\.\./src/cgo_bridge/' "$(HOME)/.bastien/lib/$${lib}.h" 2>/dev/null; then \
			echo "  [OK] $$dest already present"; \
			return 0; \
		fi; \
		if [ -d "../$$repo" ]; then \
			if [ ! -f "../$$sibdir/$${lib}.$${EXT}" ] && [ -f "../$$repo/Makefile" ]; then \
				$(MAKE) -C "../$$repo" build-lib; \
			fi; \
			if [ -f "../$$sibdir/$${lib}.$${EXT}" ]; then \
				cp -f "../$$sibdir/$${lib}.$${EXT}" "$$dest"; \
				[ -f "../$$sibdir/$${lib}.h" ] && cp -f "../$$sibdir/$${lib}.h" "$(HOME)/.bastien/lib/$${lib}.h" || true; \
				echo "  [OK] Staged $$dest from sibling ../$$repo"; \
				return 0; \
			fi; \
		fi; \
		if [ -z "$$sha" ]; then \
			echo "ERROR: missing pinned SHA for $$repo in fleet-ffi.lock" >&2; \
			exit 1; \
		fi; \
		tmp_dir=$$(mktemp -d); \
		trap 'rm -rf "$$tmp_dir"' EXIT; \
		echo "  [CI] Building $$lib from Bastien-Antigravity/$$repo@$$sha..."; \
		git init "$$tmp_dir/$$repo"; \
		git -C "$$tmp_dir/$$repo" fetch --depth 1 "https://github.com/Bastien-Antigravity/$${repo}.git" "$$sha"; \
		git -C "$$tmp_dir/$$repo" checkout FETCH_HEAD; \
		(cd "$$tmp_dir/$$repo" && GOWORK=off CGO_ENABLED=1 go build -buildmode=c-shared -o "$$dest" "$$pkg"); \
		if [ "$$OS" = "Darwin" ]; then \
			install_name_tool -id "@rpath/$${lib}.dylib" "$$dest" 2>/dev/null || true; \
		fi; \
		rm -rf "$$tmp_dir"; \
		trap - EXIT; \
	}; \
	ensure_lib "distributed-config" "libdistconf" "./cmd/libdistconf" "distributed-config/distconf/libdistconf" "$$DISTRIBUTED_CONFIG_SHA"; \
	ensure_lib "universal-logger" "libunilog" "./src/cgo_bridge" "universal-logger/libunilog" "$$UNIVERSAL_LOGGER_SHA"; \
	ensure_lib "safe-socket" "libsafesocket" "./cmd/libsafesocket" "safe-socket/safesock/libsafesocket" "$$SAFE_SOCKET_SHA"

build:
	@echo "Building repository (version $(VERSION))..."
	@if [ -f "go.mod" ]; then go build ./go/...; fi
	@if [ -f "rust/Cargo.toml" ]; then (cd rust && cargo build --release); fi
	@if [ -f "cpp/Makefile" ]; then $(MAKE) -C cpp all; fi

test:
	@echo "Running tests (version $(VERSION))..."
	@if [ -f "go.mod" ]; then go test ./go/...; fi
	@if [ -f "rust/Cargo.toml" ]; then (cd rust && cargo test); fi
	@if [ -f "python/pyproject.toml" ]; then pytest python/; fi
	@if [ -f "cpp/Makefile" ]; then $(MAKE) -C cpp test; fi

clean:
	@echo "Cleaning build artifacts..."
	@rm -rf dist build *.egg-info bin/
	@if [ -f "cpp/Makefile" ]; then $(MAKE) -C cpp clean; fi

