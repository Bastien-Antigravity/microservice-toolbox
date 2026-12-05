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

from threading import Lock as threadingLock, Thread as threadingThread
from time import sleep as timeSleep
from typing import TYPE_CHECKING as typeChecking, Any as typeAny, Optional as typeOptional, Tuple as typeTuple

from .errors import MaxRetriesReachedError, NoConnectionError, WriteFailedError

if typeChecking:
    from .manager import NetworkManager

# -----------------------------------------------------------------------------------------------


class Endpoint:
    """Immutable destination coordinates holding pre-formatted Address."""

    __slots__ = ("ip", "port", "public_ip", "profile", "address")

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
        self._closed = False
        self._lock = threadingLock()
        self._dial_lock = threadingLock()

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
            except Exception:
                pass
        return ep

    # -----------------------------------------------------------------------------------------------

    def _sync_app_config(self) -> None:
        """Executes 3-strike AppConfig synchronization when bound to distributed-config."""
        if self.app_config is not None and hasattr(self.app_config, "config"):
            sync_fn = getattr(self.app_config.config, "sync", None)
            if callable(sync_fn):
                try:
                    sync_fn()
                except Exception as exc:
                    if self.nm and self.nm.logger:
                        self.nm.logger.debug(f"{self.Name} : 3-strike AppConfig sync notice: {exc}")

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
            self.nm.logger.info(f"{self.Name} : Reconnected to {ep.address}")
            return ep

    # -----------------------------------------------------------------------------------------------

    def _trigger_background_reconnect(self) -> None:
        """Spawns at most one background reconnect worker for infinite-retry policies."""
        with self._lock:
            if self._closed or self._reconnecting_bg:
                return
            self._reconnecting_bg = True

        def _worker() -> None:
            try:
                self._reconnect_with_limit(-1)
            except Exception as exc:
                self.nm.logger.debug(f"{self.Name} : background reconnect stopped: {exc}")
            finally:
                with self._lock:
                    self._reconnecting_bg = False

        threadingThread(target=_worker, daemon=True).start()

    # -----------------------------------------------------------------------------------------------

    def write(self, data: bytes) -> typeAny:
        """
        Writes data to the connection, fast-failing with background recovery when max_retries == -1
        or synchronously reconnecting up to max_retries when bounded.
        """
        if self._closed:
            raise NoConnectionError(f"{self.Name} : connection is closed")

        conn = self.current_conn

        if conn is None:
            if self.nm is not None and self.nm.max_retries == -1:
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
            raise WriteFailedError(f"{self.Name} : connection is unavailable before write")

        try:
            return conn.send(data)
        except Exception as e:
            self.nm.logger.warning("{0} : Write failed ({1}). Reconnecting...".format(self.Name, e))

            with self._lock:
                if self.current_conn is conn:
                    try:
                        self.current_conn.close()
                    except Exception as close_err:
                        self.nm.logger.debug(f"{self.Name} : failed closing stale socket: {close_err}")
                    self.current_conn = None

            if self.nm is not None and self.nm.max_retries == -1:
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

            conn = self.current_conn
            if conn is None:
                raise WriteFailedError("reconnection succeeded but current_conn is still None")
            return conn.send(data)

    # -----------------------------------------------------------------------------------------------

    def close(self) -> None:
        """
        Closes the underlying connection.
        """
        with self._lock:
            self._closed = True
            if self.current_conn:
                try:
                    self.current_conn.close()
                finally:
                    self.current_conn = None

    # -----------------------------------------------------------------------------------------------

    def reconnect(self) -> None:
        """Attempts to reconnect according to the parent NetworkManager's max_retries policy."""
        limit = self.nm.max_retries if self.nm is not None else 0
        self._reconnect_with_limit(limit)

    # -----------------------------------------------------------------------------------------------

    def _reconnect_with_limit(self, max_retries: int) -> None:
        """
        Attempts to reconnect with exponential backoff up to max_retries (-1 for infinite).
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
            timeSleep(0.05)

        i = 0

        while True:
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
                if max_retries != -1 and i >= max_retries:
                    with self._lock:
                        self._reconnecting = False
                    raise MaxRetriesReachedError(
                        f"{self.Name} : reached max retries {max_retries} for {ep.address}"
                    ) from e

                if self.nm.on_error:
                    self.nm.on_error(
                        attempt, e, "NetworkManager", f"Failed to recover connection to {ep.address}"
                    )

                if attempt % 3 == 0:
                    self._sync_app_config()

                delay = self.nm.get_next_delay(i)
                timeSleep(delay)
                i += 1

