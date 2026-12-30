#!/usr/bin/env python
# coding:utf-8

"""
ESSENTIAL PROCESS:
Bootstrapping utilities for running Python processes in the Bastien-Antigravity ecosystem.
Manages automatic virtualenv re-execution, library path injections, and directory redirection.

DATA FLOW:
1. Input: Script execution directory and operating system environment variables.
2. Logic: Traverses directory tree to resolve obsidian-brain vault root and nearest .venv.
3. Output: Aligned sys.path, prepended PATH entries, and validated Python interpreter paths.

KEY PARAMETERS:
- start_dir: Base directory path to begin walking up toward the vault root.
"""

from os import (
    chdir as osChdir,
    environ as osEnviron,
    execl as osExecl,
    getpid as osGetpid,
    name as osName,
    pathsep as osPathsep,
)
from pathlib import Path as pathPath
from sys import (
    argv as sysArgv,
    base_prefix as sysBasePrefix,
    executable as sysExecutable,
    exit as sysExit,
    path as sysPath,
    platform as sysPlatform,
    prefix as sysPrefix,
    stderr as sysStderr,
)
from typing import Optional as typeOptional, Set as typeSet, Tuple as typeTuple

from microservice_toolbox.utils.lib_loader import resolve_library_path

# -----------------------------------------------------------------------------------------------

WORKSPACE_PYTHON_SDK_RELPATHS = (
    "microservice-toolbox/python",
    "universal-logger/unilog/python",
    "distributed-config/distconf/python",
    "safe-socket/safesock/python",
    "notif-server/notif/python",
)

_REPO_ROOT_MARKERS = (
    ".venv",
    "pyproject.toml",
    "requirements.txt",
    "requirements-ci.txt",
    "setup.py",
    ".git",
    "go.mod",
    "Cargo.toml",
    "standalone.yaml",
)

_bootstrapped_roots: typeSet[typeTuple[int, str]] = set()

# -----------------------------------------------------------------------------------------------


def sync_workspace_python_paths(workspace_root: pathPath, venv_dir: pathPath = None) -> list:
    """Synchronize local-first workspace Python SDK paths onto sys.path and venv .pth hooks.

    1. Locates .venv/lib/python*/site-packages (if venv_dir exists) and ensures it is on sys.path.
    2. Writes/updates _bastien_workspace.pth in site-packages with a safe 1-line startup hook.
    3. Prepends any candidate workspace SDK directories that exist on disk to sys.path index 0
       so local workspace source code always takes priority over site-packages while falling
       back automatically to site-packages when a local SDK directory does not exist.
    """
    ws_root = pathPath(workspace_root).resolve()
    candidate_paths = []
    seen_paths = set()

    def _add_candidate(path: pathPath) -> None:
        resolved = path.resolve()
        key = str(resolved)
        if key not in seen_paths:
            seen_paths.add(key)
            candidate_paths.append(resolved)

    for relpath in WORKSPACE_PYTHON_SDK_RELPATHS:
        _add_candidate(ws_root / relpath)

    if ws_root.is_dir():
        try:
            repo_dirs = sorted(
                (d for d in ws_root.iterdir() if d.is_dir() and not d.name.startswith(".")),
                key=lambda p: p.name,
            )
        except OSError:
            repo_dirs = []
        for repo_dir in repo_dirs:
            direct_py = repo_dir / "python"
            if (direct_py / "pyproject.toml").is_file() or (direct_py / "setup.py").is_file():
                _add_candidate(direct_py)
            try:
                sub_dirs = sorted(
                    (d for d in repo_dir.iterdir() if d.is_dir() and not d.name.startswith(".")),
                    key=lambda p: p.name,
                )
            except OSError:
                sub_dirs = []
            for sub_dir in sub_dirs:
                nested_py = sub_dir / "python"
                if (nested_py / "pyproject.toml").is_file() or (nested_py / "setup.py").is_file():
                    _add_candidate(nested_py)

    candidate_strs = [str(p) for p in candidate_paths]

    if venv_dir is not None:
        venv_path = pathPath(venv_dir)
        site_packages_dir = None
        venv_lib_dir = venv_path / "lib"
        if venv_lib_dir.exists():
            for py_dir in sorted(venv_lib_dir.glob("python*")):
                sp = py_dir / "site-packages"
                if sp.exists() and sp.is_dir():
                    site_packages_dir = sp
                    break
        if site_packages_dir is None:
            win_sp = venv_path / "Lib" / "site-packages"
            if win_sp.exists() and win_sp.is_dir():
                site_packages_dir = win_sp

        if site_packages_dir is not None:
            site_pkg_str = str(site_packages_dir.resolve())
            if site_pkg_str not in sysPath:
                sysPath.insert(0, site_pkg_str)

            pth_file = site_packages_dir / "_bastien_workspace.pth"
            pth_line = (
                f"import os, sys; [sys.path.insert(0, p) for p in {repr(candidate_strs)} "
                f"if os.path.isdir(p) and p not in sys.path]\n"
            )
            try:
                if not pth_file.exists() or pth_file.read_text(encoding="utf-8") != pth_line:
                    pth_file.write_text(pth_line, encoding="utf-8")
            except OSError as exc:
                sysStderr.write(f"bootstrap : unable to write {pth_file}: {exc}\n")

    active_paths = []
    for path in reversed(candidate_paths):
        if path.is_dir():
            path_str = str(path)
            while path_str in sysPath:
                sysPath.remove(path_str)
            sysPath.insert(0, path_str)
            active_paths.insert(0, path_str)

    return active_paths


