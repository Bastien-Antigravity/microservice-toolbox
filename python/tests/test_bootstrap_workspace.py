#!/usr/bin/env python
# coding:utf-8

"""
ESSENTIAL PROCESS:
Unit tests validating local-first Python workspace SDK resolution in utils.bootstrap.

DATA FLOW:
1. Input: Mock workspace_root and .venv/lib/python*/site-packages directory trees.
2. Logic: Exercises sync_workspace_python_paths with present and absent local SDK directories,
          lower-priority sys.path entries, and read-only site-packages directories.
3. Output: Pytest assertions on sys.path precedence, _bastien_workspace.pth contents, and fallback.

KEY PARAMETERS:
- None
"""

from pathlib import Path
from sys import path as sysPath

from microservice_toolbox.utils.bootstrap import (
    WORKSPACE_PYTHON_SDK_RELPATHS,
    sync_workspace_python_paths,
)

# -----------------------------------------------------------------------------------------------


def test_sync_workspace_python_paths_prefers_local_over_site_packages(tmp_path, monkeypatch):
    ws_root = tmp_path / "workspace"
    local_toolbox = ws_root / "microservice-toolbox" / "python"
    local_unilog = ws_root / "universal-logger" / "unilog" / "python"
    local_toolbox.mkdir(parents=True, exist_ok=True)
    local_unilog.mkdir(parents=True, exist_ok=True)

    venv_dir = tmp_path / "service" / ".venv"
    site_packages = venv_dir / "lib" / "python3.12" / "site-packages"
    site_packages.mkdir(parents=True, exist_ok=True)

    mock_sys_path = list(sysPath)
    monkeypatch.setattr("microservice_toolbox.utils.bootstrap.sysPath", mock_sys_path)

    active = sync_workspace_python_paths(ws_root, venv_dir=venv_dir)

    toolbox_str = str(local_toolbox.resolve())
    unilog_str = str(local_unilog.resolve())
    site_pkg_str = str(site_packages.resolve())
    absent_distconf_str = str((ws_root / "distributed-config" / "distconf" / "python").resolve())

    assert active == [toolbox_str, unilog_str]
    assert toolbox_str in mock_sys_path
    assert unilog_str in mock_sys_path
    assert site_pkg_str in mock_sys_path
    assert absent_distconf_str not in mock_sys_path

    assert mock_sys_path.index(toolbox_str) < mock_sys_path.index(site_pkg_str)
    assert mock_sys_path.index(unilog_str) < mock_sys_path.index(site_pkg_str)

    pth_file = site_packages / "_bastien_workspace.pth"
    assert pth_file.is_file()
    pth_content = pth_file.read_text(encoding="utf-8")
    assert pth_content.startswith("import os, sys; [sys.path.insert(0, p) for p in [")
    assert "if os.path.isdir(p) and p not in sys.path]" in pth_content
    assert len(pth_content.strip().splitlines()) == 1
    for relpath in WORKSPACE_PYTHON_SDK_RELPATHS:
        assert repr(str((ws_root / relpath).resolve())) in pth_content


# -----------------------------------------------------------------------------------------------


def test_sync_workspace_python_paths_promotes_existing_lower_priority_path(tmp_path, monkeypatch):
    ws_root = tmp_path / "workspace"
    local_distconf = ws_root / "distributed-config" / "distconf" / "python"
    local_distconf.mkdir(parents=True, exist_ok=True)

    venv_dir = tmp_path / "service" / ".venv"
    site_packages = venv_dir / "lib" / "python3.12" / "site-packages"
    site_packages.mkdir(parents=True, exist_ok=True)

    distconf_str = str(local_distconf.resolve())
    site_pkg_str = str(site_packages.resolve())

    # Simulate site-packages initially outranking local workspace path
    mock_sys_path = [site_pkg_str, "/usr/lib/python3.12", distconf_str]
    monkeypatch.setattr("microservice_toolbox.utils.bootstrap.sysPath", mock_sys_path)

    active = sync_workspace_python_paths(ws_root, venv_dir=venv_dir)

    assert active == [distconf_str]
    assert mock_sys_path.count(distconf_str) == 1
    assert mock_sys_path.index(distconf_str) < mock_sys_path.index(site_pkg_str)


