import time
from unittest.mock import MagicMock

import pytest

from microservice_toolbox.conn_manager.manager import new_network_manager


def test_network_manager_connect_blocking():
    nm = new_network_manager(max_retries=1, base_delay_ms=10)

    # Mock establish_connection
    mock_conn = MagicMock()
    nm.establish_connection = MagicMock(return_value=mock_conn)

    mc = nm.connect_blocking("127.0.0.1", "8080", "1.2.3.4", "test")

    assert mc.current_conn == mock_conn
    assert nm.establish_connection.called


def test_network_manager_retry_logic():
    nm = new_network_manager(max_retries=3, base_delay_ms=10)

    # Mock establish_connection to fail twice then succeed on the 3rd attempt
    mock_conn = MagicMock()
    nm.establish_connection = MagicMock(side_effect=[Exception("Fail 1"), Exception("Fail 2"), mock_conn])

    # max_retries == max_attempts (Go parity): 3 attempts allows 2 failures + 1 success
    mc = nm.connect_blocking("127.0.0.1", "8080", "1.2.3.4", "test")
    assert mc.current_conn == mock_conn
    assert nm.establish_connection.call_count == 3


def test_network_manager_connect_non_blocking():
    nm = new_network_manager(max_retries=1, base_delay_ms=10)

    # Mock establish_connection with a delay
    mock_conn = MagicMock()

    def slow_connect(*_args, **_kwargs):
        time.sleep(0.1)
        return mock_conn

    nm.establish_connection = MagicMock(side_effect=slow_connect)

    mc = nm.connect_non_blocking("127.0.0.1", "8080", "1.2.3.4", "test")

    # Should return immediately with no connection yet
    assert mc.current_conn is None

    # Wait for background thread
    time.sleep(0.2)
    assert mc.current_conn == mock_conn


def test_managed_connection_write_failure_retry():
    nm = new_network_manager(max_retries=1, base_delay_ms=10)
    mock_conn_1 = MagicMock()
    mock_conn_2 = MagicMock()

    # First connection success, then write failure, then reconnection success
    nm.establish_connection = MagicMock(side_effect=[mock_conn_1, mock_conn_2])
    mock_conn_1.send.side_effect = Exception("Write failed")
    mock_conn_2.send.return_value = 10

    mc = nm.connect_blocking("127.0.0.1", "8080", "1.2.3.4", "test")

    # Writing should trigger reconnection and retry
    bytes_sent = mc.write(b"hello")

    assert bytes_sent == 10
    assert nm.establish_connection.call_count == 2
    assert mock_conn_1.close.called


def test_on_error_unified_hook():
    attempts = []
    errors = []

    def on_error(attempt, err, _source, _msg):
        attempts.append(attempt)
        errors.append(err)

    nm = new_network_manager(max_retries=2, base_delay_ms=10, on_error=on_error)
    nm.establish_connection = MagicMock(side_effect=Exception("Connection failed"))

    with pytest.raises(Exception):
        nm.connect_with_retry("127.0.0.1", "8080", "1.2.3.4", "test")

    assert attempts == [1, 2]
    assert len(errors) == 2
    assert str(errors[0]) == "Connection failed"


def test_strategies_presets():
    from microservice_toolbox.conn_manager.manager import (
        new_critical_strategy,
        new_performance_strategy,
        new_standard_strategy,
    )

    nm_crit = new_critical_strategy()
    assert nm_crit.max_retries == -1
    assert nm_crit.jitter == 0.2

    nm_std = new_standard_strategy()
    assert nm_std.max_retries == 10

    nm_perf = new_performance_strategy()
    assert nm_perf.base_delay == 0.1


