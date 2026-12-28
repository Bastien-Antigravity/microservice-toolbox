#!/usr/bin/env python
# coding:utf-8

"""
ESSENTIAL PROCESS:
LogLevel constants matching the canonical 12-level Go flexible-logger/universal-logger enum.
Failure Policy: Unknown strings resolve to LogLevel.INFO in from_str.

DATA FLOW:
1. Input: Log severity strings or integer levels from callers.
2. Logic: Enforces exact numeric parity with canonical Go LogLevel constants (0..11).
3. Output: Typed integer log level for FFI dispatch and filtering.

KEY PARAMETERS:
- NOTSET (0) through CRITICAL (11).
"""

from enum import IntEnum as enumIntEnum

# -----------------------------------------------------------------------------------------------


class LogLevel(enumIntEnum):
    """
    Canonical 12-level LogLevel constants matching Go flexible-logger/src/models/level.go.
    """

    NOTSET = 0
    DEBUG = 1
    STREAM = 2
    INFO = 3
    LOGON = 4
    LOGOUT = 5
    TRADE = 6
    SCHEDULE = 7
    REPORT = 8
    WARNING = 9
    ERROR = 10
    CRITICAL = 11

    @classmethod
    def from_str(cls, s: str) -> "LogLevel":
        return getattr(cls, (s or "").strip().upper(), cls.INFO)
