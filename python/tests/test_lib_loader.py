#!/usr/bin/env python
# coding:utf-8

"""
ESSENTIAL PROCESS:
Unit tests validating the unified CGO dynamic library loader (utils.lib_loader),
C ABI v1 verification for libdistconf, lazy library loading, and unilog SSoT delegation.

DATA FLOW:
1. Input: Dynamic libraries on host/workspace filesystem.
2. Logic: Verifies path resolution, libdistconf C ABI v1 bindings, lazy loader access,
          and that UniLog delegates directly to universal-logger SSoT.
3. Output: Pytest assertions on ctypes.CDLL instances and exported symbols.

KEY PARAMETERS:
- None
"""

import os
import sys

from microservice_toolbox.utils.lib_loader import (
    DISTCONF_ABI_VERSION,
    get_platform_extension,
    load_libdistconf,
    resolve_library_path,
)


def test_platform_extension():
    ext = get_platform_extension()
    if sys.platform == "darwin":
        assert ext == ".dylib"
    elif sys.platform == "win32":
        assert ext == ".dll"
    else:
        assert ext == ".so"


def test_resolve_library_path():
    distconf_path = resolve_library_path("libdistconf")
    assert distconf_path is not None
    assert os.path.exists(distconf_path)
    assert "libdistconf" in distconf_path


def test_load_libdistconf_abi_v1():
    import subprocess

    handle = load_libdistconf()
    assert handle is not None
    assert hasattr(handle, "DistConf_New")
    assert hasattr(handle, "DistConf_Close")
    assert hasattr(handle, "DistConf_Get")
    assert hasattr(handle, "DistConf_GetRESTAddress")
    if hasattr(handle, "DistConf_GetABIVersion"):
        assert handle.DistConf_GetABIVersion() == DISTCONF_ABI_VERSION

    # Verify standalone libdistconf.dylib C ABI v1 symbols in a clean process (without libunilog loaded)
    check_code = (
        "from microservice_toolbox.utils.lib_loader import DISTCONF_ABI_VERSION, load_libdistconf; "
        "h = load_libdistconf(); "
        "assert h is not None; "
        "assert h.DistConf_GetABIVersion() == DISTCONF_ABI_VERSION; "
        "assert hasattr(h, 'DistConf_GetLastErrorCode'); "
        "assert hasattr(h, 'DistConf_IsValid')"
    )
    res = subprocess.run([sys.executable, "-c", check_code], capture_output=True, text=True, timeout=15)
    assert res.returncode == 0, f"standalone libdistconf ABI v1 check failed: {res.stderr}"


def test_direct_module_integrations():
    import microservice_toolbox.config.loader as cfg_loader
    import microservice_toolbox.logger.facade as log_facade
    from unilog import UniLog as UpstreamUniLog

    lib = cfg_loader._get_distconf_lib()
    assert lib is not None
    assert hasattr(lib, "DistConf_New")
    # Facade must delegate directly to upstream universal-logger SSoT (no wrapper frame)
    assert log_facade.UniLog is UpstreamUniLog


def test_utils_exports():
    from microservice_toolbox.utils import (
        load_libdistconf as lld,
        resolve_library_path as rlp,
    )
    assert rlp is resolve_library_path
    assert lld is load_libdistconf


def test_resolve_library_path_bastien_core_root(tmp_path, monkeypatch):
    ext = get_platform_extension()
    core_root = tmp_path / "core_ecosystem"

    unilog_bin = core_root / "universal-logger" / "bin" / f"libunilog{ext}"
    unilog_bin.parent.mkdir(parents=True, exist_ok=True)
    unilog_bin.write_bytes(b"stub-unilog")

    safesock_root = core_root / "safe-socket" / f"libsafesocket{ext}"
    safesock_root.parent.mkdir(parents=True, exist_ok=True)
    safesock_root.write_bytes(b"stub-safesocket")

    distconf_bin = core_root / "distributed-config" / "bin" / f"libdistconf{ext}"
    distconf_bin.parent.mkdir(parents=True, exist_ok=True)
    distconf_bin.write_bytes(b"stub-distconf")

    monkeypatch.setenv("BASTIEN_CORE_ROOT", str(core_root))
    monkeypatch.delenv("LIBUNILOG_PATH", raising=False)
    monkeypatch.delenv("LIBSAFESOCKET_PATH", raising=False)
    monkeypatch.delenv("LIBDISTCONF_PATH", raising=False)

    assert resolve_library_path("libunilog", "LIBUNILOG_PATH") == str(unilog_bin.resolve())
    assert resolve_library_path("libsafesocket", "LIBSAFESOCKET_PATH") == str(safesock_root.resolve())
    assert resolve_library_path("libdistconf", "LIBDISTCONF_PATH") == str(distconf_bin.resolve())

    # Priority 1 explicit override still takes precedence over BASTIEN_CORE_ROOT
    explicit = tmp_path / f"override_libunilog{ext}"
    explicit.write_bytes(b"override")
    monkeypatch.setenv("LIBUNILOG_PATH", str(explicit))
    assert resolve_library_path("libunilog", "LIBUNILOG_PATH") == str(explicit.resolve())