# -----------------------------------------------------------------------------------------------


def test_sync_workspace_python_paths_fallback_when_absent(tmp_path, monkeypatch):
    ws_root = tmp_path / "empty_workspace"
    ws_root.mkdir(parents=True, exist_ok=True)

    venv_dir = tmp_path / "service" / ".venv"
    site_packages = venv_dir / "lib" / "python3.12" / "site-packages"
    site_packages.mkdir(parents=True, exist_ok=True)

    mock_sys_path = ["/usr/lib/python3.12"]
    monkeypatch.setattr("microservice_toolbox.utils.bootstrap.sysPath", mock_sys_path)

    active = sync_workspace_python_paths(ws_root, venv_dir=venv_dir)

    site_pkg_str = str(site_packages.resolve())
    assert active == []
    assert site_pkg_str in mock_sys_path
    for relpath in WORKSPACE_PYTHON_SDK_RELPATHS:
        assert str((ws_root / relpath).resolve()) not in mock_sys_path

    pth_file = site_packages / "_bastien_workspace.pth"
    assert pth_file.is_file()


# -----------------------------------------------------------------------------------------------


def test_sync_workspace_python_paths_ignores_readonly_pth_error(tmp_path, monkeypatch):
    ws_root = tmp_path / "workspace"
    local_safesock = ws_root / "safe-socket" / "safesock" / "python"
    local_safesock.mkdir(parents=True, exist_ok=True)

    venv_dir = tmp_path / "service" / ".venv"
    site_packages = venv_dir / "lib" / "python3.12" / "site-packages"
    site_packages.mkdir(parents=True, exist_ok=True)

    def _raise_oserror(self, *args, **kwargs):
        raise OSError("Read-only file system")

    monkeypatch.setattr(Path, "write_text", _raise_oserror)
    mock_sys_path = []
    monkeypatch.setattr("microservice_toolbox.utils.bootstrap.sysPath", mock_sys_path)

    active = sync_workspace_python_paths(ws_root, venv_dir=venv_dir)

    assert active == [str(local_safesock.resolve())]
    assert str(local_safesock.resolve()) in mock_sys_path
    assert str(site_packages.resolve()) in mock_sys_path


# -----------------------------------------------------------------------------------------------


def test_sync_workspace_python_paths_discovers_custom_new_ecosystem_toolbox(tmp_path, monkeypatch):
    ws_root = tmp_path / "my-custom-ecosystem"
    custom_toolbox = ws_root / "quantum-toolbox" / "python"
    custom_toolbox.mkdir(parents=True, exist_ok=True)
    (custom_toolbox / "pyproject.toml").write_text('[project]\nname = "quantum-toolbox"\n', encoding="utf-8")

    venv_dir = tmp_path / "custom-service" / ".venv"
    site_packages = venv_dir / "lib" / "python3.12" / "site-packages"
    site_packages.mkdir(parents=True, exist_ok=True)

    site_pkg_str = str(site_packages.resolve())
    custom_str = str(custom_toolbox.resolve())
    mock_sys_path = [site_pkg_str, "/usr/lib/python3.12"]
    monkeypatch.setattr("microservice_toolbox.utils.bootstrap.sysPath", mock_sys_path)

    active = sync_workspace_python_paths(ws_root, venv_dir=venv_dir)

    assert custom_str in active
    assert mock_sys_path[0] == custom_str
    assert mock_sys_path.index(custom_str) < mock_sys_path.index(site_pkg_str)

    pth_file = site_packages / "_bastien_workspace.pth"
    assert pth_file.is_file()
    pth_content = pth_file.read_text(encoding="utf-8")
    assert repr(custom_str) in pth_content


# -----------------------------------------------------------------------------------------------


