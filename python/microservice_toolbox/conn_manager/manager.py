#!/usr/bin/env python
# coding:utf-8

"""
ESSENTIAL PROCESS:
NetworkManager handles reliable connection establishment with retries.
Implements resilient strategies including backoff, jitter, and unified error reporting.

DATA FLOW:
1. Attempts to establish connection via EstablishConnection.
2. If failure occurs, calculates backoff/jitter and retries until max_retries or success.
3. Provides blocking and non-blocking entry points for connection management.

KEY PARAMETERS:
- max_retries: Support for infinite retries (-1).
- base_delay_ms: Initial delay before first retry.
- jitter: Randomness factor (0.0 to 1.0).
"""

from enum import IntEnum as enumIntEnum
from math import pow as mathPow
from random import uniform as randomUniform
from threading import Thread as threadingThread
from time import monotonic as timeMonotonic, sleep as timeSleep
from typing import (
    Any as typeAny,
    Callable as typeCallable,
    Optional as typeOptional,
)

try:
    from safesocket import safesocket
except (ImportError, OSError):
    # Handle the case where safesocket or its shared library is not installed/linked yet
    safesocket = None

from ..logger import Logger, ensure_safe_logger
from .connection import Endpoint, ManagedConnection
from .errors import MaxRetriesReachedError

# -----------------------------------------------------------------------------------------------

OnErrorHandler = typeCallable[[int, Exception, str, str], None]

# -----------------------------------------------------------------------------------------------


class ConnectionMode(enumIntEnum):
    """
    Defines how the manager handles the initial connection.
    """

    BLOCKING = 0
    NON_BLOCKING = 1
    INDEFINITE = 2


# -----------------------------------------------------------------------------------------------


class ReconnectMode(enumIntEnum):
    """
    Defines how operational I/O (write/receive) recovers when disconnected.
    """

    BACKGROUND = 0
    BLOCKING = 1


# -----------------------------------------------------------------------------------------------