def test_unified_connect():
    from microservice_toolbox.conn_manager.manager import ConnectionMode

    nm = new_network_manager(max_retries=1, base_delay_ms=10)
    mock_conn = MagicMock()
    nm.establish_connection = MagicMock(return_value=mock_conn)

    # Test BLOCKING
    mc = nm.connect("127.0.0.1", "8080", "1.2.3.4", "test", ConnectionMode.BLOCKING)
    assert mc.current_conn == mock_conn

    # Test NON_BLOCKING
    nm.establish_connection.reset_mock()
    mc_async = nm.connect("127.0.0.1", "8080", "1.2.3.4", "test", ConnectionMode.NON_BLOCKING)
    time.sleep(0.1)
    assert nm.establish_connection.called
    assert mc_async.current_conn == mock_conn

    # Test INDEFINITE
    error_count = 0

    def on_error(attempt, err, _source, _msg):
        nonlocal error_count
        error_count += 1

    nm_indef = new_network_manager(max_retries=2, base_delay_ms=10)
    nm_indef.on_error = on_error
    nm_indef.establish_connection = MagicMock(side_effect=Exception("Fail"))

    # Indefinite should continue past max_retries
    import threading

    thread = threading.Thread(
        target=nm_indef.connect, args=("127.0.0.1", "8080", "1.2.3.4", "test", ConnectionMode.INDEFINITE), daemon=True
    )
    thread.start()

    time.sleep(0.1)
    assert error_count > 2


def test_managed_connection_reconnect_max_retries():
    from microservice_toolbox.conn_manager.errors import MaxRetriesReachedError

    nm = new_network_manager(max_retries=2, base_delay_ms=10)
    nm.establish_connection = MagicMock(side_effect=Exception("Connection failed"))

    mc = nm.connect_blocking("127.0.0.1", "8080", "1.2.3.4", "test")

    with pytest.raises(MaxRetriesReachedError):
        mc.write(b"hello")

    # First reconnect() inside connect_blocking: 2 attempts (i=0, i=1) -> raises, caught in connect_blocking
    # Second reconnect() inside write(): 2 attempts (i=0, i=1) -> raises MaxRetriesReachedError
    # Total calls: 4 (1:1 parity with Go reconnectWithLimit)
    assert nm.establish_connection.call_count == 4


def test_network_manager_connect_capability_resolution():
    mock_ac = MagicMock()
    mock_ac.profile = "prod"
    mock_ac.config.common.public_ip = "198.51.100.1"
    mock_ac.get_listen_addr.return_value = "10.0.0.15:7070"

    from microservice_toolbox.conn_manager.manager import new_network_manager

    nm = new_network_manager(mock_ac)

    mock_conn = MagicMock()
    nm.establish_connection = MagicMock(return_value=mock_conn)

    mc = nm.connect_capability("log-server")
    assert mc.current_conn == mock_conn
    assert mc.get_endpoint() == ("10.0.0.15", "7070")
    assert mc.capability == "log-server"
    assert mc.app_config == mock_ac
    nm.establish_connection.assert_called_once_with("10.0.0.15", "7070", "198.51.100.1", "prod")


def test_network_manager_connect_capability_live_config_refresh():
    addresses = ["10.0.0.15:7070", "10.0.0.15:7070", "10.0.0.25:8080"]
    call_idx = 0

    def mock_get_listen_addr(_cap):
        nonlocal call_idx
        addr = addresses[min(call_idx, len(addresses) - 1)]
        call_idx += 1
        return addr

    mock_ac = MagicMock()
    mock_ac.profile = "test"
    mock_ac.config.common.public_ip = "1.2.3.4"
    mock_ac.get_listen_addr = MagicMock(side_effect=mock_get_listen_addr)

    from microservice_toolbox.conn_manager.manager import new_network_manager

    nm = new_network_manager(max_retries=4, base_delay_ms=5, app_config=mock_ac)

    mock_conn = MagicMock()
    dialed = []

    def mock_establish(ip, port, _pub, _prof):
        addr = f"{ip}:{port}"
        dialed.append(addr)
        if addr == "10.0.0.25:8080":
            return mock_conn
        raise Exception(f"down at {addr}")

    nm.establish_connection = MagicMock(side_effect=mock_establish)

    mc = nm.connect_capability("log-server")
    assert mc.current_conn == mock_conn
    assert mc.get_endpoint() == ("10.0.0.25", "8080")
    assert dialed == ["10.0.0.15:7070", "10.0.0.25:8080"]


