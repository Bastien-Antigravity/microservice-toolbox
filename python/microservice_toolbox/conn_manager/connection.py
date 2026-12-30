#!/usr/bin/env python
# coding:utf-8
"""
ESSENTIAL PROCESS:
ManagedConnection wraps a connection and handles automatic reconnection.
Provides a 'self-healing' interface that triggers background recovery upon failure.

DATA FLOW:
1. Operations (write) check for active connection.
2. If failure occurs, triggers reconnect loop.
3. Retries operation once connection is restored.

KEY PARAMETERS:
- ip/port: Targeted connection endpoint.
- nm: Parent NetworkManager providing reconnection policies.
"""

from threading import (
    Event as threadingEvent,
    Lock as threadingLock,
    Thread as threadingThread,
    current_thread as threadingCurrentThread,
)
from time import monotonic as timeMonotonic
from typing import TYPE_CHECKING as typeChecking, Any as typeAny, Optional as typeOptional, Tuple as typeTuple

from .. import wiretap
from .errors import (
    DeliveryUnknownError,
    MaxRetriesReachedError,
    NoConnectionError,
    WriteFailedError,
)

if typeChecking:
    from .manager import NetworkManager

# -----------------------------------------------------------------------------------------------


class Endpoint:
    """Immutable destination coordinates holding pre-formatted Address and WireTap framing."""

    __slots__ = ("ip", "port", "public_ip", "profile", "address", "wiretap_framing")

    def __init__(self, ip: str, port: str, public_ip: str = "", profile: str = ""):
        self.ip = ip
        self.port = port
        self.public_ip = public_ip
        self.profile = profile
        if not port:
            self.address = ip
        else:
            clean_ip = ip[1:-1] if ip.startswith("[") and ip.endswith("]") else ip
            self.address = f"[{clean_ip}]:{port}" if ":" in clean_ip else f"{clean_ip}:{port}"
        prof = profile if profile not in ("", "standalone", "test", "staging", "production", "default") else "auto"
        self.wiretap_framing = f"SafeSocket/TCP ({prof})"


# -----------------------------------------------------------------------------------------------


