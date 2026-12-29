#!/usr/bin/env python
# coding:utf-8

"""
ESSENTIAL PROCESS:
Dynamic shared library loader and CGO bridge initializer for microservice-toolbox.
Resolves cross-platform binary paths (.dylib, .so, .dll) across repository layouts,
virtualenv site-packages, and fallback search paths with strict C ABI v1 verification.
Failure Policy: Returns None if library is absent; raises RuntimeError on ABI version mismatch.

DATA FLOW:
1. Input: Library identifier string ("libunilog", "libdistconf", "libnotif", "libsafesocket").
2. Logic: Priority search across explicit environment overrides -> BASTIEN_CORE_ROOT ->
   package-internal dirs -> venv site-packages -> ~/.bastien/lib -> sibling workspaces -> OS paths.
3. Output: Fully typed ctypesCDLL handles with standardized C ABI v1 function signatures.

KEY PARAMETERS:
- LIBDISTCONF_PATH: Environment variable overriding the libdistconf binary search path.
- LIBNOTIF_PATH: Environment variable overriding the libnotif binary search path.
"""

from ctypes import (
    CDLL as ctypesCDLL,
    CFUNCTYPE as ctypesCFUNCTYPE,
    c_char_p as ctypesCCharP,
    c_double as ctypesCDouble,
    c_int as ctypesCInt,
    c_longlong as ctypesCLonglong,
    c_void_p as ctypesCVoidP,
    string_at as ctypesStringAt,
)
from ctypes.util import find_library as ctypesFindLibrary
from os import environ as osEnviron, getenv as osGetenv
from os.path import exists as osPathExists
from pathlib import Path as pathPath
from shutil import which as shutilWhich
from subprocess import run as subprocessRun
from sys import (
    base_prefix as sysBasePrefix,
    modules as sysModules,
    platform as sysPlatform,
    prefix as sysPrefix,
    stderr as sysStderr,
    version_info as sysVersionInfo,
)
from typing import Any as typeAny, Dict as typeDict, List as typeList, Optional as typeOptional, Set as typeSet

# -----------------------------------------------------------------------------------------------
# Callback Types & Error Constants matching C ABI v1 Header Signatures
# -----------------------------------------------------------------------------------------------

DISTCONF_ABI_VERSION = 1
DISTCONF_ERR_KEY_NOT_FOUND = 3

# typedef void (*config_update_cb)(GoUintptr handle, const char* json_data);
CONFIG_CALLBACK_TYPE = ctypesCFUNCTYPE(None, ctypesCVoidP, ctypesCCharP)

# Generic callback alias for backward compatibility
CALLBACK_TYPE = CONFIG_CALLBACK_TYPE


def ffi_ptr_to_str(handle: typeOptional[ctypesCDLL], ptr: typeAny) -> typeOptional[str]:
    """Converts a heap-allocated C string pointer (c_void_p) to str and frees it via library allocator."""
    if not ptr:
        return None
    try:
        return ctypesStringAt(ptr).decode("utf-8")
    finally:
        if handle is not None:
            if hasattr(handle, "DistConf_FreeString"):
                handle.DistConf_FreeString(ptr)
            elif hasattr(handle, "UniLog_FreeString"):
                handle.UniLog_FreeString(ptr)


# -----------------------------------------------------------------------------------------------
# Dynamic Shared Library Discovery Engine
# -----------------------------------------------------------------------------------------------

_CORE_REPO_LAYOUTS: typeDict[str, tuple] = {
    "libunilog": (
        ("universal-logger", "bin"),
        ("universal-logger",),
        ("universal-logger", "libunilog"),
        ("universal-logger", "unilog", "libunilog"),
        ("universal-logger", "unilog", "python", "unilog"),
    ),
    "libsafesocket": (
        ("safe-socket", "bin"),
        ("safe-socket",),
        ("safe-socket", "safesock", "libsafesocket"),
        ("safe-socket", "safesock", "python", "safesocket"),
    ),
    "libdistconf": (
        ("distributed-config", "bin"),
        ("distributed-config",),
        ("distributed-config", "distconf", "libdistconf"),
        ("distributed-config", "distconf", "python", "distconf"),
    ),
    "libnotif": (
        ("notif-server", "bin"),
        ("notif-server",),
        ("notif-server", "notif", "libnotif"),
        ("notif-server", "notif", "python", "notif"),
    ),
}


