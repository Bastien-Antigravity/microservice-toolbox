#!/usr/bin/env python
# coding:utf-8

"""
ESSENTIAL PROCESS:
Canonical 11-level non-owning Logger Protocol definition, zero-alloc NoOpLogger
singleton, and safe logger fallback helper for Python microservices.
Failure Policy: Returns a shared NoOpLogger singleton when None is supplied.

DATA FLOW:
1. Input: Log messages across the 11 active canonical levels (debug..critical).
2. Logic: Enforces structural Logger protocol compliance without AddMetadata or Close ownership.
3. Output: Dispatched log calls or shared NoOpLogger singleton.

KEY PARAMETERS:
- logger: Optional Logger instance passed to ensure_safe_logger.
"""

from logging import getLogger as loggingGetLogger
from typing import Optional as typeOptional, Protocol as typeProtocol, runtime_checkable as typeRuntimeCheckable

# -----------------------------------------------------------------------------------------------


@typeRuntimeCheckable
class Logger(typeProtocol):
    """
    Canonical 11-level non-owning logging protocol shared across the Bastien-Antigravity fleet.
    """

    def debug(self, msg: str) -> None: ...
    def stream(self, msg: str) -> None: ...
    def info(self, msg: str) -> None: ...
    def logon(self, msg: str) -> None: ...
    def logout(self, msg: str) -> None: ...
    def trade(self, msg: str) -> None: ...
    def schedule(self, msg: str) -> None: ...
    def report(self, msg: str) -> None: ...
    def warning(self, msg: str) -> None: ...
    def error(self, msg: str) -> None: ...
    def critical(self, msg: str) -> None: ...


# -----------------------------------------------------------------------------------------------


class NoOpLogger:
    """Zero-overhead silent fallback logger satisfying the canonical 11-level Logger protocol."""

    Name = "NoOpLogger"

    def debug(self, msg: str) -> None: pass
    def stream(self, msg: str) -> None: pass
    def info(self, msg: str) -> None: pass
    def logon(self, msg: str) -> None: pass
    def logout(self, msg: str) -> None: pass
    def trade(self, msg: str) -> None: pass
    def schedule(self, msg: str) -> None: pass
    def report(self, msg: str) -> None: pass
    def warning(self, msg: str) -> None: pass
    def error(self, msg: str) -> None: pass
    def critical(self, msg: str) -> None: pass


# -----------------------------------------------------------------------------------------------


class FallbackTestLogger:
    """
    Offline fallback logger wrapping Python stdlib logging strictly for isolated unit tests.
    """

    Name = "FallbackTestLogger"

    def __init__(self, name: str = "python-app") -> None:
        self._log = loggingGetLogger(name)

    def debug(self, msg: str) -> None: self._log.debug(msg)
    def stream(self, msg: str) -> None: self._log.info(f"[STREAM] {msg}")
    def info(self, msg: str) -> None: self._log.info(msg)
    def logon(self, msg: str) -> None: self._log.info(f"[LOGON] {msg}")
    def logout(self, msg: str) -> None: self._log.info(f"[LOGOUT] {msg}")
    def trade(self, msg: str) -> None: self._log.info(f"[TRADE] {msg}")
    def schedule(self, msg: str) -> None: self._log.info(f"[SCHEDULE] {msg}")
    def report(self, msg: str) -> None: self._log.info(f"[REPORT] {msg}")
    def warning(self, msg: str) -> None: self._log.warning(msg)
    def error(self, msg: str) -> None: self._log.error(msg)
    def critical(self, msg: str) -> None: self._log.critical(msg)


# Retained as backwards-compatible alias for unit tests
PythonLogger = FallbackTestLogger

_DEFAULT_NOOP_LOGGER: Logger = NoOpLogger()

# -----------------------------------------------------------------------------------------------


def ensure_safe_logger(logger: typeOptional[Logger]) -> Logger:
    """
    Returns logger when provided, or the shared zero-alloc NoOpLogger singleton when None.
    """
    if logger is None:
        return _DEFAULT_NOOP_LOGGER
    return logger