def _attach_mock_venv(repo_dir: Path, monkeypatch, bootstrap_mod, *, os_name: str = "posix") -> Path:
    """Creates a simulated local .venv under repo_dir and aligns sysPrefix for unit tests."""
    venv_dir = repo_dir / ".venv"
    py_path = venv_dir / ("Scripts/python.exe" if os_name == "nt" else "bin/python")
    py_path.parent.mkdir(parents=True, exist_ok=True)
    py_path.write_text("#!/bin/sh\n", encoding="utf-8")
    monkeypatch.setattr(bootstrap_mod, "osName", os_name)
    monkeypatch.setattr(bootstrap_mod, "sysPrefix", str(venv_dir.resolve()))
    return py_path


def test_bootstrap_shares_libunilog_for_libdistconf_on_darwin_and_linux(tmp_path, monkeypatch):
    from microservice_toolbox.utils import bootstrap as bootstrap_mod

    repo_dir = tmp_path / "svc"
    repo_dir.mkdir(parents=True)
    (repo_dir / "standalone.yaml").write_text("common:\n  name: test\n", encoding="utf-8")
    entry = repo_dir / "main.py"
    entry.write_text("# entry\n", encoding="utf-8")
    _attach_mock_venv(repo_dir, monkeypatch, bootstrap_mod)

    for plat, fake_unilog in (("darwin", "/opt/lib/libunilog.dylib"), ("linux", "/opt/lib/libunilog.so")):
        fake_env = {}
        monkeypatch.setattr(bootstrap_mod, "sysPlatform", plat)
        monkeypatch.setattr(bootstrap_mod, "osEnviron", fake_env)
        monkeypatch.setattr(bootstrap_mod, "osChdir", lambda _p: None)
        monkeypatch.setattr(bootstrap_mod, "sync_workspace_python_paths", lambda *_a, **_kw: [])
        monkeypatch.setattr(
            bootstrap_mod,
            "resolve_library_path",
            lambda name, _env=None, _u=fake_unilog: _u if name == "libunilog" else "/opt/lib/libdistconf.so",
        )
        bootstrap_mod.bootstrap_microservice(str(entry), app_name="svc")
        assert fake_env["LIBUNILOG_PATH"] == fake_unilog
        assert fake_env["LIBDISTCONF_PATH"] == fake_unilog

        # Explicit LIBDISTCONF_PATH override must be preserved
        explicit_env = {"LIBDISTCONF_PATH": "/custom/libdistconf.so"}
        monkeypatch.setattr(bootstrap_mod, "osEnviron", explicit_env)
        bootstrap_mod.bootstrap_microservice(str(entry), app_name="svc")
        assert explicit_env["LIBDISTCONF_PATH"] == "/custom/libdistconf.so"


# -----------------------------------------------------------------------------------------------


def test_bootstrap_fails_fast_when_venv_missing(tmp_path, monkeypatch):
    import io
    import pytest
    from microservice_toolbox.utils import bootstrap as bootstrap_mod

    repo_dir = tmp_path / "missing_venv_svc"
    repo_dir.mkdir(parents=True)
    (repo_dir / "requirements.txt").write_text("pytest\n", encoding="utf-8")
    entry = repo_dir / "main.py"
    entry.write_text("# entry\n", encoding="utf-8")

    err_buf = io.StringIO()
    monkeypatch.setattr(bootstrap_mod, "osChdir", lambda _p: None)
    monkeypatch.setattr(bootstrap_mod, "resolve_library_path", lambda *_a, **_kw: None)
    monkeypatch.setattr(bootstrap_mod, "osEnviron", {})
    monkeypatch.setattr(bootstrap_mod, "sysStderr", err_buf)

    with pytest.raises(SystemExit) as exc_info:
        bootstrap_mod.bootstrap_microservice(str(entry), app_name="missing_venv_svc")

    assert exc_info.value.code == 1
    assert "make setup" in err_buf.getvalue()
    assert ".venv" in err_buf.getvalue()


# -----------------------------------------------------------------------------------------------