def get_platform_extension() -> str:
    """Returns the OS-specific dynamic library file extension."""
    if sysPlatform == "darwin":
        return ".dylib"
    elif sysPlatform == "win32":
        return ".dll"
    return ".so"


def resolve_library_path(lib_name: str, env_var: typeOptional[str] = None) -> typeOptional[str]:
    """
    Resolves the absolute path to a named dynamic library (e.g. 'libunilog', 'libdistconf').
    Checks explicit environment overrides first, followed by BASTIEN_CORE_ROOT, package-internal
    dirs, virtualenv site-packages, ~/.bastien/lib and /usr/local/lib, sibling workspaces,
    and OS library search paths.
    """
    if env_var:
        env_val = osGetenv(env_var)
        if env_val and osPathExists(env_val):
            return str(pathPath(env_val).resolve())

    ext = get_platform_extension()
    filename = f"{lib_name}{ext}"

    core_root_env = osEnviron.get("BASTIEN_CORE_ROOT", "").strip()
    if core_root_env:
        core_root = pathPath(core_root_env).expanduser().resolve()
        for rel_parts in _CORE_REPO_LAYOUTS.get(lib_name, ()):
            candidate = core_root.joinpath(*rel_parts, filename)
            if candidate.exists():
                return str(candidate.resolve())
        for fallback_candidate in (core_root / "bin" / filename, core_root / filename):
            if fallback_candidate.exists():
                return str(fallback_candidate.resolve())

    current_dir = pathPath(__file__).resolve().parent
    toolbox_root = current_dir.parent.parent.parent
    workspace_root = toolbox_root.parent

    candidate_paths: typeList[pathPath] = [
        current_dir / filename,
        current_dir.parent / filename,
        current_dir.parent / "lib" / filename,
    ]

    if hasattr(sysPrefix, "lower") and sysPrefix != sysBasePrefix:
        venv_sps = [
            pathPath(sysPrefix) / "lib" / f"python{sysVersionInfo.major}.{sysVersionInfo.minor}" / "site-packages",
            pathPath(sysPrefix) / "Lib" / "site-packages",
        ]
        for venv_sp in venv_sps:
            if venv_sp.exists():
                candidate_paths.extend([
                    venv_sp / "unilog" / filename,
                    venv_sp / "distconf" / filename,
                    venv_sp / "safesocket" / filename,
                    venv_sp / "notif" / filename,
                    venv_sp / filename,
                ])

    candidate_paths.extend([
        pathPath.home() / ".bastien" / "lib" / filename,
        pathPath("/usr/local/lib") / filename,
    ])

    candidate_paths.extend([
        toolbox_root / filename,
        toolbox_root / "lib" / filename,
        toolbox_root / "bin" / filename,
        workspace_root / "universal-logger" / "libunilog" / filename,
        workspace_root / "universal-logger" / "unilog" / "libunilog" / filename,
        workspace_root / "universal-logger" / "unilog" / "python" / "unilog" / filename,
        workspace_root / "universal-logger" / "bin" / filename,
        workspace_root / "distributed-config" / "distconf" / "libdistconf" / filename,
        workspace_root / "distributed-config" / "distconf" / "python" / "distconf" / filename,
        workspace_root / "distributed-config" / "bin" / filename,
        workspace_root / "safe-socket" / "safesock" / "libsafesocket" / filename,
        workspace_root / "safe-socket" / "safesock" / "python" / "safesocket" / filename,
        workspace_root / "safe-socket" / "bin" / filename,
        workspace_root / "notif-server" / "notif" / "libnotif" / filename,
        workspace_root / "notif-server" / "notif" / "python" / "notif" / filename,
        workspace_root / "notif-server" / "bin" / filename,
    ])

    for parent in [current_dir] + list(current_dir.parents):
        if (parent / ".git").exists() or (parent / "docker-compose.yaml").exists():
            if lib_name == "libunilog":
                candidate_paths.append(parent / "universal-logger" / "libunilog" / filename)
                candidate_paths.append(parent / "universal-logger" / "unilog" / "libunilog" / filename)
                candidate_paths.append(parent / "universal-logger" / "unilog" / "python" / "unilog" / filename)
            elif lib_name == "libdistconf":
                candidate_paths.append(parent / "distributed-config" / "distconf" / "libdistconf" / filename)
                candidate_paths.append(parent / "distributed-config" / "distconf" / "python" / "distconf" / filename)
            elif lib_name == "libsafesocket":
                candidate_paths.append(parent / "safe-socket" / "safesock" / "libsafesocket" / filename)
                candidate_paths.append(parent / "safe-socket" / "safesock" / "python" / "safesocket" / filename)
            elif lib_name == "libnotif":
                candidate_paths.append(parent / "notif-server" / "notif" / "libnotif" / filename)
                candidate_paths.append(parent / "notif-server" / "notif" / "python" / "notif" / filename)
            break

    for candidate in candidate_paths:
        try:
            if candidate.exists():
                return str(candidate.resolve())
        except OSError:
            continue

    try:
        os_lib = ctypesFindLibrary(lib_name)
        if os_lib and osPathExists(os_lib):
            return str(pathPath(os_lib).resolve())
    except Exception as exc:
        sysStderr.write(f"lib_loader : ctypes find_library lookup failed for {lib_name}: {exc}\n")

    autobuilt = _try_autobuild_library(lib_name)
    if autobuilt:
        return autobuilt

    return None


