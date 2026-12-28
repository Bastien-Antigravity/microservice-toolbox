#!/usr/bin/env python
# coding:utf-8

"""
ESSENTIAL PROCESS:
Provides a resilient, bi-directional gRPC Tele-Remote client matching the Go package design.
Maintains a resilient stream connection to the tele-remote service, manages action registration,
serializes menu configuration (including OpenMFE priority & ordering) to JSON, enforces TLS/mTLS
and x-tele-auth policies, and dispatches callbacks.

DATA FLOW:
1. User adds/updates actions and optional priority/TLS/auth policy (or configure_from_app_config).
2. Client registers actions to local cache and maps handlers.
3. Client automatically dials target gateway via create_aio_channel (TLS/mTLS or local plaintext).
4. Client opens Connect stream (with optional x-tele-auth metadata) and sends Registration.
5. Client receives stream BotCommand messages, queuing them for background dispatch.

KEY PARAMETERS:
- component_name: Identification string of the component.
- target_ip: IP address of the tele-remote gateway.
- target_port: Port of the tele-remote gateway.
- logger: Logging provider conforming to the project's Logger protocol.
"""

from asyncio import (
    CancelledError as asyncioCancelledError,
    Queue as asyncioQueue,
    QueueFull as asyncioQueueFull,
    Task as asyncioTask,
    get_event_loop as asyncioGetEventLoop,
    iscoroutinefunction as asyncioIscoroutinefunction,
    sleep as asyncioSleep,
)
from dataclasses import dataclass as dataclassesDataclass, field as dataclassesField
from json import dumps as jsonDumps
from time import monotonic as timeMonotonic
from typing import (
    Any as typeAny,
    Callable as typeCallable,
    Dict as typeDict,
    List as typeList,
    Optional as typeOptional,
)

from grpc import aio as grpcAio

from ..config.local_tls import LocalTLSConfig
from ..conn_manager.manager import new_critical_strategy
from ..logger import Logger, ensure_safe_logger
from ..network.tls import create_aio_channel, normalize_tls_mode
from ..utils.helpers import get_hostname
from ..wiretap import is_enabled, record_event
from .grpc_client import teleremote_pb2, teleremote_pb2_grpc

# -----------------------------------------------------------------------------------------------


@dataclassesDataclass
class Action:
    """Action defines a single interactive element in the Telegram UI."""

    label: str
    sub_menu: typeList["Action"] = dataclassesField(default_factory=list)
    input_prompt: str = ""  # If set, bot asks user for text input
    callback: typeOptional[typeCallable[[str], typeAny]] = None  # Handler receives optional user text
    order: int = 0


# -----------------------------------------------------------------------------------------------


def _parse_capability_bool(raw: typeAny) -> bool:
    if raw is None:
        return False
    if isinstance(raw, bool):
        return raw
    if isinstance(raw, str):
        trimmed = raw.strip().lower()
        if trimmed in ("", "false"):
            return False
        if trimmed == "true":
            return True
        raise ValueError(f"expected boolean or 'true'/'false', got {raw!r}")
    raise ValueError(f"expected boolean or string, got {type(raw).__name__}")


# -----------------------------------------------------------------------------------------------


