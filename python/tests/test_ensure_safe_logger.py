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
    inst._level_ptr = None
    inst._min_level = 0
    inst.warning("direct caller frame check")

    assert captured["level"] == 9
    assert captured["msg"] == "direct caller frame check"
    assert captured["file"] == "test_ensure_safe_logger.py"
    assert captured["func"] == "test_unilog_delegates_directly_and_captures_caller_frame"
    assert captured["module"] == "test_ensure_safe_logger"
    assert int(captured["line"]) > 0
    assert "facade.py" not in captured["file"]


def test_dropin_custom_logger_zero_mixed_concerns_across_modules(tmp_path, monkeypatch):
    """Verify a pure 11-level caller-owned logger plugs into AppConfig, conn_manager,
    lifecycle, notification, wiretap, and spec without being closed or mutated."""
    from microservice_toolbox import wiretap
    from microservice_toolbox.config import loader as cfg_loader
    from microservice_toolbox.conn_manager import new_network_manager
    from microservice_toolbox.lifecycle import LifecycleManager
    from microservice_toolbox.notification import NotificationClient
    from microservice_toolbox.spec import ServiceSpec, publish_sync

    class DropInCapturingLogger:
        def __init__(self):
            self.entries = []
            self.closed = False

        def debug(self, msg): self.entries.append(("DEBUG", str(msg)))
        def stream(self, msg): self.entries.append(("STREAM", str(msg)))
        def info(self, msg): self.entries.append(("INFO", str(msg)))
        def logon(self, msg): self.entries.append(("LOGON", str(msg)))
        def logout(self, msg): self.entries.append(("LOGOUT", str(msg)))
        def trade(self, msg): self.entries.append(("TRADE", str(msg)))
        def schedule(self, msg): self.entries.append(("SCHEDULE", str(msg)))
        def report(self, msg): self.entries.append(("REPORT", str(msg)))
        def warning(self, msg): self.entries.append(("WARNING", str(msg)))
        def error(self, msg): self.entries.append(("ERROR", str(msg)))
        def critical(self, msg): self.entries.append(("CRITICAL", str(msg)))

        def close(self):
            self.closed = True

    cfg_file = tmp_path / "standalone.yaml"
    cfg_file.write_text(
        "common:\n  name: py-dropin-svc\n"
        "capabilities:\n"
        "  py_dropin_svc:\n    ip: '127.0.0.1'\n    port: '19451'\n"
        "  notif_server:\n    ip: '127.0.0.1'\n    grpc_port: '19452'\n"
        "local:\n  wiretap_enabled: 'false'\n  wiretap_startup_window_ms: 'invalid-ms'\n",
        encoding="utf-8",
    )
    monkeypatch.setenv("CONFIG_PATH", str(cfg_file))
    monkeypatch.setenv("CONFIG_MODE", "LOCAL_ONLY")
    monkeypatch.setattr(cfg_loader, "lib", None)

    custom_log = DropInCapturingLogger()
    ac = cfg_loader.AppConfig("standalone", logger=custom_log, input_args=[])

    nm = new_network_manager(ac, custom_log)
    assert nm.logger is custom_log

    lm = LifecycleManager(logger=custom_log)
    hook_ran = []
    lm.register("dropin-py-hook", lambda: hook_ran.append(True))

    notif = NotificationClient.from_config(ac, custom_log)
    wiretap.reset()
    wiretap.shutdown_reporter()
    wiretap.set_web_hub_url("")
    wiretap.configure_from_config("py-dropin-svc", ac, logger=custom_log)

    # spec.publish_sync with missing web_interface fails fast & logs CRITICAL to custom_log
    try:
        publish_sync(
            ac,
            custom_log,
            "py_dropin_svc",
            ServiceSpec(
                name="PyDropInSvc",
                tag="py-dropin-mfe",
                layer="L1",
                category="Test",
                description="Drop-in logger test",
                doc_link="README.md",
                protocol="TCP",
                framing="Port %s TCP",
            ),
            timeout_sec=0.2,
        )
    except Exception:
        pass

    # Shut down all toolbox modules; caller-owned logger must remain unclosed and usable
    notif.close_sync()
    lm.execute_cleanups()
    wiretap.shutdown_reporter()
    wiretap.set_enabled(False)
    wiretap.set_logger(None)
    wiretap.reset()
    ac.close()

    assert hook_ran == [True]
    assert custom_log.closed is False
    custom_log.info("post-teardown-py-logger-alive")

    levels = {lvl for lvl, _ in custom_log.entries}
    messages = "\n".join(msg for _, msg in custom_log.entries)
    assert "INFO" in levels
    assert "WARNING" in levels
    assert "CRITICAL" in levels
    assert "wiretap_startup_window_ms" in messages
    assert "dropin-py-hook" in messages
    assert "post-teardown-py-logger-alive" in messages