def test_realworld_dynamic_failover():
    from microservice_toolbox.conn_manager.manager import new_network_manager

    server1_alive = True
    server1_payloads = []
    server2_payloads = []

    class MockSocket:
        def __init__(self, name, payloads):
            self.name = name
            self.payloads = payloads
            self.closed = False

        def send(self, data):
            if self.name == "server1" and not server1_alive:
                raise Exception("Broken pipe: server1 died")
            self.payloads.append(data)
            return len(data)

        def close(self):
            self.closed = True

    s1_sock = MockSocket("server1", server1_payloads)
    s2_sock = MockSocket("server2", server2_payloads)

    current_cap_addr = "127.0.0.1:9001"

    mock_ac = MagicMock()
    mock_ac.profile = "tcp"
    mock_ac.config.common.public_ip = ""
    mock_ac.get_listen_addr = MagicMock(side_effect=lambda cap: current_cap_addr)

    nm = new_network_manager(max_retries=10, base_delay_ms=5, max_delay_ms=20, app_config=mock_ac)

    def mock_establish(ip_or_ep, port=None, _pub="", _prof=""):
        p = ip_or_ep.port if hasattr(ip_or_ep, "port") else port
        if p == "9001":
            if not server1_alive:
                raise Exception("Connection refused: server1 is dead")
            return s1_sock
        elif p == "9002":
            return s2_sock
        raise Exception(f"Unknown port: {p}")

    nm.establish_connection = MagicMock(side_effect=mock_establish)

    # 1. Connect to capability
    mc = nm.connect_capability("trade-engine")
    assert mc.get_endpoint() == ("127.0.0.1", "9001")

    # 2. Write order-1 to Server 1
    mc.write(b"order-1")
    assert server1_payloads == [b"order-1"]

    # 3. Kill Server 1 and update LiveConfig in AppConfig
    server1_alive = False
    current_cap_addr = "127.0.0.1:9002"

    # 4. Write order-2 -> write fails -> reconnect immediately reads updated AppConfig -> dials Server 2 -> retries write!
    mc.write(b"order-2")

    assert server2_payloads == [b"order-2"]
    assert mc.get_endpoint() == ("127.0.0.1", "9002")


def test_infinite_retry_write_fast_fails_and_recovers_in_background():
    from microservice_toolbox.conn_manager.connection import Endpoint
    from microservice_toolbox.conn_manager.errors import NoConnectionError
    from microservice_toolbox.conn_manager.manager import new_critical_strategy

    ep_v6 = Endpoint("::1", "9020")
    assert ep_v6.address == "[::1]:9020"
    ep_shm = Endpoint("/tmp/log.shm", "")
    assert ep_shm.address == "/tmp/log.shm"

    nm = new_critical_strategy()
    nm.base_delay = 0.02
    nm.max_delay = 0.05

    online = False
    mock_conn = MagicMock()
    mock_conn.send.return_value = 5

    def dial(*_args, **_kwargs):
        if not online:
            raise ConnectionRefusedError("peer offline")
        return mock_conn

    nm.establish_connection = MagicMock(side_effect=dial)
    mc = nm.connect_non_blocking("127.0.0.1", "9020", "", "tcp-hello")

    start = time.monotonic()
    with pytest.raises(NoConnectionError):
        mc.write(b"hello")
    assert (time.monotonic() - start) < 0.2

    online = True
    deadline = time.monotonic() + 1.0
    while mc.current_conn is None and time.monotonic() < deadline:
        time.sleep(0.02)

    assert mc.current_conn is mock_conn
    assert mc.write(b"hello") == 5
    mc.close()