class TeleClient:
    """TeleClient maintains a resilient gRPC connection to tele-remote."""

    def __init__(
        self,
        component_name: str,
        target_ip: str,
        target_port: int,
        logger: typeOptional[Logger] = None,
    ):
        self.component_name = component_name
        self.target_ip = target_ip
        self.target_port = target_port
        self.logger = ensure_safe_logger(logger)
        self._local_host: str = get_hostname()
        self._local_port: int = 0

        self._actions: typeList[Action] = []
        self._handlers: typeDict[str, typeCallable[[str], typeAny]] = {}
        self._on_power_off: typeOptional[typeCallable[[], typeAny]] = None

        self._conn: typeOptional[grpcAio.Channel] = None
        self._stream: typeOptional[grpcAio.StreamStreamCall] = None
        self._conn_task: typeOptional[asyncioTask] = None
        self._dispatcher_task: typeOptional[asyncioTask] = None

        self._cmd_chan = asyncioQueue(maxsize=100)
        self._closed = False

        # OpenMFE priority & optional Security / Transport Policy
        self._priority: int = 0
        self._auth_token: str = ""
        self._local_tls: LocalTLSConfig = LocalTLSConfig()
        self._tls_enabled: bool = False
        self._tls_mode: str = "auto"
        self._explicit_ssl_credentials = None

        # Rate-limited transient reconnect warning state (Invariant 11.5)
        self._suppressed_reconnect_warnings: int = 0
        self._last_reconnect_warn_mono: float = 0.0

    # -------------------------------------------------------------------------------------------

    def set_local_endpoint(self, host: str, port: int) -> "TeleClient":
        """Configures the local service host/port reported in Tele-Remote registration payloads."""
        clean_host = host.strip() if isinstance(host, str) else ""
        if clean_host:
            self._local_host = clean_host
        if port >= 0:
            self._local_port = int(port)
        return self

    # -------------------------------------------------------------------------------------------

    @classmethod
    def from_config(
        cls,
        app_config: typeAny,
        service_key: str,
        *,
        component_name: str = "",
        logger: typeOptional[Logger] = None,
    ) -> "TeleClient":
        """Creates a TeleClient bound to AppConfig's tele_remote gRPC endpoint, TLS/auth policy, and local identity."""
        if app_config is None:
            raise ValueError("TeleClient.from_config requires non-nil AppConfig")

        addr = app_config.get_grpc_listen_addr("tele_remote")
        if ":" not in addr:
            raise ValueError(f"invalid tele_remote gRPC address: {addr!r}")
        raw_host, raw_port = addr.rsplit(":", 1)
        clean_host = raw_host[1:-1] if raw_host.startswith("[") and raw_host.endswith("]") else raw_host
        target_port = int(raw_port)

        comp = component_name.strip() or service_key.strip() or app_config.get_service_name()
        resolved_logger = logger if logger is not None else getattr(app_config, "logger", None)
        client = cls(comp, clean_host, target_port, resolved_logger)
        client.configure_from_app_config(app_config, service_key)
        return client

    # -------------------------------------------------------------------------------------------

    def set_priority(self, priority: int) -> "TeleClient":
        """Configures the OpenMFE menu priority for this component."""
        self._priority = priority
        return self

    # -------------------------------------------------------------------------------------------

    def set_on_power_off(self, callback: typeCallable[[], typeAny]) -> "TeleClient":
        """Registers a callback invoked when tele-remote broadcasts an emergency POWER_OFF command."""
        self._on_power_off = callback
        return self

    # -------------------------------------------------------------------------------------------

    def set_auth_token(self, token: str) -> "TeleClient":
        """Configures the shared secret sent in outgoing x-tele-auth gRPC metadata."""
        self._auth_token = token.strip() if token else ""
        return self

    # -------------------------------------------------------------------------------------------

    def set_local_tls(self, cfg: LocalTLSConfig) -> "TeleClient":
        """Configures service-private X.509 TLS/mTLS file paths from the local: section."""
        self._local_tls = LocalTLSConfig(
            cert_file=cfg.cert_file.strip(),
            key_file=cfg.key_file.strip(),
            ca_file=cfg.ca_file.strip(),
            verify_client=cfg.verify_client,
        )
        return self

    # -------------------------------------------------------------------------------------------

    def set_tls_policy(self, enabled: bool, mode: str = "auto") -> "TeleClient":
        """Configures local/remote-aware TLS enforcement."""
        self._tls_enabled = bool(enabled)
        self._tls_mode = normalize_tls_mode(mode)
        return self

    # -------------------------------------------------------------------------------------------

    def set_ssl_credentials(self, credentials: typeAny) -> "TeleClient":
        """Configures explicit gRPC ChannelCredentials for the connection."""
        self._explicit_ssl_credentials = credentials
        return self

    # -------------------------------------------------------------------------------------------

    def configure_from_app_config(self, app_config: typeAny, service_key: str) -> "TeleClient":
        """
        Loads local X.509 credentials, fleet tele_remote TLS/auth policy,
        and registers a live-configuration callback to refresh them dynamically at runtime.
        """
        if app_config is None:
            raise ValueError("TeleClient.configure_from_app_config requires non-nil AppConfig")

        self._apply_app_config_policy(app_config, service_key)

        def _on_live_update(_data: typeDict[str, typeAny]) -> None:
            try:
                self._apply_app_config_policy(app_config, service_key)
            except Exception as exc:
                self.logger.warning(f"TeleClient live config refresh failed: {exc}")

        app_config.on_live_conf_update(_on_live_update)
        return self

    # -------------------------------------------------------------------------------------------

    def _apply_app_config_policy(self, app_config: typeAny, service_key: str) -> None:
        tr_cap = app_config.get_capability("tele_remote")
        if not isinstance(tr_cap, dict):
            tr_cap = {}

        try:
            tls_enabled = _parse_capability_bool(tr_cap.get("tls_enabled"))
        except ValueError as exc:
            raise ValueError(f"invalid tele_remote.tls_enabled: {exc}") from exc

        raw_mode = tr_cap.get("tls_mode", "")
        tls_mode = raw_mode if isinstance(raw_mode, str) else ""

        raw_token = tr_cap.get("auth_token", "")
        auth_token = raw_token.strip() if isinstance(raw_token, str) else ""
        if auth_token:
            try:
                auth_token = app_config.decrypt_secret(auth_token)
            except Exception as exc:
                raise ValueError(f"failed to decrypt tele_remote.auth_token: {exc}") from exc

        self.set_local_tls(app_config.get_local_tls_config(service_key))
        self.set_tls_policy(tls_enabled, tls_mode)
        self.set_auth_token(auth_token)
        self._hydrate_local_endpoint_from_config(app_config, service_key)

    # -------------------------------------------------------------------------------------------

    def _hydrate_local_endpoint_from_config(self, app_config: typeAny, service_key: str) -> None:
        key = service_key.strip() if isinstance(service_key, str) else ""
        if not key:
            return
        for resolver_name in ("get_listen_addr", "get_grpc_listen_addr", "get_rest_addr"):
            resolver = getattr(app_config, resolver_name, None)
            if not callable(resolver):
                continue
            try:
                addr = resolver(key)
            except Exception:
                continue
            if isinstance(addr, str) and ":" in addr:
                raw_host, raw_port = addr.rsplit(":", 1)
                clean_host = raw_host[1:-1] if raw_host.startswith("[") and raw_host.endswith("]") else raw_host
                if clean_host and clean_host not in ("0.0.0.0", "::"):
                    self._local_host = clean_host
                if raw_port.isdigit():
                    parsed_port = int(raw_port)
                    if 0 < parsed_port <= 65535:
                        self._local_port = parsed_port
                return

    # -------------------------------------------------------------------------------------------

    def add_action(self, action: Action) -> None:
        """Registers a new action or sub-menu tree."""
        self._actions.append(action)
        self._rebuild_handlers()

    # -------------------------------------------------------------------------------------------

    def update_actions(self, actions: typeList[Action]) -> None:
        """Replaces all current actions and handlers."""
        self._actions = list(actions)
        self._rebuild_handlers()

    # -------------------------------------------------------------------------------------------

    @staticmethod
    def _count_leaf_labels(actions: typeList[Action], counts: typeDict[str, int]) -> None:
        for action in actions:
            if not action.sub_menu and action.callback is not None:
                counts[action.label] = counts.get(action.label, 0) + 1
            if action.sub_menu:
                TeleClient._count_leaf_labels(action.sub_menu, counts)

    # -------------------------------------------------------------------------------------------

    @staticmethod
    def _join_action_path(prefix: str, label: str) -> str:
        return f"{prefix}/{label}" if prefix else label

    # -------------------------------------------------------------------------------------------

    def _rebuild_handlers(self) -> None:
        self._handlers.clear()
        counts: typeDict[str, int] = {}
        self._count_leaf_labels(self._actions, counts)
        for action in self._actions:
            self._register_handlers_recursive(action, "", counts)

    # -------------------------------------------------------------------------------------------

    def _register_handlers_recursive(
        self, action: Action, prefix: str, counts: typeDict[str, int]
    ) -> None:
        full_path = self._join_action_path(prefix, action.label)
        if not action.sub_menu and action.callback is not None:
            self._handlers[full_path] = action.callback
            if counts.get(action.label, 0) <= 1:
                self._handlers[action.label] = action.callback
        for sub in action.sub_menu:
            self._register_handlers_recursive(sub, full_path, counts)

    # -------------------------------------------------------------------------------------------

    async def start(self) -> None:
        """Initiates the connection and registration process."""
        loop = asyncioGetEventLoop()
        self._conn_task = loop.create_task(self._connection_manager())
        self._dispatcher_task = loop.create_task(self._command_dispatcher())

    # -------------------------------------------------------------------------------------------

    def generate_menu_json(self) -> str:
        """Returns the structured JSON representation of the action tree."""
        counts: typeDict[str, int] = {}
        self._count_leaf_labels(self._actions, counts)
        rows = []
        for action in self._actions:
            btn = self._convert_action_to_btn(action, "", counts)
            row: typeDict[str, typeAny] = {"buttons": [btn]}
            if action.order > 0:
                row["order"] = action.order
            rows.append(row)

        if self._priority > 0:
            return jsonDumps({"priority": self._priority, "rows": rows})

        return jsonDumps(rows)

    # -------------------------------------------------------------------------------------------

    def _convert_action_to_btn(
        self, action: Action, prefix: str = "", counts: typeOptional[typeDict[str, int]] = None
    ) -> typeDict[str, typeAny]:
        full_path = self._join_action_path(prefix, action.label)
        btn: typeDict[str, typeAny] = {
            "label": action.label,
        }
        if action.order > 0:
            btn["order"] = action.order
        if action.input_prompt:
            btn["input_prompt"] = action.input_prompt
        if action.sub_menu or action.callback is None:
            sub_rows = []
            for sub in action.sub_menu:
                sub_btn = self._convert_action_to_btn(sub, full_path, counts)
                sub_row: typeDict[str, typeAny] = {"buttons": [sub_btn]}
                if sub.order > 0:
                    sub_row["order"] = sub.order
                sub_rows.append(sub_row)
            btn["menu"] = sub_rows
        else:
            btn["cmd_type"] = 99
            if counts and counts.get(action.label, 0) > 1:
                btn["payload"] = full_path
            else:
                btn["payload"] = action.label
        return btn

    # -------------------------------------------------------------------------------------------

    async def push_menu_update(self) -> None:
        """Pushes the updated dynamic menu JSON over the active gRPC stream when connected."""
        stream = self._stream
        if stream is not None and not self._closed:
            await self._send_registration(stream)

    # -------------------------------------------------------------------------------------------

    async def send_telemetry(self, msg: str) -> None:
        """Streams an arbitrary text message to the Telegram admin chat."""
        if not self._stream:
            raise RuntimeError("not connected to tele-remote")
        payload = teleremote_pb2.ComponentMessage(
            component_name=self.component_name,
            telemetry=msg,
        )
        await self._stream.write(payload)
        if is_enabled():
            record_event(
                source=self.component_name,
                target="tele_remote",
                protocol="GRPC",
                framing="HTTP/2 Protobuf (Stream)",
                channel="teleremote:telemetry",
                category="telemetry",
                direction="outbound",
                payload_summary=msg,
                bytes_count=len(msg),
            )

    # -------------------------------------------------------------------------------------------

    def _log_transient_reconnect_warning(self, *, attempt: int, message: str) -> None:
        """Rate-limits repeated transient reconnect warnings (1st attempt, every 10th, or >=60s)."""
        now = timeMonotonic()
        should_warn = (
            attempt == 0
            or self._last_reconnect_warn_mono == 0.0
            or (attempt % 10 == 0)
            or (now - self._last_reconnect_warn_mono) >= 60.0
        )
        if should_warn:
            suppressed = self._suppressed_reconnect_warnings
            self._suppressed_reconnect_warnings = 0
            self._last_reconnect_warn_mono = now
            if suppressed > 0:
                self.logger.warning(f"{message} (suppressed {suppressed} intermediate retry warnings)")
            else:
                self.logger.warning(message)
        else:
            self._suppressed_reconnect_warnings += 1
            self.logger.debug(message)

    # -------------------------------------------------------------------------------------------

    async def _connection_manager(self) -> None:
        addr = f"{self.target_ip}:{self.target_port}"
        backoff = new_critical_strategy(self.logger)
        attempt = 0

        while not self._closed:
            if attempt == 0:
                self.logger.info(f"TeleClient connecting to {addr}...")
            else:
                self.logger.debug(f"TeleClient reconnecting to {addr} (attempt {attempt + 1})...")
            channel = None
            stream = None
            try:
                # 1. Create channel according to TLS/mTLS policy
                try:
                    channel = create_aio_channel(
                        addr=addr,
                        target_ip=self.target_ip,
                        local_tls=self._local_tls,
                        tls_enabled=self._tls_enabled,
                        tls_mode=self._tls_mode,
                        explicit_credentials=self._explicit_ssl_credentials,
                    )
                except Exception as tls_err:
                    if not self._closed:
                        delay = backoff.get_next_delay(attempt)
                        self._log_transient_reconnect_warning(
                            attempt=attempt,
                            message=(
                                f"TeleClient failed to resolve TLS credentials for {addr}: "
                                f"{tls_err} (retrying in {delay:.2f}s)"
                            ),
                        )
                        attempt += 1
                        await asyncioSleep(delay)
                        continue
                    break

                self._conn = channel
                client = teleremote_pb2_grpc.TeleRemoteServiceStub(channel)

                # 2. Establish bi-directional stream with optional x-tele-auth metadata
                if self._auth_token:
                    stream = client.Connect(metadata=[("x-tele-auth", self._auth_token)])
                else:
                    stream = client.Connect()
                self._stream = stream

                # 3. Handshake/Initial registration (propagate write failure before logging registered)
                await self._send_registration(stream, raise_on_error=True)
            except Exception as e:
                if not self._closed:
                    delay = backoff.get_next_delay(attempt)
                    self._log_transient_reconnect_warning(
                        attempt=attempt,
                        message=f"TeleClient stream handshake failed for {addr}: {e} (retrying in {delay:.2f}s)",
                    )
                    attempt += 1
                    if channel:
                        try:
                            await channel.close()
                        except Exception as close_err:
                            self.logger.debug(f"TeleClient channel close notice: {close_err}")
                    self._conn = None
                    self._stream = None
                    await asyncioSleep(delay)
                    continue
                break

            connected_at = timeMonotonic()
            if attempt == 0:
                self.logger.logon(
                    f"TeleClient session established with tele-remote at {addr} "
                    f"(identity={self.component_name}@{self._local_host}:{self._local_port})"
                )
            else:
                self.logger.debug(f"TeleClient registration sent on reconnect attempt {attempt + 1}")

            # 4. Receive loop
            try:
                async for cmd in stream:
                    if attempt > 0 or self._suppressed_reconnect_warnings > 0:
                        self.logger.logon(f"TeleClient session re-established with tele-remote at {addr}")
                        attempt = 0
                        self._suppressed_reconnect_warnings = 0
                        self._last_reconnect_warn_mono = 0.0
                    if is_enabled():
                        record_event(
                            source="tele_remote",
                            target=self.component_name,
                            protocol="GRPC",
                            framing="HTTP/2 Protobuf (Stream)",
                            channel="teleremote:command",
                            category="command",
                            direction="inbound",
                            payload_summary=getattr(cmd, "custom_payload", "command"),
                            bytes_count=len(getattr(cmd, "custom_payload", "")) + len(getattr(cmd, "input", "")),
                        )
                    if cmd.command_type == teleremote_pb2.BotCommand.REFRESH_MENU:
                        self.logger.info("TeleClient received REFRESH_MENU request")
                        try:
                            self._cmd_chan.put_nowait(cmd)
                        except asyncioQueueFull:
                            await self._send_registration(stream)
                        continue

                    if self._closed:
                        break

                    try:
                        self._cmd_chan.put_nowait(cmd)
                    except asyncioQueueFull:
                        self.logger.warning("TeleClient command channel full, dropping command")
            except Exception as e:
                if not self._closed:
                    if (timeMonotonic() - connected_at) >= 5.0:
                        self.logger.warning(f"TeleClient disconnected from tele-remote: {e}")
                    else:
                        self._log_transient_reconnect_warning(
                            attempt=attempt,
                            message=f"TeleClient disconnected from tele-remote: {e}",
                        )
            finally:
                await self._disconnect()

            if not self._closed:
                if (timeMonotonic() - connected_at) >= 5.0:
                    attempt = 0
                    self._suppressed_reconnect_warnings = 0
                    self._last_reconnect_warn_mono = 0.0
                delay = backoff.get_next_delay(attempt)
                attempt += 1
                await asyncioSleep(delay)

    # -------------------------------------------------------------------------------------------

    async def _send_registration(self, stream: typeAny, *, raise_on_error: bool = False) -> None:
        menu = self.generate_menu_json()
        reg_msg = teleremote_pb2.ComponentMessage(
            component_name=self.component_name,
            host=self._local_host,
            port=self._local_port,
            registration=teleremote_pb2.Registration(menu_json=menu),
        )
        try:
            await stream.write(reg_msg)
            if is_enabled():
                record_event(
                    source=self.component_name,
                    target="tele_remote",
                    protocol="GRPC",
                    framing="HTTP/2 Protobuf (Stream)",
                    channel="teleremote:registration",
                    category="registration",
                    direction="outbound",
                    payload_summary="menu_sync",
                    bytes_count=len(menu),
                    conn_delta=1,
                )
        except Exception as e:
            if raise_on_error:
                raise
            self.logger.warning(f"TeleClient failed to push menu registration: {e}")

    # -------------------------------------------------------------------------------------------

    async def _command_dispatcher(self) -> None:
        while not self._closed:
            try:
                cmd = await self._cmd_chan.get()
                if cmd.command_type == teleremote_pb2.BotCommand.REFRESH_MENU:
                    if self._stream is not None and not self._closed:
                        await self._send_registration(self._stream)
                    self._cmd_chan.task_done()
                    continue

                if cmd.command_type == teleremote_pb2.BotCommand.POWER_OFF:
                    self.logger.info("TeleClient received POWER_OFF emergency command")
                    if self._on_power_off is not None:
                        try:
                            if asyncioIscoroutinefunction(self._on_power_off):
                                await self._on_power_off()
                            else:
                                self._on_power_off()
                        except Exception as exc:
                            self.logger.error(f"Tele-Remote POWER_OFF handler failed: {exc}")
                    self._cmd_chan.task_done()
                    continue

                handler = self._handlers.get(cmd.custom_payload)
                if handler:
                    self.logger.info(
                        f"Executing automatic Tele-Remote command: {cmd.custom_payload} (Input: {cmd.input})"
                    )
                    await self._run_handler(handler, cmd)
                else:
                    self.logger.warning(f"No handler registered for command payload: {cmd.custom_payload}")
                self._cmd_chan.task_done()
            except asyncioCancelledError:
                break
            except Exception as e:
                self.logger.error(f"Error in command dispatcher: {e}")

    # -------------------------------------------------------------------------------------------

    async def _run_handler(self, handler: typeCallable[[str], typeAny], cmd: typeAny) -> None:
        try:
            if asyncioIscoroutinefunction(handler):
                await handler(cmd.input)
            else:
                handler(cmd.input)
        except Exception as e:
            self.logger.error(f"Tele-Remote command handler failed: {e}")
            if self._stream is not None and not self._closed:
                try:
                    await self.send_telemetry(f"❌ [{self.component_name}] Command '{cmd.custom_payload}' failed: {e}")
                except Exception as tel_err:
                    self.logger.debug(f"Tele-Remote telemetry error notification skipped: {tel_err}")

    # -------------------------------------------------------------------------------------------

    async def _disconnect(self) -> None:
        if self._stream:
            try:
                self._stream.cancel()
            except Exception as cancel_err:
                self.logger.debug(f"Tele-Remote stream cancel notice: {cancel_err}")
            self._stream = None

        if self._conn:
            try:
                await self._conn.close()
            except Exception as close_err:
                self.logger.debug(f"Tele-Remote channel close notice: {close_err}")
            self._conn = None

    # -------------------------------------------------------------------------------------------

    async def close(self) -> None:
        """Gracefully stops the client."""
        if self._closed:
            return
        self._closed = True
        self.logger.logout(f"TeleClient closing session with {self.target_ip}:{self.target_port}")

        await self._disconnect()

        if self._conn_task:
            self._conn_task.cancel()
            try:
                await self._conn_task
            except asyncioCancelledError:
                self.logger.debug("Tele-Remote connection task cancelled cleanly")
            self._conn_task = None

        if self._dispatcher_task:
            self._dispatcher_task.cancel()
            try:
                await self._dispatcher_task
            except asyncioCancelledError:
                self.logger.debug("Tele-Remote dispatcher task cancelled cleanly")
            self._dispatcher_task = None
