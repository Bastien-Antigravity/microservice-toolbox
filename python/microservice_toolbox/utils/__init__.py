#!/usr/bin/env python
# coding:utf-8

"""
ESSENTIAL PROCESS:
Utility functions and system helpers exported by microservice_toolbox.utils.
Failure Policy: Delegates directly to fail-fast bootstrap, locking, and FFI loaders.

DATA FLOW:
Callers -> microservice_toolbox.utils -> helpers / bootstrap / process_lock / lib_loader

KEY PARAMETERS:
- __all__: Curated public utility exports.
"""

from .bootstrap import (
    bootstrap_microservice,
    discover_repo_root,
    ensure_import_paths,
    ensure_virtualenv,
    find_vault_root,
    get_venv_python,
    prepend_venv_bin,
    redirect_working_directory,
    resolve_venv_python,
)
from .helpers import get_hostname
from .lib_loader import (
    load_libdistconf,
    resolve_library_path,
)
from .process_lock import (
    ProcessLock,
    is_pid_alive,
    is_process_running,
    prevent_double_start,
)

# -----------------------------------------------------------------------------------------------

__all__ = [
    "get_hostname",
    "bootstrap_microservice",
    "discover_repo_root",
    "find_vault_root",
    "get_venv_python",
    "resolve_venv_python",
    "ensure_virtualenv",
    "prepend_venv_bin",
    "ensure_import_paths",
    "redirect_working_directory",
    "prevent_double_start",
    "is_process_running",
    "is_pid_alive",
    "ProcessLock",
    "resolve_library_path",
    "load_libdistconf",
]