def test_bootstrap_reexecs_into_posix_and_windows_venv(tmp_path, monkeypatch):
    from microservice_toolbox.utils import bootstrap as bootstrap_mod

    for os_name, rel_py in (("posix", "bin/python"), ("nt", "Scripts/python.exe")):
        repo_dir = tmp_path / f"reexec_{os_name}"
        repo_dir.mkdir(parents=True)
        (repo_dir / "requirements.txt").write_text("pytest\n", encoding="utf-8")
        entry = repo_dir / "main.py"
        entry.write_text("# entry\n", encoding="utf-8")
        venv_py = repo_dir / ".venv" / rel_py
        venv_py.parent.mkdir(parents=True, exist_ok=True)
        venv_py.write_text("#!/bin/sh\n", encoding="utf-8")

        fake_env = {"PYTHONPATH": "/polluted/path"}
        exec_calls = []

        def _fake_execl(exe, *args):
            exec_calls.append((exe, args))
            raise RuntimeError("reexec_intercepted")

        monkeypatch.setattr(bootstrap_mod, "osName", os_name)
        monkeypatch.setattr(bootstrap_mod, "osEnviron", fake_env)
        monkeypatch.setattr(bootstrap_mod, "osChdir", lambda _p: None)
        monkeypatch.setattr(bootstrap_mod, "resolve_library_path", lambda *_a, **_kw: None)
        monkeypatch.setattr(bootstrap_mod, "sysPrefix", "/usr/local")
        monkeypatch.setattr(bootstrap_mod, "sysArgv", [str(entry), "--flag"])
        monkeypatch.setattr(bootstrap_mod, "osExecl", _fake_execl)

        try:
            bootstrap_mod.bootstrap_microservice(str(entry), app_name=f"svc_{os_name}")
        except RuntimeError as exc:
            assert str(exc) == "reexec_intercepted"

        assert len(exec_calls) == 1
        assert exec_calls[0][0] == str(venv_py)
        assert "PYTHONPATH" not in fake_env
        assert fake_env["_BASTIEN_VENV_REEXEC"] == str((repo_dir / ".venv").resolve())


# -----------------------------------------------------------------------------------------------


def test_bootstrap_detects_mismatched_interpreter_after_reexec(tmp_path, monkeypatch):
    import io
    import pytest
    from microservice_toolbox.utils import bootstrap as bootstrap_mod

    repo_dir = tmp_path / "loop_guard_svc"
    repo_dir.mkdir(parents=True)
    (repo_dir / "requirements.txt").write_text("pytest\n", encoding="utf-8")
    entry = repo_dir / "main.py"
    entry.write_text("# entry\n", encoding="utf-8")
    venv_py = repo_dir / ".venv" / "bin" / "python"
    venv_py.parent.mkdir(parents=True, exist_ok=True)
    venv_py.write_text("#!/bin/sh\n", encoding="utf-8")

    err_buf = io.StringIO()
    expected_prefix = str((repo_dir / ".venv").resolve())
    monkeypatch.setattr(bootstrap_mod, "osName", "posix")
    monkeypatch.setattr(bootstrap_mod, "osEnviron", {"_BASTIEN_VENV_REEXEC": expected_prefix})
    monkeypatch.setattr(bootstrap_mod, "osChdir", lambda _p: None)
    monkeypatch.setattr(bootstrap_mod, "resolve_library_path", lambda *_a, **_kw: None)
    monkeypatch.setattr(bootstrap_mod, "sysPrefix", "/usr/local")
    monkeypatch.setattr(bootstrap_mod, "sysStderr", err_buf)

    with pytest.raises(SystemExit) as exc_info:
        bootstrap_mod.bootstrap_microservice(str(entry), app_name="loop_guard_svc")

    assert exc_info.value.code == 1
    assert "after re-exec" in err_buf.getvalue()


# -----------------------------------------------------------------------------------------------