class NetworkManager:
    """
    NetworkManager handles reliable connection establishment with retries.
    """

    Name = "NetworkManager"

    # -----------------------------------------------------------------------------------------------

    def __init__(
        self,
        max_retries: int = -1,
        base_delay_ms: int = 200,
        max_delay_ms: int = 5000,
        connect_timeout_ms: int = 2000,
        backoff: float = 2.0,
        jitter: float = 0.2,
        on_error: typeOptional[OnErrorHandler] = None,
        logger: typeOptional[Logger] = None,
        app_config: typeOptional[typeAny] = None,
        reconnect_mode: typeOptional[ReconnectMode] = None,
    ):
        self.max_retries = max_retries
        self.base_delay = base_delay_ms / 1000.0
        self.max_delay = max_delay_ms / 1000.0
        self.connect_timeout = connect_timeout_ms / 1000.0
        self.backoff = backoff
        self.jitter = jitter
        self.on_error = on_error
        self.logger = ensure_safe_logger(logger)
        self.app_config = app_config
        self.reconnect_mode = reconnect_mode

    # -----------------------------------------------------------------------------------------------

    def with_reconnect_mode(self, mode: ReconnectMode) -> "NetworkManager":
        """Explicitly sets operational write/receive recovery mode (BACKGROUND or BLOCKING)."""
        self.reconnect_mode = mode
        return self

    # -----------------------------------------------------------------------------------------------

    def effective_reconnect_mode(self) -> ReconnectMode:
        """Returns configured reconnect_mode, defaulting max_retries == -1 to BACKGROUND and >= 0 to BLOCKING."""
        if self.reconnect_mode is not None:
            return self.reconnect_mode
        return ReconnectMode.BACKGROUND if self.max_retries == -1 else ReconnectMode.BLOCKING

    # -----------------------------------------------------------------------------------------------

    def get_next_delay(self, attempt: int) -> float:
        """
        Calculates the delay for the next attempt using backoff and jitter.
        """
        delay = self.base_delay * mathPow(self.backoff, attempt)
        if delay > self.max_delay:
            delay = self.max_delay

        if self.jitter > 0:
            delay += randomUniform(0, self.jitter * delay)
            if delay > self.max_delay:
                delay = self.max_delay

        return delay

    # -----------------------------------------------------------------------------------------------

    def establish_connection(
        self, endpoint_or_ip: typeAny, port: typeOptional[str] = None, public_ip: str = "", profile: str = ""
    ) -> typeAny:
        """
        Attempts a single connection using immutable Endpoint pointer or raw coordinates,
        propagating AppConfig LocalTLSConfig and handshake timeouts into SafeSocket.
        """
        if safesocket is None:
            raise ImportError("{0} : safesocket library not found".format(self.Name))

        if isinstance(endpoint_or_ip, Endpoint):
            ep = endpoint_or_ip
        else:
            ep = Endpoint(str(endpoint_or_ip), port or "", public_ip, profile)

        norm_profile = ep.profile.strip() if isinstance(ep.profile, str) else ""
        if norm_profile in ("", "standalone", "test", "staging", "production", "default"):
            norm_profile = "auto"

        socket_cfg_cls = getattr(safesocket, "SocketConfig", None)
        create_with_cfg = getattr(safesocket, "create_with_config", None)
        if socket_cfg_cls is not None and callable(create_with_cfg):
            cfg_kwargs = {
                "public_ip": ep.public_ip,
                "handshake_timeout_ms": int(self.connect_timeout * 1000),
            }
            if self.app_config is not None:
                get_tls = getattr(self.app_config, "get_local_tls_config", None)
                get_svc = getattr(self.app_config, "get_service_name", None)
                get_local = getattr(self.app_config, "get_local", None)
                if callable(get_tls):
                    svc_name = get_svc() if callable(get_svc) else ""
                    tls_cfg = get_tls(svc_name)
                    if tls_cfg is not None:
                        cfg_kwargs["cert_file"] = getattr(tls_cfg, "cert_file", "") or ""
                        cfg_kwargs["key_file"] = getattr(tls_cfg, "key_file", "") or ""
                        cfg_kwargs["ca_file"] = getattr(tls_cfg, "ca_file", "") or ""
                        cfg_kwargs["verify_client"] = getattr(tls_cfg, "verify_client", None)
                if callable(get_local):
                    tls_mode = get_local("tls.mode")
                    if tls_mode:
                        cfg_kwargs["tls_mode"] = str(tls_mode).strip()
            try:
                sock_cfg = socket_cfg_cls(**cfg_kwargs)
            except TypeError:
                sock_cfg = socket_cfg_cls(
                    public_ip=ep.public_ip,
                    handshake_timeout_ms=int(self.connect_timeout * 1000),
                )
            return create_with_cfg(norm_profile, ep.address, sock_cfg, "client", True)

        create_fn = getattr(safesocket, "create_hybrid", safesocket.create)
        return create_fn(norm_profile, ep.address, ep.public_ip, "client", True)

    # -----------------------------------------------------------------------------------------------

    def connect_with_retry(self, ip: str, port: str, public_ip: str, profile: str) -> ManagedConnection:
        """
        Attempts to connect and returns a ManagedConnection.
        """
        mc = ManagedConnection(ip, port, public_ip, profile, self)

        last_err = None
        last_warn_mono = 0.0
        suppressed_warns = 0
        i = 0
        while self.max_retries == -1 or i < self.max_retries:
            attempt = i + 1
            ep = mc._current_endpoint()

            try:
                conn = self.establish_connection(ep.ip, ep.port, ep.public_ip, ep.profile)
                mc.current_conn = conn
                mc._emit_wiretap_lifecycle(1, "connect")
                self.logger.logon(f"{self.Name} : Connected to {ep.address}")
                return mc
            except Exception as e:
                last_err = e
                # Report failure to the optional on_error hook
                if self.on_error:
                    self.on_error(attempt, e, self.Name, f"Initial connection failure to {ep.address}")

                delay = self.get_next_delay(i)
                now = timeMonotonic()
                if attempt == 1 or last_warn_mono == 0.0 or (now - last_warn_mono) >= 30.0:
                    suffix = f" (suppressed {suppressed_warns} intermediate retries)" if suppressed_warns > 0 else ""
                    suppressed_warns = 0
                    last_warn_mono = now
                    self.logger.warning(
                        f"{self.Name} : Initial connection to {ep.address} failed: {e}. "
                        f"Retrying in {delay:.2f}s...{suffix}"
                    )
                else:
                    suppressed_warns += 1
                    self.logger.debug(
                        f"{self.Name} : Initial connection to {ep.address} failed: {e}. "
                        f"Retrying in {delay:.2f}s..."
                    )
                timeSleep(delay)
                i += 1

        ep = mc._current_endpoint()
        self.logger.error(
            f"{self.Name} : Failed to connect to {ep.address} after {self.max_retries} attempts: {last_err}"
        )
        raise MaxRetriesReachedError(f"{self.Name} : {ep.address} after {self.max_retries} attempts (last error: {last_err})")

    # -----------------------------------------------------------------------------------------------

    def connect_blocking(self, ip: str, port: str, public_ip: str, profile: str) -> ManagedConnection:
        """
        Indefinitely retries connection until successful and returns ManagedConnection.
        """
        mc = ManagedConnection(ip, port, public_ip, profile, self)

        try:
            mc.reconnect()
        except Exception as e:
            if self.on_error:
                self.on_error(1, e, self.Name, f"Failed to connect to {ip}:{port}")

        return mc

    # -----------------------------------------------------------------------------------------------

    def connect_non_blocking(self, ip: str, port: str, public_ip: str, profile: str) -> ManagedConnection:
        """
        Immediately returns a ManagedConnection and attempts to connect in the background.
        """
        mc = ManagedConnection(ip, port, public_ip, profile, self)

        def run_reconnect():
            try:
                mc.reconnect()
            except Exception as e:
                if self.on_error:
                    self.on_error(1, e, self.Name, f"Failed to connect to {ip}:{port} in background")

        thread = threadingThread(target=run_reconnect, daemon=True)
        thread.start()

        return mc

    # -----------------------------------------------------------------------------------------------

    def connect(self, ip: str, port: str, public_ip: str, profile: str, mode: ConnectionMode) -> ManagedConnection:
        """
        Establishes a connection using the specified mode.
        """
        if mode == ConnectionMode.BLOCKING:
            try:
                return self.connect_with_retry(ip, port, public_ip, profile)
            except Exception:
                # To match Go behavior, we return the mc even if it failed
                return ManagedConnection(ip, port, public_ip, profile, self)
        elif mode == ConnectionMode.NON_BLOCKING:
            return self.connect_non_blocking(ip, port, public_ip, profile)
        elif mode == ConnectionMode.INDEFINITE:
            mc = ManagedConnection(ip, port, public_ip, profile, self)
            try:
                mc._reconnect_with_limit(-1)
            except Exception as e:
                if self.on_error:
                    self.on_error(1, e, self.Name, f"Failed to connect to {ip}:{port}")
            return mc
        else:
            return self.connect_blocking(ip, port, public_ip, profile)

    # -----------------------------------------------------------------------------------------------

    def connect_capability(
        self, capability: str, mode: ConnectionMode = ConnectionMode.BLOCKING
    ) -> ManagedConnection:
        """
        Resolves the target capability from AppConfig, creates a ManagedConnection bound to AppConfig,
        and establishes a connection using the specified mode. On 3 failed attempts, it automatically syncs AppConfig.
        """
        if self.app_config is None:
            raise ValueError(f"{self.Name} : AppConfig is None, cannot resolve capability '{capability}'")

        addr = self.app_config.get_listen_addr(capability)
        if ":" not in addr:
            raise ValueError(f"{self.Name} : invalid address '{addr}' for capability '{capability}'")

        ip, port = addr.rsplit(":", 1)
        public_ip = ""
        profile = ""
        get_cap = getattr(self.app_config, "get_capability", None)
        if callable(get_cap):
            cap_dict = get_cap(capability)
            if isinstance(cap_dict, dict) and isinstance(cap_dict.get("profile"), str) and cap_dict["profile"].strip():
                profile = cap_dict["profile"].strip()
        if not profile:
            raw_prof = getattr(self.app_config, "profile", "") or ""
            if raw_prof in ("standalone", "test", "staging", "production", "default"):
                profile = "auto"
            else:
                profile = raw_prof
        cfg_obj = getattr(self.app_config, "config", None)
        common_obj = getattr(cfg_obj, "common", None) if cfg_obj is not None else None
        if common_obj is not None:
            public_ip = getattr(common_obj, "public_ip", "") or ""

        mc = ManagedConnection(
            ip=ip,
            port=port,
            public_ip=public_ip,
            profile=profile,
            nm=self,
            app_config=self.app_config,
            capability=capability,
        )

        if mode == ConnectionMode.NON_BLOCKING:
            def run_reconnect():
                try:
                    mc.reconnect()
                except Exception as e:
                    if self.on_error:
                        self.on_error(1, e, self.Name, f"Failed to connect to capability {capability} in background")

            thread = threadingThread(target=run_reconnect, daemon=True)
            thread.start()
            return mc
        else:
            try:
                mc.reconnect()
            except Exception as e:
                if self.on_error:
                    self.on_error(1, e, self.Name, f"Failed to connect to capability {capability}")
            return mc