def _try_autobuild_library(lib_name: str) -> typeOptional[str]:
    """
    Auto-compiles missing CGO shared libraries on-the-fly during fresh local installs
    if the Go compiler and repository source trees are present.
    """
    if not shutilWhich("go"):
        return None

    ext = get_platform_extension()
    filename = f"{lib_name}{ext}"
    current_dir = pathPath(__file__).resolve().parent
    toolbox_root = current_dir.parent.parent.parent
    workspace_root = toolbox_root.parent

    target_file = None
    src_dir = None

    if lib_name == "libunilog":
        src_dir = workspace_root / "universal-logger" / "src" / "cgo_bridge"
        target_dir = workspace_root / "universal-logger" / "libunilog"
        target_file = target_dir / filename
    elif lib_name == "libdistconf":
        src_dir = workspace_root / "distributed-config" / "cmd" / "libdistconf"
        target_dir = workspace_root / "distributed-config" / "distconf" / "libdistconf"
        target_file = target_dir / filename
    elif lib_name == "libnotif":
        src_dir = workspace_root / "notif-server" / "cmd" / "libnotif"
        target_dir = workspace_root / "notif-server" / "notif" / "libnotif"
        target_file = target_dir / filename

    if src_dir and src_dir.exists() and target_file is not None:
        try:
            target_file.parent.mkdir(parents=True, exist_ok=True)
            sysStderr.write(f"[lib_loader] On-demand compiling {lib_name} ({filename}) for fresh install...\n")
            cmd = ["go", "build", "-buildmode=c-shared", "-o", str(target_file), "."]
            res = subprocessRun(cmd, cwd=str(src_dir), capture_output=True, text=True, timeout=45)
            if res.returncode == 0 and target_file.exists():
                if sysPlatform == "darwin" and shutilWhich("install_name_tool"):
                    subprocessRun(["install_name_tool", "-id", f"@rpath/{filename}", str(target_file)], capture_output=True)
                sysStderr.write(f"[lib_loader] Successfully compiled {filename} at {target_file}\n")
                return str(target_file.resolve())
            sysStderr.write(f"[lib_loader] Compilation of {lib_name} failed: {res.stderr}\n")
        except Exception as e:
            sysStderr.write(f"[lib_loader] Auto-build exception for {lib_name}: {e}\n")

    return None


# -----------------------------------------------------------------------------------------------
# DistConf Shared Library Loader & C ABI v1 FFI Signatures
# -----------------------------------------------------------------------------------------------

_distconf_handle: typeOptional[ctypesCDLL] = None
_dll_dir_handles: typeList[typeAny] = []
_registered_dll_dirs: typeSet[str] = set()