# -----------------------------------------------------------------------------------------------


def discover_repo_root(start_dir: str) -> pathPath:
    """Walk bottom-up from start_dir to locate the owning repository root.

    Stops at the nearest .venv or .git boundary. If a nested subpackage manifest
    (e.g. python/pyproject.toml) is encountered before an ancestor .venv inside
    the same .git repository, prefers that owning repository root so local
    virtual environments at the repo root are resolved deterministically.
    """
    start_path = pathPath(start_dir).resolve()
    current = start_path if start_path.is_dir() else start_path.parent
    first_candidate: typeOptional[pathPath] = None
    for parent in [current] + list(current.parents):
        has_venv = (parent / ".venv").exists()
        has_git = (parent / ".git").exists()
        if first_candidate is None:
            if has_venv or has_git:
                return parent
            if any((parent / marker).exists() for marker in _REPO_ROOT_MARKERS):
                first_candidate = parent
        else:
            if has_venv:
                return parent
            if has_git:
                return first_candidate
    return first_candidate if first_candidate is not None else current


# -----------------------------------------------------------------------------------------------


def resolve_venv_python(venv_dir: pathPath) -> typeOptional[pathPath]:
    """Resolve the runnable Python executable inside venv_dir across POSIX and Windows."""
    candidates = (
        (venv_dir / "Scripts" / "python.exe",)
        if osName == "nt"
        else (venv_dir / "bin" / "python", venv_dir / "bin" / "python3")
    )
    for cand in candidates:
        if cand.is_file():
            return cand
    return None


# -----------------------------------------------------------------------------------------------


def find_vault_root(start_dir: str) -> pathPath:
    """Walk up from the start directory until the vault root (obsidian-brain) is found.
    Identifies the vault by the presence of '08-Squad-Agent' or '00-AI-Orchestration' subdirectories."""
    current = pathPath(start_dir).resolve()
    for parent in [current] + list(current.parents):
        if (parent / "08-Squad-Agent").is_dir() and (parent / "00-AI-Orchestration").is_dir():
            return parent
    return discover_repo_root(start_dir)


# -----------------------------------------------------------------------------------------------


def get_venv_python(repo_root: pathPath) -> str:
    """Return the expected virtualenv python executable path for the current OS."""
    venv_dir = repo_root / ".venv"
    resolved = resolve_venv_python(venv_dir)
    if resolved is not None:
        return str(resolved)
    if osName == "nt":
        return str(venv_dir / "Scripts" / "python.exe")
    return str(venv_dir / "bin" / "python")


# -----------------------------------------------------------------------------------------------


