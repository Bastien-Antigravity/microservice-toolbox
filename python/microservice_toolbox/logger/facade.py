#!/usr/bin/env python
# coding:utf-8

"""
ESSENTIAL PROCESS:
Single-Source-of-Truth re-export bridge delegating Python UniLog and ConfigUpdateListener
directly to the authoritative `unilog` package from `universal-logger` with zero wrapper
frames so `sys._getframe(3)` captures the exact Python caller file, line, function, and module.
Failure Policy: Fail-fast RuntimeError upon instantiation when `unilog` / `libunilog` is absent.

DATA FLOW:
1. Input: Import of UniLog / ConfigUpdateListener from microservice_toolbox.logger.
2. Logic: Re-exports authoritative unilog classes directly; exposes fail-fast stubs only when unilog is uninstalled.
3. Output: Direct unilog.UniLog class preserving exact stack-frame metadata capture.

KEY PARAMETERS:
- UniLog: Authoritative universal-logger Python facade class.
- ConfigUpdateListener: Authoritative async configuration update listener.
"""

from typing import Any as typeAny

# -----------------------------------------------------------------------------------------------

try:
    from unilog.facade import UniLog
    from unilog.listeners import ConfigUpdateListener
except ImportError as _unilog_import_err:
    _UNILOG_IMPORT_ERROR_MSG = (
        f"Authoritative 'unilog' package from universal-logger is not installed or libunilog "
        f"cannot be loaded ({_unilog_import_err}). Install universal-logger/unilog/python or "
        f"stage libunilog in ~/.bastien/lib."
    )

    class ConfigUpdateListener:  # type: ignore[no-redef]
        """Fail-fast stub exposed only when the authoritative unilog package is unavailable."""

        def __init__(self, *args: typeAny, **kwargs: typeAny) -> None:
            raise RuntimeError(_UNILOG_IMPORT_ERROR_MSG)

    class UniLog:  # type: ignore[no-redef]
        """Fail-fast stub exposed only when the authoritative unilog package is unavailable."""

        def __init__(self, *args: typeAny, **kwargs: typeAny) -> None:
            raise RuntimeError(_UNILOG_IMPORT_ERROR_MSG)

# -----------------------------------------------------------------------------------------------

__all__ = [
    "UniLog",
    "ConfigUpdateListener",
]