def _register_windows_dll_dir(lib_path: str) -> None:
    """Registers a DLL's parent directory and MinGW/Bastien runtime directories with Python 3.8+ Windows DLL rules."""
    if sysPlatform != "win32":
        return
    os_mod = sysModules.get("os")
    add_dll_dir = getattr(os_mod, "add_dll_directory", None) if os_mod is not None else None
    if add_dll_dir is None:
        return

    candidate_dirs: typeList[str] = [str(pathPath(lib_path).resolve().parent)]
    for raw_entry in osEnviron.get("PATH", "").split(";"):
        entry = raw_entry.strip()
        if not entry:
            continue
        low = entry.lower()
        if ("mingw" in low or ".bastien" in low) and pathPath(entry).is_dir():
            candidate_dirs.append(str(pathPath(entry).resolve()))

    for dll_dir in candidate_dirs:
        key = dll_dir.lower()
        if key in _registered_dll_dirs:
            continue
        try:
            _dll_dir_handles.append(add_dll_dir(dll_dir))
            _registered_dll_dirs.add(key)
        except OSError as exc:
            sysStderr.write(f"lib_loader : add_dll_directory({dll_dir}) warning: {exc}\n")


def _bind_distconf_signatures(handle: ctypesCDLL) -> None:
    """Binds standard DistConf C ABI v1 function signatures to a ctypesCDLL handle safely."""
    try:
        if hasattr(handle, "DistConf_GetABIVersion"):
            handle.DistConf_GetABIVersion.argtypes = []
            handle.DistConf_GetABIVersion.restype = ctypesCInt
            abi_ver = int(handle.DistConf_GetABIVersion())
            if abi_ver != DISTCONF_ABI_VERSION:
                raise RuntimeError(
                    f"libdistconf ABI mismatch: expected v{DISTCONF_ABI_VERSION}, loaded v{abi_ver}"
                )

        handle.DistConf_New.argtypes = [ctypesCCharP]
        handle.DistConf_New.restype = ctypesCVoidP

        handle.DistConf_Close.argtypes = [ctypesCVoidP]
        handle.DistConf_Close.restype = None

        handle.DistConf_Get.argtypes = [ctypesCVoidP, ctypesCCharP, ctypesCCharP]
        handle.DistConf_Get.restype = ctypesCVoidP

        handle.DistConf_Set.argtypes = [ctypesCVoidP, ctypesCCharP, ctypesCCharP, ctypesCCharP]
        handle.DistConf_Set.restype = ctypesCLonglong

        handle.DistConf_Sync.argtypes = [ctypesCVoidP]
        handle.DistConf_Sync.restype = ctypesCLonglong

        handle.DistConf_OnLiveConfUpdate.argtypes = [ctypesCVoidP, CONFIG_CALLBACK_TYPE]
        handle.DistConf_OnLiveConfUpdate.restype = None

        # DistConf_GetLastError returns a pointer to a static C buffer (must NOT be freed)
        handle.DistConf_GetLastError.argtypes = []
        handle.DistConf_GetLastError.restype = ctypesCCharP

        if hasattr(handle, "DistConf_GetLastErrorCode"):
            handle.DistConf_GetLastErrorCode.argtypes = []
            handle.DistConf_GetLastErrorCode.restype = ctypesCLonglong

        if hasattr(handle, "DistConf_IsValid"):
            handle.DistConf_IsValid.argtypes = [ctypesCVoidP]
            handle.DistConf_IsValid.restype = ctypesCLonglong

        handle.DistConf_OnRegistryUpdate.argtypes = [ctypesCVoidP, CONFIG_CALLBACK_TYPE]
        handle.DistConf_OnRegistryUpdate.restype = None

        handle.DistConf_GetAddress.argtypes = [ctypesCVoidP, ctypesCCharP]
        handle.DistConf_GetAddress.restype = ctypesCVoidP

        handle.DistConf_GetGRPCAddress.argtypes = [ctypesCVoidP, ctypesCCharP]
        handle.DistConf_GetGRPCAddress.restype = ctypesCVoidP

        handle.DistConf_GetRESTAddress.argtypes = [ctypesCVoidP, ctypesCCharP]
        handle.DistConf_GetRESTAddress.restype = ctypesCVoidP

        handle.DistConf_GetCapability.argtypes = [ctypesCVoidP, ctypesCCharP]
        handle.DistConf_GetCapability.restype = ctypesCVoidP

        handle.DistConf_GetFullConfig.argtypes = [ctypesCVoidP]
        handle.DistConf_GetFullConfig.restype = ctypesCVoidP

        handle.DistConf_Decrypt.argtypes = [ctypesCVoidP, ctypesCCharP]
        handle.DistConf_Decrypt.restype = ctypesCVoidP

        handle.DistConf_ApplyFileOverride.argtypes = [ctypesCVoidP, ctypesCCharP]
        handle.DistConf_ApplyFileOverride.restype = ctypesCVoidP

        handle.DistConf_ShareConfig.argtypes = [ctypesCVoidP, ctypesCCharP]
        handle.DistConf_ShareConfig.restype = ctypesCLonglong

        handle.DistConf_FreeString.argtypes = [ctypesCVoidP]
        handle.DistConf_FreeString.restype = None
    except AttributeError as exc:
        sysStderr.write(f"lib_loader : optional DistConf C ABI symbol absent: {exc}\n")