class ManagedConnection:
    """
    ManagedConnection wraps a connection and handles automatic reconnection.
    """

    Name = "ManagedConnection"

    # -----------------------------------------------------------------------------------------------

    def __init__(
        self,
        ip: str,
        port: str,
        public_ip: str,
        profile: str,
        nm: "NetworkManager",
        app_config: typeOptional[typeAny] = None,
        capability: typeOptional[str] = None,
    ):
        self.endpoint = Endpoint(ip, port, public_ip, profile)
        self.nm = nm
        self.app_config = app_config or (nm.app_config if nm else None)
        self.capability = capability
        self.current_conn = None
        self._reconnecting = False
        self._reconnecting_bg = False
        self._bg_thread: typeOptional[threadingThread] = None
        self._closed = False
        self._close_event = threadingEvent()
        self._lock = threadingLock()
        self._dial_lock = threadingLock()
        self._last_reconnect_warn: float = 0.0
        self._suppressed_reconnect_warns: int = 0

    # -----------------------------------------------------------------------------------------------

    def update_endpoint(self, ip: str, port: str) -> None:
        """Atomically updates the connection target coordinates."""
        ep = self.endpoint
        self.endpoint = Endpoint(ip, port, ep.public_ip, ep.profile)

    # -----------------------------------------------------------------------------------------------

    def get_endpoint(self) -> typeTuple[str, str]:
        """Returns current target coordinates."""
        ep = self.endpoint
        return ep.ip, ep.port

    # -----------------------------------------------------------------------------------------------

    def _current_endpoint(self) -> Endpoint:
        """Returns the active Endpoint, refreshing from AppConfig if bound to a capability."""
        ep = self.endpoint
        if self.app_config is not None and self.capability:
            try:
                new_addr = self.app_config.get_listen_addr(self.capability)
                if new_addr != ep.address and ":" in new_addr:
                    new_ip, new_port = new_addr.rsplit(":", 1)
                    self.update_endpoint(new_ip, new_port)
                    ep = self.endpoint
            except Exception as exc:
                if self.nm is not None and self.nm.logger is not None:
                    self.nm.logger.debug(
                        f"{self.Name} : endpoint refresh skipped for capability '{self.capability}': {exc}"
                    )
        return ep

    # -----------------------------------------------------------------------------------------------

    def _sync_app_config(self) -> None:
        """Executes 3-strike AppConfig synchronization when bound to remote distributed-config."""
        if self.app_config is None:
            return
        get_status = getattr(self.app_config, "get_status", None)
        if callable(get_status):
            try:
                status = get_status()
                if getattr(status, "mode", "") == "LOCAL_ONLY" or getattr(status, "remote_sync", "") == "DISABLED":
                    return
            except Exception as exc:
                if self.nm and self.nm.logger:
                    self.nm.logger.debug(f"{self.Name} : status check notice before sync: {exc}")
        cfg_obj = getattr(self.app_config, "config", None)
        sync_fn = getattr(cfg_obj, "sync", None) if cfg_obj is not None else None
        if callable(sync_fn):
            try:
                sync_fn()
            except Exception as exc:
                if self.nm and self.nm.logger:
                    self.nm.logger.debug(f"{self.Name} : 3-strike AppConfig sync notice: {exc}")

    # -----------------------------------------------------------------------------------------------

    def _emit_wiretap_lifecycle(self, delta: int, summary: str) -> None:
        if not wiretap.is_enabled():
            return
        ep = self.endpoint
        target = self.capability or ep.address
        wiretap.record_event(
            source=wiretap.get_local_service(),
            target=target,
            protocol="SAFESOCKET",
            framing=ep.wiretap_framing,
            channel="safesocket:lifecycle",
            category="lifecycle",
            direction="outbound",
            payload_summary=summary,
            bytes_count=0,
            is_err=False,
            conn_delta=delta,
        )

    # -----------------------------------------------------------------------------------------------

    def _emit_wiretap_io(self, direction: str, byte_count: int, is_err: bool) -> None:
        if not wiretap.is_enabled():
            return
        ep = self.endpoint
        target = self.capability or ep.address
        channel = "safesocket:heartbeat" if byte_count == 0 else "safesocket:frame"
        category = "heartbeat" if byte_count == 0 else "frame"
        wiretap.record_event(
            source=wiretap.get_local_service(),
            target=target,
            protocol="SAFESOCKET",
            framing=ep.wiretap_framing,
            channel=channel,
            category=category,
            direction=direction,
            payload_summary=direction,
            bytes_count=byte_count,
            is_err=is_err,
            conn_delta=0,
        )

    # -----------------------------------------------------------------------------------------------

    def _dial_once(self, ep: typeOptional[Endpoint] = None) -> Endpoint:
        """Performs a single serialized dial attempt without backoff sleep."""
        with self._dial_lock:
            if self._closed:
                raise NoConnectionError(f"{self.Name} : connection is closed")
            if self.current_conn is not None:
                return self.endpoint
            if ep is None:
                ep = self._current_endpoint()
            conn = self.nm.establish_connection(ep.ip, ep.port, ep.public_ip, ep.profile)
            with self._lock:
                if self._closed:
                    try:
                        conn.close()
                    except Exception as close_err:
                        self.nm.logger.debug(f"{self.Name} : close after shutdown failed: {close_err}")
                    raise NoConnectionError(f"{self.Name} : connection closed during dial")
                self.current_conn = conn
                self._last_reconnect_warn = 0.0
                self._suppressed_reconnect_warns = 0
            self._emit_wiretap_lifecycle(1, "connect")
            self.nm.logger.logon(f"{self.Name} : Connected to {ep.address}")
            return ep

    # -----------------------------------------------------------------------------------------------

    def _use_background_reconnect(self) -> bool:
        """Returns True when operational recovery uses non-blocking BACKGROUND mode."""
        if self.nm is None:
            return False
        eff_fn = getattr(self.nm, "effective_reconnect_mode", None)
        if callable(eff_fn):
            return int(eff_fn()) == 0
        return self.nm.max_retries == -1

    # -----------------------------------------------------------------------------------------------

    def _invalidate_conn(self, *, failed_conn: typeAny, reason: str) -> None:
        """Atomically invalidates and closes failed_conn if it is still the active socket."""
        removed = None
        with self._lock:
            if self.current_conn is failed_conn:
                removed = self.current_conn
                self.current_conn = None
        if removed is not None:
            try:
                removed.close()
            except Exception as close_err:
                if self.nm is not None and self.nm.logger is not None:
                    self.nm.logger.debug(f"{self.Name} : failed closing stale socket ({reason}): {close_err}")
            self._emit_wiretap_lifecycle(-1, "disconnect")
            if not self._closed and self.nm is not None and self.nm.logger is not None:
                self.nm.logger.logout(f"{self.Name} : Session to {self.endpoint.address} lost ({reason})")

    # -----------------------------------------------------------------------------------------------

    def _ensure_connected(self) -> typeAny:
        """Ensures an active socket exists using the configured ReconnectMode."""
        if self._closed:
            raise NoConnectionError(f"{self.Name} : connection is closed")

        conn = self.current_conn
        if conn is not None:
            return conn

        if self._use_background_reconnect():
            if self._reconnecting_bg:
                raise NoConnectionError(f"{self.Name} : background reconnect in progress")
            try:
                self._dial_once()
            except Exception as dial_err:
                self._trigger_background_reconnect()
                raise NoConnectionError(f"{self.Name} : {dial_err}") from dial_err
        else:
            self.reconnect()

        conn = self.current_conn
        if conn is None:
            raise NoConnectionError(f"{self.Name} : connection is unavailable")
        return conn

    # -----------------------------------------------------------------------------------------------

    def _trigger_background_reconnect(self) -> None:
        """Spawns at most one tracked background reconnect worker honoring nm.max_retries."""
        limit = self.nm.max_retries if self.nm is not None else -1

        def _worker() -> None:
            try:
                self._reconnect_with_limit(limit)
            except Exception as exc:
                if self.nm is not None and self.nm.logger is not None:
                    self.nm.logger.debug(f"{self.Name} : background reconnect stopped: {exc}")
            finally:
                with self._lock:
                    self._reconnecting_bg = False

        with self._lock:
            if self._closed or self._reconnecting_bg:
                return
            self._reconnecting_bg = True
            worker_thread = threadingThread(target=_worker, daemon=True)
            self._bg_thread = worker_thread
        worker_thread.start()

    # -----------------------------------------------------------------------------------------------

    def _raise_if_delivery_unknown(self, *, conn: typeAny, data: bytes, exc: Exception) -> None:
        """Classifies partial/uncertain write failures as DeliveryUnknownError and invalidates conn."""
        partial_bytes = getattr(exc, "bytes_written", 0) or 0
        is_delivery_unknown = (
            partial_bytes > 0
            or getattr(exc, "status", None) == 2
            or "DELIVERY_UNKNOWN" in str(exc)
        )
        if is_delivery_unknown:
            self.nm.logger.error(
                f"{self.Name} : Partial/uncertain write ({partial_bytes}/{len(data)} bytes) failed ({exc}). Closing stream without replay."
            )
            self._invalidate_conn(failed_conn=conn, reason=f"partial write: {exc}")
            raise DeliveryUnknownError(
                f"DELIVERY_UNKNOWN: partial write ({partial_bytes}/{len(data)} bytes) cannot safely auto-retry: {exc}",
                bytes_written=partial_bytes,
            ) from exc

    # -----------------------------------------------------------------------------------------------

    def write(self, data: bytes) -> typeAny:
        """
        Writes data to the connection, applying BACKGROUND (fast-fail + async recovery)
        or BLOCKING reconnection according to NetworkManager.effective_reconnect_mode().
        """
        conn = self._ensure_connected()

        try:
            res = conn.send(data)
            self._emit_wiretap_io("outbound", len(data), False)
            return res
        except Exception as e:
            self._emit_wiretap_io("outbound", 0, True)
            self._raise_if_delivery_unknown(conn=conn, data=data, exc=e)

            self._invalidate_conn(failed_conn=conn, reason=f"write failed: {e}")
            if self._closed:
                raise NoConnectionError(f"{self.Name} : connection is closed") from e

            if self._use_background_reconnect():
                try:
                    self._dial_once()
                except Exception as dial_err:
                    self._trigger_background_reconnect()
                    raise WriteFailedError(f"base write error: {e}; fast reconnect error: {dial_err}") from dial_err
            else:
                try:
                    self.reconnect()
                except Exception as re_err:
                    raise WriteFailedError(f"base write error: {e}; reconnect error: {re_err}") from re_err

            retry_conn = self.current_conn
            if retry_conn is None:
                raise WriteFailedError("reconnection succeeded but current_conn is still None")
            try:
                res = retry_conn.send(data)
                self._emit_wiretap_io("outbound", len(data), False)
                return res
            except Exception as retry_err:
                self._emit_wiretap_io("outbound", 0, True)
                self._raise_if_delivery_unknown(conn=retry_conn, data=data, exc=retry_err)
                self._invalidate_conn(failed_conn=retry_conn, reason=f"retry write failed: {retry_err}")
                raise WriteFailedError(f"retry write error: {retry_err}") from retry_err

    # -----------------------------------------------------------------------------------------------

    def receive(self, max_length: int = 65535) -> bytes:
        """
        Reads a framed message from the active connection. On read failure, invalidates
        and closes the failed socket and propagates the error without silently retrying.
        """
        conn = self._ensure_connected()

        try:
            payload = conn.receive(max_length)
            self._emit_wiretap_io("inbound", len(payload) if payload else 0, False)
            return payload
        except Exception as e:
            self._emit_wiretap_io("inbound", 0, True)
            self._invalidate_conn(failed_conn=conn, reason=f"receive failed: {e}")
            if self._closed:
                raise NoConnectionError(f"{self.Name} : connection is closed") from e
            raise

    # -----------------------------------------------------------------------------------------------

    def close(self) -> None:
        """
        Closes the underlying connection, interrupts any pending reconnect wait,
        and joins the tracked background reconnect worker if running.
        """
        had_conn = False
        bg_thread: typeOptional[threadingThread] = None
        self._close_event.set()
        with self._lock:
            self._closed = True
            bg_thread = self._bg_thread
            self._bg_thread = None
            if self.current_conn:
                had_conn = True
                try:
                    self.current_conn.close()
                finally:
                    self.current_conn = None
        if bg_thread is not None and bg_thread.is_alive() and bg_thread is not threadingCurrentThread():
            bg_thread.join(timeout=1.0)
        if had_conn:
            self._emit_wiretap_lifecycle(-1, "disconnect")
            if self.nm is not None and self.nm.logger is not None:
                self.nm.logger.logout(f"{self.Name} : Disconnected from {self.endpoint.address}")

    # -----------------------------------------------------------------------------------------------

    def reconnect(self) -> None:
        """Attempts to reconnect according to the parent NetworkManager's max_retries policy."""
        limit = self.nm.max_retries if self.nm is not None else 0
        self._reconnect_with_limit(limit)

    # -----------------------------------------------------------------------------------------------

    def _log_reconnect_failure(self, *, attempt: int, address: str, err: Exception, delay: float) -> None:
        """Logs reconnect failures at WARNING every 30s (first attempt immediately) and DEBUG in-between."""
        if self.nm is None or self.nm.logger is None:
            return
        now = timeMonotonic()
        if attempt == 1 or self._last_reconnect_warn == 0.0 or (now - self._last_reconnect_warn) >= 30.0:
            suppressed = self._suppressed_reconnect_warns
            self._suppressed_reconnect_warns = 0
            self._last_reconnect_warn = now
            suffix = f" (suppressed {suppressed} intermediate retries)" if suppressed > 0 else ""
            self.nm.logger.warning(
                f"{self.Name} : Reconnect attempt {attempt} to {address} failed: {err}. "
                f"Retrying in {delay:.2f}s...{suffix}"
            )
        else:
            self._suppressed_reconnect_warns += 1
            self.nm.logger.debug(
                f"{self.Name} : Reconnect attempt {attempt} to {address} failed: {err}. "
                f"Retrying in {delay:.2f}s..."
            )

    # -----------------------------------------------------------------------------------------------

    def _reconnect_with_limit(self, max_retries: int) -> None:
        """
        Attempts to reconnect with exponential backoff up to max_retries total attempts (-1 for infinite).
        Matches Go reconnectWithLimit attempt counting (1:1 parity).
        """
        if self._closed:
            raise NoConnectionError(f"{self.Name} : connection is closed")

        while True:
            with self._lock:
                if self._closed:
                    raise NoConnectionError(f"{self.Name} : connection is closed")
                if not self._reconnecting:
                    self._reconnecting = True
                    break
                if self.current_conn is not None:
                    return
            if self._close_event.wait(0.05):
                raise NoConnectionError(f"{self.Name} : connection is closed")

        i = 0
        last_err: typeOptional[Exception] = None

        while max_retries == -1 or i < max_retries:
            if self._closed:
                with self._lock:
                    self._reconnecting = False
                raise NoConnectionError(f"{self.Name} : connection is closed")

            attempt = i + 1
            ep = self._current_endpoint()

            try:
                self._dial_once(ep)
                with self._lock:
                    self._reconnecting = False
                return
            except Exception as e:
                last_err = e
                if self.nm.on_error:
                    self.nm.on_error(
                        attempt, e, "NetworkManager", f"Failed to recover connection to {ep.address}"
                    )

                if attempt % 3 == 0:
                    self._sync_app_config()

                if max_retries != -1 and (i + 1) >= max_retries:
                    break

                delay = self.nm.get_next_delay(i)
                self._log_reconnect_failure(attempt=attempt, address=ep.address, err=e, delay=delay)
                if self._close_event.wait(delay):
                    with self._lock:
                        self._reconnecting = False
                    raise NoConnectionError(f"{self.Name} : connection is closed") from e
                i += 1

        with self._lock:
            self._reconnecting = False
        ep = self._current_endpoint()
        if self.nm is not None and self.nm.logger is not None:
            self.nm.logger.error(
                f"{self.Name} : Reached max retries ({max_retries}) for {ep.address}: {last_err}"
            )
        raise MaxRetriesReachedError(
            f"{self.Name} : reached max retries {max_retries} for {ep.address}"
        ) from last_err