def test_establish_connection_propagates_local_tls_config(monkeypatch):
    from microservice_toolbox.config.local_tls import LocalTLSConfig
    from microservice_toolbox.conn_manager import manager as cm_mgr

    captured = {}

    class DummySocketConfig:
        def __init__(self, **kwargs):
            captured["cfg"] = kwargs

    class DummySafeSocketModule:
        SocketConfig = DummySocketConfig

        @staticmethod
        def create_with_config(profile, address, config, socket_type, auto_connect):
            captured["call"] = (profile, address, socket_type, auto_connect)
            return MagicMock()

    monkeypatch.setattr(cm_mgr, "safesocket", DummySafeSocketModule)

    mock_ac = MagicMock()
    mock_ac.get_service_name.return_value = "trade-svc"
    mock_ac.get_local_tls_config.return_value = LocalTLSConfig(
        cert_file="/etc/tls/trade.crt",
        key_file="/etc/tls/trade.key",
        ca_file="/etc/tls/ca.crt",
        verify_client=True,
    )
    mock_ac.get_local.return_value = "strict"

    nm = new_network_manager(app_config=mock_ac, connect_timeout_ms=1500)
    nm.establish_connection("127.0.0.1", "9020", "198.51.100.2", "standalone")

    assert captured["call"] == ("auto", "127.0.0.1:9020", "client", True)
    assert captured["cfg"]["cert_file"] == "/etc/tls/trade.crt"
    assert captured["cfg"]["key_file"] == "/etc/tls/trade.key"
    assert captured["cfg"]["ca_file"] == "/etc/tls/ca.crt"
    assert captured["cfg"]["tls_mode"] == "strict"
    assert captured["cfg"]["verify_client"] is True
    assert captured["cfg"]["handshake_timeout_ms"] == 1500


def test_managed_connection_partial_write_does_not_replay():
    from microservice_toolbox.conn_manager.errors import WriteFailedError

    class PartialWriteError(OSError):
        def __init__(self, msg, bytes_written):
            super().__init__(msg)
            self.bytes_written = bytes_written

    nm = new_network_manager(max_retries=3, base_delay_ms=5)
    mock_conn = MagicMock()
    mock_conn.send.side_effect = PartialWriteError("broken pipe mid-frame", bytes_written=4)
    nm.establish_connection = MagicMock(return_value=mock_conn)

    mc = nm.connect_blocking("127.0.0.1", "9020", "", "auto")
    with pytest.raises(WriteFailedError, match="partial write"):
        mc.write(b"framed-message")

    assert mock_conn.send.call_count == 1
    assert nm.establish_connection.call_count == 1
    assert mock_conn.close.called
    assert mc.current_conn is None


def test_managed_connection_receive_failure_invalidates_and_reconnects():
    nm = new_network_manager(max_retries=3, base_delay_ms=5)
    conn1 = MagicMock()
    conn1.receive.side_effect = ConnectionResetError("peer reset")
    conn2 = MagicMock()
    conn2.receive.return_value = b"recovered-payload"
    nm.establish_connection = MagicMock(side_effect=[conn1, conn2])

    mc = nm.connect_blocking("127.0.0.1", "9100", "", "auto")
    with pytest.raises(ConnectionResetError, match="peer reset"):
        mc.receive()

    assert conn1.close.called
    assert mc.current_conn is None
    assert nm.establish_connection.call_count == 1

    # Subsequent receive reconnects onto conn2 without reusing stale conn1
    assert mc.receive() == b"recovered-payload"
    assert nm.establish_connection.call_count == 2
    assert conn1.receive.call_count == 1
    mc.close()


def test_managed_connection_concurrent_receive_write_and_close_interrupts_receive():
    import threading
    from microservice_toolbox.conn_manager.errors import NoConnectionError

    recv_entered = threading.Event()
    unblock_recv = threading.Event()

    class BlockingDuplexSocket:
        def __init__(self):
            self.closed = False
            self.writes = []

        def receive(self, _max_length):
            recv_entered.set()
            unblock_recv.wait(timeout=2.0)
            raise OSError("socket closed")

        def send(self, data):
            self.writes.append(data)
            return len(data)

        def close(self):
            self.closed = True
            unblock_recv.set()

    sock = BlockingDuplexSocket()
    nm = new_network_manager(max_retries=2, base_delay_ms=5)
    nm.establish_connection = MagicMock(return_value=sock)
    mc = nm.connect_blocking("127.0.0.1", "9101", "", "auto")

    recv_errors = []

    def reader():
        try:
            mc.receive()
        except Exception as exc:
            recv_errors.append(exc)

    t = threading.Thread(target=reader, daemon=True)
    t.start()
    assert recv_entered.wait(timeout=1.0)

    # Concurrent write must not be blocked by receive
    assert mc.write(b"ping") == 4
    assert sock.writes == [b"ping"]

    start = time.monotonic()
    mc.close()
    t.join(timeout=1.0)
    assert not t.is_alive()
    assert (time.monotonic() - start) < 0.3
    assert sock.closed
    assert mc.current_conn is None
    assert len(recv_errors) == 1 and isinstance(recv_errors[0], NoConnectionError)


