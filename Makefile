VERSION := $(strip $(shell cat VERSION.txt 2>/dev/null))
$(if $(VERSION),,$(error VERSION.txt is missing or empty))

.PHONY: all setup build build-lib test test-integration verify-standalone version clean

all: build

setup:
	@echo "Setting up local Python virtual environment (.venv)..."
	@if [ ! -x "./.venv/bin/python" ]; then python3 -m venv .venv; fi
	@./.venv/bin/python -m pip install --upgrade pip pytest ruff
	@./.venv/bin/python -m pip install -e "./python[all]"

version:
	@echo $(VERSION)

verify-standalone:
	@echo "Verifying standalone Go build & tests (GOWORK=off)..."
	GOWORK=off go build ./go/...
	GOWORK=off go test ./go/...

build-lib:
	@echo "Ensuring pinned ecosystem CGO libraries in $(HOME)/.bastien/lib..."
	@mkdir -p "$(HOME)/.bastien/lib"
	@set -eu; \
	if [ ! -f "fleet-ffi.lock" ]; then \
		echo "ERROR: fleet-ffi.lock is missing" >&2; \
		exit 1; \
	fi; \
	OS=$$(uname -s); \
	case "$$OS" in \
		Darwin) EXT="dylib" ;; \
		MINGW*|MSYS*|CYGWIN*|Windows_NT) EXT="dll" ;; \
		*) EXT="so" ;; \
	esac; \
	GO_VER=$$(go env GOVERSION | sed 's/^go//'); \
	set -a; . ./fleet-ffi.lock; set +a; \
	retry() { \
		n=0; \
		until "$$@"; do \
			n=$$((n + 1)); \
			if [ "$$n" -ge 3 ]; then return 1; fi; \
			echo "  [RETRY $$n/3] Waiting $$((n * 3))s..." >&2; \
			sleep $$((n * 3)); \
		done; \
	}; \
	ensure_lib() { \
		repo="$$1"; lib="$$2"; pkg="$$3"; sibdir="$$4"; tracked_hdr="$$5"; sha="$$6"; \
		if [ -z "$$sha" ]; then \
			echo "ERROR: missing pinned SHA for $$repo in fleet-ffi.lock" >&2; \
			exit 1; \
		fi; \
		dest="$(HOME)/.bastien/lib/$${lib}.$${EXT}"; \
		hdr="$(HOME)/.bastien/lib/$${lib}.h"; \
		stamp="$(HOME)/.bastien/lib/$${lib}.$${EXT}.stamp"; \
		expected_stamp="$${repo}@$${sha}:go=$${GO_VER}"; \
		if [ -s "$$dest" ] && [ -s "$$hdr" ] && [ -f "$$stamp" ] && [ "$$(cat "$$stamp" 2>/dev/null || true)" = "$$expected_stamp" ] && ! grep -q '\.\./\.\./src/cgo_bridge/' "$$hdr" 2>/dev/null; then \
			echo "  [OK] $$dest verified ($$expected_stamp)"; \
			return 0; \
		fi; \
		if [ -d "../$$repo/.git" ]; then \
			sib_sha=$$(git -C "../$$repo" rev-parse HEAD 2>/dev/null || true); \
			sib_dirty=$$(git -C "../$$repo" status --porcelain --untracked-files=no 2>/dev/null || true); \
			if [ "$$sib_sha" = "$$sha" ] && [ -z "$$sib_dirty" ]; then \
				if [ ! -s "../$$sibdir/$${lib}.$${EXT}" ] || [ ! -s "../$$sibdir/$${lib}.h" ]; then \
					(cd "../$$repo" && GOWORK=off CGO_ENABLED=1 go build -buildmode=c-shared -o "../$$sibdir/$${lib}.$${EXT}" "$$pkg"); \
				fi; \
				if [ -s "../$$sibdir/$${lib}.$${EXT}" ] && [ -s "../$$sibdir/$${lib}.h" ]; then \
					cp -f "../$$sibdir/$${lib}.$${EXT}" "$$dest"; \
					cp -f "../$$sibdir/$${lib}.h" "$$hdr"; \
					if [ "$$OS" = "Darwin" ]; then \
						install_name_tool -id "@rpath/$${lib}.dylib" "$$dest" 2>/dev/null || true; \
					fi; \
					printf '%s\n' "$$expected_stamp" > "$$stamp"; \
					echo "  [OK] Staged exact pinned $$dest from clean sibling ../$$repo ($$expected_stamp)"; \
					return 0; \
				fi; \
			else \
				echo "  [NOTICE] Skipping sibling ../$$repo (HEAD=$${sib_sha:-none}, dirty=$${sib_dirty:+yes}) != pinned $$sha; building exact revision..."; \
			fi; \
		fi; \
		tmp_dir=$$(mktemp -d); \
		mkdir -p "$$tmp_dir/src" "$$tmp_dir/out"; \
		tmp_lib="$$tmp_dir/out/$${lib}.$${EXT}"; \
		tmp_hdr="$$tmp_dir/out/$${lib}.h"; \
		build_ok=0; \
		if [ -d "../$$repo/.git" ] && git -C "../$$repo" cat-file -e "$$sha^{commit}" 2>/dev/null; then \
			echo "  [LOCAL-GIT] Exporting $$lib from local ../$$repo object store @ $$sha..."; \
			if git -C "../$$repo" archive "$$sha" | tar -x -C "$$tmp_dir/src"; then \
				build_ok=1; \
			fi; \
		else \
			echo "  [REMOTE-GIT] Fetching $$lib from Bastien-Antigravity/$$repo@$$sha..."; \
			if git init -q "$$tmp_dir/src" && \
			   retry git -C "$$tmp_dir/src" fetch -q --depth 1 "https://github.com/Bastien-Antigravity/$${repo}.git" "$$sha" && \
			   git -C "$$tmp_dir/src" checkout -q FETCH_HEAD; then \
				build_ok=1; \
			fi; \
		fi; \
		if [ "$$build_ok" -eq 1 ]; then \
			build_ok=0; \
			if ( \
				cd "$$tmp_dir/src" && \
				{ [ ! -f go.sum ] || (retry env GOWORK=off go mod download && GOWORK=off go mod verify); } && \
				GOWORK=off CGO_ENABLED=1 go build -buildmode=c-shared -o "$$tmp_lib" "$$pkg" \
			); then \
				if [ -n "$$tracked_hdr" ] && [ -s "$$tmp_dir/src/$$tracked_hdr" ]; then \
					cp -f "$$tmp_dir/src/$$tracked_hdr" "$$tmp_hdr"; \
				fi; \
				if [ "$$OS" = "Darwin" ]; then \
					install_name_tool -id "@rpath/$${lib}.dylib" "$$tmp_lib" 2>/dev/null || true; \
				fi; \
				if [ -s "$$tmp_lib" ] && [ -s "$$tmp_hdr" ] && ! grep -q '\.\./\.\./src/cgo_bridge/' "$$tmp_hdr" 2>/dev/null; then \
					mv -f "$$tmp_lib" "$$dest" && mv -f "$$tmp_hdr" "$$hdr" && build_ok=1; \
				fi; \
			fi; \
		fi; \
		rm -rf "$$tmp_dir"; \
		if [ "$$build_ok" -ne 1 ]; then \
			rm -f "$$stamp"; \
			echo "ERROR: reproducible FFI build verification failed for $$lib ($$expected_stamp)" >&2; \
			exit 1; \
		fi; \
		printf '%s\n' "$$expected_stamp" > "$$stamp"; \
		echo "  [OK] Built & stamped $$dest ($$expected_stamp)"; \
	}; \
	ensure_lib "distributed-config" "libdistconf" "./cmd/libdistconf" "distributed-config/distconf/libdistconf" "distconf/libdistconf/libdistconf.h" "$$DISTRIBUTED_CONFIG_SHA"; \
	ensure_lib "universal-logger" "libunilog" "./src/cgo_bridge" "universal-logger/libunilog" "libunilog/libunilog.h" "$$UNIVERSAL_LOGGER_SHA"; \
	ensure_lib "safe-socket" "libsafesocket" "./cmd/libsafesocket" "safe-socket/safesock/libsafesocket" "safesock/libsafesocket/libsafesocket.h" "$$SAFE_SOCKET_SHA"