def load_libdistconf() -> typeOptional[ctypesCDLL]:
    """
    Locates and loads the libdistconf shared library lazily.
    If authoritative `unilog` is already loaded in this process and exports DistConf symbols,
    reuses its handle to avoid dual Go CGO runtime collisions on macOS/Linux.
    """
    global _distconf_handle
    if _distconf_handle is not None:
        return _distconf_handle

    unilog_loader = sysModules.get("unilog.lib_loader")
    unilog_lib = getattr(unilog_loader, "lib", None) if unilog_loader is not None else None
    if unilog_lib is not None and hasattr(unilog_lib, "DistConf_GetRESTAddress"):
        _bind_distconf_signatures(unilog_lib)
        _distconf_handle = unilog_lib
        return _distconf_handle

    lib_path = resolve_library_path("libdistconf", "LIBDISTCONF_PATH")
    if not lib_path and sysPlatform in ("darwin", "linux"):
        lib_path = resolve_library_path("libunilog", "LIBUNILOG_PATH")

    if not lib_path:
        return None

    try:
        _register_windows_dll_dir(lib_path)
        handle = ctypesCDLL(lib_path)
        _bind_distconf_signatures(handle)
        _distconf_handle = handle
        return _distconf_handle
    except RuntimeError:
        raise
    except Exception as e:
        sysStderr.write(f"Failed to load libdistconf ({lib_path}): {e}\n")
        return None


# -----------------------------------------------------------------------------------------------
# Notif Shared Library Loader & FFI Signatures
# -----------------------------------------------------------------------------------------------

_notif_handle: typeOptional[ctypesCDLL] = None


def load_libnotif() -> typeOptional[ctypesCDLL]:
    """
    Locates and loads the libnotif shared library from notif-server.
    Defines full C ABI function signatures and returns a ctypesCDLL handle.
    """
    global _notif_handle
    if _notif_handle is not None:
        return _notif_handle

    lib_path = resolve_library_path("libnotif", "LIBNOTIF_PATH")
    if not lib_path:
        return None

    try:
        _register_windows_dll_dir(lib_path)
        handle = ctypesCDLL(lib_path)

        handle.Notif_Send.argtypes = [ctypesCCharP, ctypesCCharP, ctypesCCharP, ctypesCCharP, ctypesCCharP]
        handle.Notif_Send.restype = ctypesCInt

        handle.Notif_SendWithTimeout.argtypes = [ctypesCCharP, ctypesCCharP, ctypesCCharP, ctypesCCharP, ctypesCCharP, ctypesCDouble]
        handle.Notif_SendWithTimeout.restype = ctypesCInt

        handle.Notif_GetLastError.argtypes = []
        handle.Notif_GetLastError.restype = ctypesCVoidP

        handle.Notif_FreeString.argtypes = [ctypesCVoidP]
        handle.Notif_FreeString.restype = None

        handle.Notif_Close.argtypes = []
        handle.Notif_Close.restype = None

        _notif_handle = handle
        return _notif_handle
    except Exception as e:
        sysStderr.write(f"Failed to load libnotif ({lib_path}): {e}\n")
        return None