# -----------------------------------------------------------------------------------------------


def new_network_manager(
    app_config: typeOptional[typeAny] = None,
    logger: typeOptional[Logger] = None,
    max_retries: int = -1,
    base_delay_ms: int = 200,
    max_delay_ms: int = 5000,
    connect_timeout_ms: int = 2000,
    backoff: float = 2.0,
    jitter: float = 0.2,
    on_error: typeOptional[OnErrorHandler] = None,
    reconnect_mode: typeOptional[ReconnectMode] = None,
) -> NetworkManager:
    """
    Creates a resilient NetworkManager combining AppConfig and Logger in one function with pointers.
    """
    actual_logger = logger
    if actual_logger is None and app_config is not None:
        actual_logger = app_config.logger

    return NetworkManager(
        max_retries=max_retries,
        base_delay_ms=base_delay_ms,
        max_delay_ms=max_delay_ms,
        connect_timeout_ms=connect_timeout_ms,
        backoff=backoff,
        jitter=jitter,
        on_error=on_error,
        logger=actual_logger,
        app_config=app_config,
        reconnect_mode=reconnect_mode,
    )


# -----------------------------------------------------------------------------------------------


def new_network_manager_with_config(
    app_config: typeAny,
    logger: typeOptional[Logger] = None,
) -> NetworkManager:
    """Semantic helper to match Go NewNetworkManagerWithConfig()."""
    return new_network_manager(app_config=app_config, logger=logger)