build:
	@echo "Building repository (version $(VERSION))..."
	@if [ -f "go.mod" ]; then GOWORK=off go build ./go/...; fi
	@if [ -f "rust/Cargo.toml" ]; then cargo build --manifest-path rust/Cargo.toml --release --locked; fi
	@if [ -f "cpp/CMakeLists.txt" ]; then cmake -S cpp -B cpp/build -DCMAKE_BUILD_TYPE=Release && cmake --build cpp/build --parallel; fi

test:
	@echo "Running tests (version $(VERSION))..."
	@if [ -f "go.mod" ]; then GOWORK=off go vet ./go/... && GOWORK=off go test -race -count=1 ./go/...; fi
	@if [ -f "rust/Cargo.toml" ]; then cargo test --manifest-path rust/Cargo.toml --locked && cargo test --manifest-path rust/Cargo.toml --features full --locked; fi
	@if [ -f "python/pyproject.toml" ]; then \
		if [ -x "./.venv/bin/python" ]; then \
			./.venv/bin/python -m pytest python/tests; \
		elif [ -x "./python/.venv/bin/python" ]; then \
			./python/.venv/bin/python -m pytest python/tests; \
		elif [ -x "../obsidian-brain/08-Squad-Agent/.venv/bin/python" ]; then \
			../obsidian-brain/08-Squad-Agent/.venv/bin/python -m pytest python/tests; \
		else \
			echo "ERROR: local .venv missing; run 'make setup'" >&2; \
			exit 1; \
		fi; \
	fi
	@if [ -f "cpp/CMakeLists.txt" ]; then cmake -S cpp -B cpp/build -DCMAKE_BUILD_TYPE=Release && cmake --build cpp/build --parallel && ctest --test-dir cpp/build --output-on-failure; fi

test-integration: build-lib
	@echo "Running strict 4-language integration matrix (version $(VERSION))..."
	STRICT_INTEGRATION=true REQUIRE_SAFESOCKET=true GOWORK=off bash ./integration/run_tests.sh

clean:
	@echo "Cleaning build artifacts..."
	@rm -rf dist build *.egg-info bin/ cpp/build

