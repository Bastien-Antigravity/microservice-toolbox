#!/usr/bin/env python
# coding:utf-8

"""
ESSENTIAL PROCESS:
Unified logging package exporting the canonical 11-level non-owning Logger Protocol,
NoOpLogger singleton, ensure_safe_logger, LogLevel enum, and SSoT UniLog re-export.
Failure Policy: Fail-fast when instantiating UniLog without universal-logger/libunilog.

DATA FLOW:
microservice_toolbox.logger -> Logger / NoOpLogger / LogLevel / unilog.UniLog

KEY PARAMETERS:
- Logger: 11-level canonical structural protocol.
- UniLog: Direct SSoT re-export from universal-logger's unilog package.
"""

from typing import Any as typeAny

from .logger import Logger, NoOpLogger, ensure_safe_logger
from .models import LogLevel

# -----------------------------------------------------------------------------------------------


def __getattr__(name: str) -> typeAny:
    if name in ("UniLog", "ConfigUpdateListener"):
        from .facade import ConfigUpdateListener, UniLog

        globals()["UniLog"] = UniLog
        globals()["ConfigUpdateListener"] = ConfigUpdateListener
        return globals()[name]
    raise AttributeError(f"module {__name__!r} has no attribute {name!r}")


# -----------------------------------------------------------------------------------------------

__all__ = [
    "UniLog",
    "LogLevel",
    "ConfigUpdateListener",
    "Logger",
    "NoOpLogger",
    "ensure_safe_logger",
]