def test_init_microservice_rejects_empty_app_name_and_missing_libunilog(tmp_path, monkeypatch):
    import pytest
    from microservice_toolbox.utils import init as init_mod

    with pytest.raises(ValueError, match="non-empty app_name"):
        init_mod.init_microservice("   ")

    entry = tmp_path / "svc" / "main.py"
    entry.parent.mkdir(parents=True)
    entry.write_text("# entry\n", encoding="utf-8")
    monkeypatch.setattr(init_mod, "bootstrap_microservice", lambda *_a, **_kw: None)
    monkeypatch.setattr(init_mod, "resolve_library_path", lambda *_a, **_kw: None)

    with pytest.raises(RuntimeError, match="libunilog"):
        init_mod.init_microservice("demo-svc", file_path=str(entry))


# -----------------------------------------------------------------------------------------------


def test_init_microservice_resolves_profile_and_logger_dynamically(tmp_path, monkeypatch):
    from microservice_toolbox.utils import init as init_mod

    repo_dir = tmp_path / "dyn_svc"
    repo_dir.mkdir(parents=True)
    (repo_dir / "requirements.txt").write_text("# deps\n", encoding="utf-8")
    entry = repo_dir / "main.py"
    entry.write_text("# entry\n", encoding="utf-8")

    captured = []

    class _FakeConfig:
        def __init__(self, profile):
            self.profile = profile
            self.data = {}
            self._handle = 7
            self.bound_logger = None

        def get_service_name(self):
            return ""

        def get_version(self):
            return "1.2.3"

        def set_logger(self, logger):
            self.bound_logger = logger

    class _FakeLogger:
        def __init__(self, **kwargs):
            self.kwargs = kwargs
            self.infos = []

        def info(self, msg):
            self.infos.append(msg)

        def error(self, msg):
            self.infos.append(msg)

    monkeypatch.setattr(init_mod, "resolve_library_path", lambda *_a, **_kw: "/opt/libunilog.dylib")
    monkeypatch.setattr(init_mod, "bootstrap_microservice", lambda *_a, **_kw: None)
    monkeypatch.setattr(init_mod, "load_libdistconf", lambda: None)
    monkeypatch.setattr(init_mod, "bind_mission_from_env", lambda _logger: None)
    monkeypatch.setattr(init_mod, "configure_from_config", lambda *_a, **_kw: None)

    def _fake_load_config(profile, specific_flags=None, input_args=None):
        cfg = _FakeConfig(profile)
        captured.append(("config", profile, specific_flags, input_args))
        return cfg

    def _fake_unilog(**kwargs):
        lg = _FakeLogger(**kwargs)
        captured.append(("logger", kwargs["logger_profile"], kwargs["log_level"]))
        return lg

    monkeypatch.setattr(init_mod, "load_config", _fake_load_config)
    monkeypatch.setattr(init_mod, "UniLog", _fake_unilog)

    # 1. Host default -> standalone + standard + info
    monkeypatch.setattr(init_mod, "osEnviron", {})
    cfg1, lg1 = init_mod.init_microservice("dyn-svc", file_path=str(entry))
    assert cfg1.profile == "standalone"
    assert lg1.kwargs["logger_profile"] == "standard"
    assert lg1.kwargs["log_level"] == "info"
    assert cfg1.data["common"]["name"] == "dyn-svc"
    assert any("1.2.3" in line for line in lg1.infos)

    # 2. Docker with production.yaml -> production + cloud
    (repo_dir / "production.yaml").write_text("common:\n  name: dyn-svc\n", encoding="utf-8")
    monkeypatch.setattr(init_mod, "osEnviron", {"DOCKER_ENV": "true"})
    cfg2, lg2 = init_mod.init_microservice("dyn-svc", file_path=str(entry))
    assert cfg2.profile == "production"
    assert lg2.kwargs["logger_profile"] == "cloud"

    # 3. Explicit CONFIG_PROFILE + LOG_LEVEL override
    monkeypatch.setattr(init_mod, "osEnviron", {"DOCKER_ENV": "true", "CONFIG_PROFILE": "staging", "LOG_LEVEL": "WARNING"})
    cfg3, lg3 = init_mod.init_microservice("dyn-svc", file_path=str(entry))
    assert cfg3.profile == "staging"
    assert lg3.kwargs["log_level"] == "warning"

    # 4. Docker with config/production.yaml or CONFIG_PATH -> production
    (repo_dir / "production.yaml").unlink()
    (repo_dir / "config").mkdir(parents=True, exist_ok=True)
    (repo_dir / "config" / "production.yaml").write_text("common:\n  name: dyn-svc\n", encoding="utf-8")
    monkeypatch.setattr(init_mod, "osEnviron", {"DOCKER_ENV": "true"})
    cfg4, _ = init_mod.init_microservice("dyn-svc", file_path=str(entry))
    assert cfg4.profile == "production"

    (repo_dir / "config" / "production.yaml").unlink()
    monkeypatch.setattr(init_mod, "osEnviron", {"DOCKER_ENV": "true", "CONFIG_PATH": "/etc/bastien/prod.yaml"})
    cfg5, _ = init_mod.init_microservice("dyn-svc", file_path=str(entry))
    assert cfg5.profile == "production"