def _enforce_local_venv(*, repo_root: pathPath, app_name: str) -> pathPath:
    """Verify <repo_root>/.venv exists, re-exec into it when needed, and validate active sys.prefix."""
    venv_dir = repo_root / ".venv"
    venv_py = resolve_venv_python(venv_dir)

    if venv_py is None and (venv_dir / "pyvenv.cfg").is_file() and sysPrefix != sysBasePrefix:
        active_venv = pathPath(sysPrefix).resolve()
        active_py = resolve_venv_python(active_venv)
        if active_py is not None:
            venv_dir = active_venv
            venv_py = active_py

    if venv_py is None:
        sysStderr.write(
            f"ERROR [{app_name}]: Local Python virtual environment not found at {venv_dir}. "
            f"Run 'make setup' (or 'python3 -m venv .venv && .venv/bin/python -m pip install -r requirements.txt') in {repo_root}.\n"
        )
        sysExit(1)

    expected_prefix = venv_dir.resolve()
    active_prefix = pathPath(sysPrefix).resolve()
    if active_prefix != expected_prefix:
        if osEnviron.get("_BASTIEN_VENV_REEXEC") == str(expected_prefix):
            sysStderr.write(
                f"ERROR [{app_name}]: Interpreter '{sysExecutable}' (prefix={active_prefix}) "
                f"is not inside expected virtualenv '{expected_prefix}' after re-exec.\n"
            )
            sysExit(1)
        osEnviron["_BASTIEN_VENV_REEXEC"] = str(expected_prefix)
        osEnviron.pop("PYTHONPATH", None)
        osExecl(str(venv_py), str(venv_py), *sysArgv)

    osEnviron.pop("_BASTIEN_VENV_REEXEC", None)
    return venv_dir


# -----------------------------------------------------------------------------------------------


def ensure_virtualenv(start_dir: str) -> pathPath:
    """Re-launch the current script using the repository's local virtualenv Python (fail-fast if missing).
    Returns the vault root (obsidian-brain), not necessarily the repository root."""
    repo_root = discover_repo_root(start_dir)
    _enforce_local_venv(repo_root=repo_root, app_name=repo_root.name)
    return find_vault_root(start_dir)


# -----------------------------------------------------------------------------------------------


def prepend_venv_bin(repo_root: pathPath) -> None:
    """Ensure the repository virtualenv bin/Scripts directory is on PATH without duplicating entries."""
    if osName == "nt":
        venv_bin = repo_root / ".venv" / "Scripts"
    else:
        venv_bin = repo_root / ".venv" / "bin"
    if venv_bin.exists():
        venv_bin_str = str(venv_bin)
        existing_entries = [p for p in osEnviron.get("PATH", "").split(osPathsep) if p]
        if not existing_entries or existing_entries[0] != venv_bin_str:
            deduped = [venv_bin_str] + [p for p in existing_entries if p != venv_bin_str]
            osEnviron["PATH"] = osPathsep.join(deduped)


# -----------------------------------------------------------------------------------------------


def ensure_import_paths(script_dir: pathPath, vault_root: pathPath) -> None:
    """Ensure the script directory and vault root are available on sys.path."""
    for path in (script_dir, vault_root):
        path_str = str(path)
        if path_str not in sysPath:
            sysPath.append(path_str)


# -----------------------------------------------------------------------------------------------


def redirect_working_directory(target_dir: pathPath) -> pathPath:
    """Redirects the current working directory to the target directory reliably."""
    target = pathPath(target_dir).resolve()
    if target.exists() and target.is_dir():
        osChdir(target)
    return target


# -----------------------------------------------------------------------------------------------