def test_managed_connection_reconnect_mode_blocking_vs_background_and_close_cancel():
    import threading
    from microservice_toolbox.conn_manager.errors import NoConnectionError
    from microservice_toolbox.conn_manager.manager import ReconnectMode

    # 1. Explicit BLOCKING with max_retries == -1 blocks until peer recovers
    nm_block = new_network_manager(
        max_retries=-1, base_delay_ms=10, max_delay_ms=20, jitter=0.0, reconnect_mode=ReconnectMode.BLOCKING
    )
    assert nm_block.effective_reconnect_mode() == ReconnectMode.BLOCKING
    attempts = 0
    healthy = MagicMock()
    healthy.send.return_value = 7

    def dial_recover(*_args, **_kwargs):
        nonlocal attempts
        attempts += 1
        if attempts < 3:
            raise ConnectionRefusedError("starting")
        return healthy

    nm_block.establish_connection = MagicMock(side_effect=dial_recover)
    mc = nm_block.connect_blocking("127.0.0.1", "9102", "", "auto")
    assert mc.write(b"payload") == 7
    assert attempts == 3
    mc.close()

    # 2. Explicit BLOCKING cancels immediately on close() during long backoff sleep
    nm_cancel = new_network_manager(
        max_retries=-1, base_delay_ms=2000, max_delay_ms=2000, jitter=0.0, reconnect_mode=ReconnectMode.BLOCKING
    )
    first_dial = threading.Event()

    def dial_offline(*_args, **_kwargs):
        first_dial.set()
        raise ConnectionRefusedError("offline")

    nm_cancel.establish_connection = MagicMock(side_effect=dial_offline)
    mc_cancel = nm_cancel.connect_non_blocking("127.0.0.1", "9103", "", "auto")
    assert first_dial.wait(timeout=1.0)
    time.sleep(0.02)

    errs = []
    writer = threading.Thread(target=lambda: errs.append(_capture_exc(lambda: mc_cancel.write(b"x"))), daemon=True)
    writer.start()
    time.sleep(0.02)

    cancel_start = time.monotonic()
    mc_cancel.close()
    writer.join(timeout=1.0)
    assert not writer.is_alive()
    assert (time.monotonic() - cancel_start) < 0.3
    assert len(errs) == 1 and isinstance(errs[0], NoConnectionError)

    # 3. BACKGROUND with max_retries == -1 also fast-fails receive() instead of blocking
    nm_bg = new_network_manager(max_retries=-1, base_delay_ms=10, max_delay_ms=20, jitter=0.0)
    assert nm_bg.effective_reconnect_mode() == ReconnectMode.BACKGROUND
    nm_bg.establish_connection = MagicMock(side_effect=ConnectionRefusedError("offline"))
    mc_bg = nm_bg.connect_non_blocking("127.0.0.1", "9104", "", "auto")
    start = time.monotonic()
    with pytest.raises(NoConnectionError):
        mc_bg.receive()
    assert (time.monotonic() - start) < 0.2
    mc_bg.close()


def _capture_exc(fn):
    try:
        fn()
        return None
    except Exception as exc:
        return exc


def test_managed_connection_retry_write_partial_returns_delivery_unknown():
    from microservice_toolbox.conn_manager.errors import DeliveryUnknownError

    class PartialWriteError(OSError):
        def __init__(self, msg, bytes_written):
            super().__init__(msg)
            self.bytes_written = bytes_written

    nm = new_network_manager(max_retries=3, base_delay_ms=5)
    conn1 = MagicMock()
    conn1.send.side_effect = ConnectionResetError("not sent (0 bytes)")
    conn2 = MagicMock()
    conn2.send.side_effect = PartialWriteError("retry partial write", bytes_written=6)
    nm.establish_connection = MagicMock(side_effect=[conn1, conn2])

    mc = nm.connect_blocking("127.0.0.1", "9105", "", "auto")
    with pytest.raises(DeliveryUnknownError) as exc_info:
        mc.write(b"order-retry-partial")

    assert exc_info.value.bytes_written == 6
    assert conn1.close.called
    assert conn2.close.called
    assert mc.current_conn is None
    mc.close()





