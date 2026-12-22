#!/usr/bin/env python
# coding:utf-8

"""
ESSENTIAL PROCESS:
Unit tests for TeleClient handshake error propagation and rate-limited transient
reconnect warning behavior under unavailable tele-remote backends.

DATA FLOW:
1. Injects failing fake gRPC channels/streams into TeleClient._connection_manager.
2. Verifies failed handshake writes never emit false ERROR logs or false
   "successfully registered" logs, and throttle consecutive reconnect warnings.
3. Verifies runtime push_menu_update write failures log WARNING instead of ERROR.

KEY PARAMETERS:
- None (Zone-1 standalone test suite).
"""

import asyncio
from unittest.mock import AsyncMock, MagicMock, patch

from microservice_toolbox.teleremote.client import TeleClient

# -----------------------------------------------------------------------------------------------


class _RecordingLogger:
    def __init__(self) -> None:
        self.debug_msgs: list[str] = []
        self.info_msgs: list[str] = []
        self.warning_msgs: list[str] = []
        self.error_msgs: list[str] = []

    def debug(self, msg: str, *args, **kwargs) -> None:
        self.debug_msgs.append(str(msg))

    def info(self, msg: str, *args, **kwargs) -> None:
        self.info_msgs.append(str(msg))

    def warning(self, msg: str, *args, **kwargs) -> None:
        self.warning_msgs.append(str(msg))

    def error(self, msg: str, *args, **kwargs) -> None:
        self.error_msgs.append(str(msg))


# -----------------------------------------------------------------------------------------------


def test_handshake_write_failure_emits_no_error_and_throttles_warnings() -> None:
    """Failed lazy-stream handshake must not log ERROR or false registration, and must throttle retries."""
    logger = _RecordingLogger()
    client = TeleClient("TestApp", "127.0.0.1", 1863, logger=logger)
    attempts = 0

    class _FailingStream:
        async def write(self, _msg) -> None:
            raise RuntimeError("StatusCode.UNAVAILABLE: connection refused")

        def cancel(self) -> None:
            return None

    class _FakeStub:
        def __init__(self, _channel) -> None:
            pass

        def Connect(self, **_kwargs):
            return _FailingStream()

    async def _fake_sleep(_delay: float) -> None:
        nonlocal attempts
        attempts += 1
        if attempts >= 5:
            client._closed = True

    fake_channel = MagicMock()
    fake_channel.close = AsyncMock()

    async def _run() -> None:
        with patch("microservice_toolbox.teleremote.client.create_aio_channel", return_value=fake_channel), \
             patch("microservice_toolbox.teleremote.client.teleremote_pb2_grpc.TeleRemoteServiceStub", _FakeStub), \
             patch("microservice_toolbox.teleremote.client.asyncioSleep", side_effect=_fake_sleep):
            await client._connection_manager()

    asyncio.run(_run())

    assert attempts == 5
    assert logger.error_msgs == [], f"Expected zero ERROR logs on transient UNAVAILABLE, got {logger.error_msgs}"
    assert not any("successfully registered" in m for m in logger.info_msgs), (
        f"Must not log false registration on failed write: {logger.info_msgs}"
    )
    assert len(logger.warning_msgs) == 1, (
        f"Expected 1 rate-limited WARNING across 5 retries, got {len(logger.warning_msgs)}: {logger.warning_msgs}"
    )
    assert len(logger.debug_msgs) >= 4


# -----------------------------------------------------------------------------------------------


def test_runtime_push_menu_update_write_failure_logs_warning_not_error() -> None:
    """Mid-stream push_menu_update write failure should degrade to WARNING, never ERROR."""
    logger = _RecordingLogger()
    client = TeleClient("TestApp", "127.0.0.1", 1863, logger=logger)

    broken_stream = MagicMock()
    broken_stream.write = AsyncMock(side_effect=RuntimeError("stream reset"))
    client._stream = broken_stream

    asyncio.run(client.push_menu_update())

    assert logger.error_msgs == []
    assert len(logger.warning_msgs) == 1
    assert "failed to push menu registration" in logger.warning_msgs[0]