def bootstrap_microservice(file_path: str, app_name: str = "app") -> None:
    """
    Hardened bootstrapper for Python microservices.
    1. Resolves the owning repository root containing manifests, .git, standalone.yaml, or .venv.
    2. Normalizes the current working directory to the repo root.
    3. Resolves and aligns the dynamic library (libunilog/libdistconf) before interpreter re-exec.
    4. Enforces local <repo_root>/.venv existence, re-executes when needed, and verifies sys.prefix.
    5. Synchronizes virtualenv site-packages, _bastien_workspace.pth, and local-first workspace SDK paths.
    """
    # Resolve sys.argv[0] to an absolute path before changing the directory
    if sysArgv and sysArgv[0]:
        sysArgv[0] = str(pathPath(sysArgv[0]).resolve())

    # Resolve owning repository root deterministically (stops at submodule/app root)
    script_dir = pathPath(file_path).resolve().parent
    repo_root = discover_repo_root(str(script_dir))

    # Idempotent fast-path when bootstrap_microservice was already completed in this process
    bootstrap_key = (osGetpid(), str(repo_root))
    expected_venv = (repo_root / ".venv").resolve()
    if (
        bootstrap_key in _bootstrapped_roots
        and osEnviron.get("GODEBUG") == "cgocheck=0"
        and pathPath(sysPrefix).resolve() == expected_venv
    ):
        return

    # Redirect working directory to repo root
    if repo_root.exists() and repo_root.is_dir():
        osChdir(repo_root)

    # Find workspace root (check BASTIEN_CORE_ROOT first for external L3/L4/L5 domain services,
    # otherwise walk up until we find universal-logger, microservice-toolbox, go.work, .cargo/config.toml, or *.code-workspace)
    core_root_env = osEnviron.get("BASTIEN_CORE_ROOT", "").strip()
    core_root = pathPath(core_root_env).expanduser().resolve() if core_root_env else None
    if core_root is not None and (core_root / "microservice-toolbox").is_dir():
        workspace_root = core_root
    else:
        workspace_root = repo_root.parent
        for parent in [repo_root] + list(repo_root.parents):
            if (
                (parent / "universal-logger").is_dir()
                or (parent / "microservice-toolbox").is_dir()
                or (parent / "go.work").is_file()
                or (parent / ".cargo" / "config.toml").is_file()
                or any(parent.glob("*.code-workspace"))
            ):
                workspace_root = parent
                break

    # 1. Align dynamic library paths using the single source of truth in utils.lib_loader
    osEnviron["GODEBUG"] = "cgocheck=0"

    # 1.1 Prevent multi-threaded fork crashes (gRPC pthread_atfork handlers on macOS/Linux)
    # Child subprocesses (execve) do not need gRPC thread pools, avoiding macOS SIGILL & Linux fork deadlocks.
    osEnviron["GRPC_ENABLE_FORK_SUPPORT"] = "0"
    if sysPlatform == "darwin":
        osEnviron["OBJC_DISABLE_INITIALIZE_FORK_SAFETY"] = "YES"

    unilog_path = resolve_library_path("libunilog", "LIBUNILOG_PATH")
    if unilog_path:
        osEnviron["LIBUNILOG_PATH"] = unilog_path
        if sysPlatform in ("darwin", "linux") and not osEnviron.get("LIBDISTCONF_PATH"):
            # Share consolidated libunilog (re-exports DistConf_* C ABI) on macOS & Linux
            # to avoid dual Go runtime initialization and keep AppConfig/UniLog handles in one FacadeStore
            osEnviron["LIBDISTCONF_PATH"] = unilog_path

    if not osEnviron.get("LIBDISTCONF_PATH"):
        distconf_path = resolve_library_path("libdistconf", "LIBDISTCONF_PATH")
        if distconf_path:
            osEnviron["LIBDISTCONF_PATH"] = distconf_path

    # 2. Enforce local repository virtual environment (fail-fast if missing, re-exec if inactive)
    _venv_dir = _enforce_local_venv(repo_root=repo_root, app_name=app_name)

    # Prepend virtualenv bin/Scripts to PATH without duplicates
    venv_bin = _venv_dir / ("Scripts" if osName == "nt" else "bin")
    if venv_bin.exists():
        venv_bin_str = str(venv_bin)
        existing_entries = [p for p in osEnviron.get("PATH", "").split(osPathsep) if p]
        if not existing_entries or existing_entries[0] != venv_bin_str:
            deduped = [venv_bin_str] + [p for p in existing_entries if p != venv_bin_str]
            osEnviron["PATH"] = osPathsep.join(deduped)

    # 3. Synchronize virtualenv site-packages, .pth workspace hook, and local-first SDK priority
    sync_workspace_python_paths(workspace_root, venv_dir=_venv_dir)
    if core_root is not None and core_root.resolve() != workspace_root.resolve():
        sync_workspace_python_paths(core_root, venv_dir=None)

    for repo_path in (repo_root, repo_root / "src"):
        if repo_path.is_dir():
            path_str = str(repo_path.resolve())
            while path_str in sysPath:
                sysPath.remove(path_str)
            sysPath.insert(0, path_str)

    _bootstrapped_roots.add(bootstrap_key)