# -----------------------------------------------------------------------------------------------


def new_network_manager_with_logger(
    max_retries: int = -1,
    base_delay_ms: int = 200,
    max_delay_ms: int = 5000,
    connect_timeout_ms: int = 2000,
    backoff: float = 2.0,
    jitter: float = 0.2,
    on_error: typeOptional[OnErrorHandler] = None,
    logger: typeOptional[Logger] = None,
    app_config: typeOptional[typeAny] = None,
) -> NetworkManager:
    """Semantic helper to match Go NewNetworkManagerWithLogger()."""
    return new_network_manager(
        app_config=app_config,
        logger=logger,
        max_retries=max_retries,
        base_delay_ms=base_delay_ms,
        max_delay_ms=max_delay_ms,
        connect_timeout_ms=connect_timeout_ms,
        backoff=backoff,
        jitter=jitter,
        on_error=on_error,
    )


# -----------------------------------------------------------------------------------------------
# ### STRATEGIES ###
# -----------------------------------------------------------------------------------------------


def new_critical_strategy(logger: typeOptional[Logger] = None) -> NetworkManager:
    """
    Creates a manager configured for critical services with infinite retries.
    """
    return new_network_manager_with_logger(-1, 200, 10000, 5000, 2.0, 0.2, None, logger)


# -----------------------------------------------------------------------------------------------


def new_standard_strategy(logger: typeOptional[Logger] = None) -> NetworkManager:
    """
    Creates a manager for standard services with limited retries.
    """
    return new_network_manager_with_logger(10, 500, 30000, 5000, 1.5, 0.1, None, logger)


# -----------------------------------------------------------------------------------------------


def new_performance_strategy(logger: typeOptional[Logger] = None) -> NetworkManager:
    """
    Creates a manager for high-performance services with background reconnection.
    """
    return new_network_manager_with_logger(-1, 100, 2000, 1000, 1.2, 0.1, None, logger)