def test_bootstrap_microservice_bastien_core_root(tmp_path, monkeypatch):
    from microservice_toolbox.utils import bootstrap as bootstrap_mod
    from microservice_toolbox.utils.bootstrap import bootstrap_microservice

    ext = get_platform_extension()
    core_root = tmp_path / "core_ecosystem"
    core_py = core_root / "microservice-toolbox" / "python"
    core_py.mkdir(parents=True, exist_ok=True)
    unilog_bin = core_root / "universal-logger" / "bin" / f"libunilog{ext}"
    unilog_bin.parent.mkdir(parents=True, exist_ok=True)
    unilog_bin.write_bytes(b"stub-unilog")
    distconf_bin = core_root / "distributed-config" / "bin" / f"libdistconf{ext}"
    distconf_bin.parent.mkdir(parents=True, exist_ok=True)
    distconf_bin.write_bytes(b"stub-distconf")

    domain_service = tmp_path / "external_domain" / "my_service"
    domain_service.mkdir(parents=True, exist_ok=True)
    (domain_service / "standalone.yaml").write_text("common:\n  name: my_service\n", encoding="utf-8")
    entry_file = domain_service / "main.py"
    entry_file.write_text("# stub\n", encoding="utf-8")

    venv_dir = domain_service / ".venv"
    venv_py = venv_dir / ("Scripts/python.exe" if os.name == "nt" else "bin/python")
    venv_py.parent.mkdir(parents=True, exist_ok=True)
    venv_py.write_text("#!/bin/sh\n", encoding="utf-8")

    monkeypatch.chdir(tmp_path)
    monkeypatch.setenv("BASTIEN_CORE_ROOT", str(core_root))
    monkeypatch.delenv("LIBUNILOG_PATH", raising=False)
    monkeypatch.delenv("LIBDISTCONF_PATH", raising=False)
    monkeypatch.delenv("GODEBUG", raising=False)
    monkeypatch.delenv("GRPC_ENABLE_FORK_SUPPORT", raising=False)
    monkeypatch.delenv("OBJC_DISABLE_INITIALIZE_FORK_SAFETY", raising=False)
    monkeypatch.setattr(sys, "argv", [str(entry_file)])
    monkeypatch.setattr(bootstrap_mod, "sysPrefix", str(venv_dir.resolve()))

    orig_sys_path = list(sys.path)
    try:
        bootstrap_microservice(str(entry_file), app_name="my_service")
        assert str(core_py.resolve()) in sys.path
        assert os.environ.get("LIBUNILOG_PATH") == str(unilog_bin.resolve())
    finally:
        sys.path[:] = orig_sys_path


def test_resolve_library_path_bastien_home_lib(tmp_path, monkeypatch):
    from pathlib import Path as pathPath

    ext = get_platform_extension()
    fake_home = tmp_path / "home"
    bastien_lib = fake_home / ".bastien" / "lib"
    bastien_lib.mkdir(parents=True, exist_ok=True)

    unilog_lib = bastien_lib / f"libunilog{ext}"
    unilog_lib.write_bytes(b"stub-unilog-home")
    distconf_lib = bastien_lib / f"libdistconf{ext}"
    distconf_lib.write_bytes(b"stub-distconf-home")

    monkeypatch.setattr(pathPath, "home", classmethod(lambda cls: fake_home))
    monkeypatch.setattr("microservice_toolbox.utils.lib_loader.sysPrefix", sys.base_prefix)
    monkeypatch.delenv("BASTIEN_CORE_ROOT", raising=False)
    monkeypatch.delenv("LIBUNILOG_PATH", raising=False)
    monkeypatch.delenv("LIBDISTCONF_PATH", raising=False)

    assert resolve_library_path("libunilog", "LIBUNILOG_PATH") == str(unilog_lib.resolve())
    assert resolve_library_path("libdistconf", "LIBDISTCONF_PATH") == str(distconf_lib.resolve())

    # Priority 1 explicit override takes precedence over ~/.bastien/lib
    explicit = tmp_path / f"explicit_libunilog{ext}"
    explicit.write_bytes(b"explicit-override")
    monkeypatch.setenv("LIBUNILOG_PATH", str(explicit))
    assert resolve_library_path("libunilog", "LIBUNILOG_PATH") == str(explicit.resolve())