# -----------------------------------------------------------------------------------------------


def test_discover_repo_root_prefers_repo_venv_over_nested_python_manifest(tmp_path):
    from microservice_toolbox.utils.bootstrap import discover_repo_root

    # Polyglot repo with .git and .venv at root, plus nested python/pyproject.toml
    repo_root = tmp_path / "polyglot-repo"
    (repo_root / ".git").mkdir(parents=True)
    (repo_root / ".venv").mkdir(parents=True)
    nested_tests = repo_root / "python" / "tests"
    nested_tests.mkdir(parents=True)
    (repo_root / "python" / "pyproject.toml").write_text('[project]\nname = "demo"\n', encoding="utf-8")

    assert discover_repo_root(str(nested_tests)) == repo_root.resolve()

    # Submodule/standalone repo without .venv must NOT escape past its own .git boundary
    outer_ws = tmp_path / "outer-workspace"
    (outer_ws / ".venv").mkdir(parents=True)
    inner_repo = outer_ws / "inner-svc"
    (inner_repo / ".git").mkdir(parents=True)
    (inner_repo / "python").mkdir(parents=True)
    (inner_repo / "python" / "pyproject.toml").write_text('[project]\nname = "inner"\n', encoding="utf-8")

    assert discover_repo_root(str(inner_repo / "python")) == (inner_repo / "python").resolve()
    assert discover_repo_root(str(inner_repo)) == inner_repo.resolve()


# -----------------------------------------------------------------------------------------------


def test_bootstrap_microservice_is_idempotent_in_same_process(tmp_path, monkeypatch):
    from microservice_toolbox.utils import bootstrap as bootstrap_mod

    repo_dir = tmp_path / "idempotent_svc"
    repo_dir.mkdir(parents=True)
    (repo_dir / "requirements.txt").write_text("pytest\n", encoding="utf-8")
    entry = repo_dir / "main.py"
    entry.write_text("# entry\n", encoding="utf-8")
    _attach_mock_venv(repo_dir, monkeypatch, bootstrap_mod)

    sync_calls = []
    fake_env = {"PATH": "/usr/bin"}
    monkeypatch.setattr(bootstrap_mod, "osEnviron", fake_env)
    monkeypatch.setattr(bootstrap_mod, "osChdir", lambda _p: None)
    monkeypatch.setattr(bootstrap_mod, "resolve_library_path", lambda *_a, **_kw: None)
    monkeypatch.setattr(
        bootstrap_mod,
        "sync_workspace_python_paths",
        lambda *args, **kwargs: sync_calls.append(args) or [],
    )

    bootstrap_mod.bootstrap_microservice(str(entry), app_name="idempotent_svc")
    first_path = fake_env["PATH"]
    bootstrap_mod.bootstrap_microservice(str(entry), app_name="idempotent_svc")

    assert len(sync_calls) == 1
    assert fake_env["PATH"] == first_path
