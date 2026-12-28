#!/usr/bin/env python
# coding:utf-8

"""
ESSENTIAL PROCESS:
Unit tests for ensure_safe_logger verifying pure 11-level NoOpLogger singleton
behavior and custom logger passthrough (zero STRICT_LOGGER env overrides).

DATA FLOW:
Logger instance -> ensure_safe_logger() -> singleton & passthrough assertions

KEY PARAMETERS:
- None
"""

from microservice_toolbox.logger.logger import NoOpLogger, PythonLogger, ensure_safe_logger


def test_ensure_safe_logger_noop_singleton_all_11_levels():
    log1 = ensure_safe_logger(None)
    log2 = ensure_safe_logger(None)
    assert isinstance(log1, NoOpLogger)
    assert log1 is log2
    # Calling all 11 canonical severity methods must never fail
    log1.debug("test debug")
    log1.stream("test stream")
    log1.info("test info")
    log1.logon("test logon")
    log1.logout("test logout")
    log1.trade("test trade")
    log1.schedule("test schedule")
    log1.report("test report")
    log1.warning("test warning")
    log1.error("test error")
    log1.critical("test critical")


def test_ensure_safe_logger_passthrough():
    custom = PythonLogger("custom")
    log = ensure_safe_logger(custom)
    assert log is custom


def test_unilog_delegates_directly_and_captures_caller_frame(monkeypatch):
    """Verify toolbox UniLog is upstream unilog.UniLog with zero wrapper frame so sys._getframe(3) captures real caller."""
    from microservice_toolbox.logger import UniLog
    from unilog import facade as unilog_facade

    assert UniLog is unilog_facade.UniLog

    captured = {}

    class FakeLib:
        def UniLog_LogWithMetadata(self, handle, level, msg_b, file_b, line_b, func_b, mod_b):
            captured["handle"] = handle
            captured["level"] = level
            captured["msg"] = msg_b.decode("utf-8")
            captured["file"] = file_b.decode("utf-8")
            captured["line"] = line_b.decode("utf-8")
            captured["func"] = func_b.decode("utf-8")
            captured["module"] = mod_b.decode("utf-8")

        def UniLog_Close(self, handle):
            pass

    monkeypatch.setattr(unilog_facade, "lib", FakeLib())

    inst = object.__new__(UniLog)
    inst._handle = 42
    inst._min_level = 0
    inst.warning("direct caller frame check")

    assert captured["level"] == 9
    assert captured["msg"] == "direct caller frame check"
    assert captured["file"] == "test_ensure_safe_logger.py"
    assert captured["func"] == "test_unilog_delegates_directly_and_captures_caller_frame"
    assert captured["module"] == "test_ensure_safe_logger"
    assert int(captured["line"]) > 0
    assert "facade.py" not in captured["file"]
