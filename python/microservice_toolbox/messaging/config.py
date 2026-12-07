#!/usr/bin/env python
# coding:utf-8

"""
ESSENTIAL PROCESS:
Configuration data structures for NATS Core and JetStream messaging connections.

DATA FLOW:
1. Input: Capability configuration dictionary or application options.
2. Logic: Typed mapping to connection parameters, retention policies, and timeout constraints.
3. Output: Validated NatsConfig and JetStreamConfig instances used by connector.

KEY PARAMETERS:
- servers: List of NATS broker endpoints.
- client_id: Unique client identifier for telemetry and connection tracking.
- jetstream: Optional JetStream stream and consumer configuration.
"""

from dataclasses import dataclass as dcDataclass, field as dcField
from os.path import isfile as osPathIsfile
from typing import Any as typeAny, List as typeList, Optional as typeOptional
from urllib.parse import urlparse as urlParse

from ..config.local_tls import extract_local_tls_config

# -----------------------------------------------------------------------------------------------
# ### JETSTREAM CONFIGURATION ###
# -----------------------------------------------------------------------------------------------

@dcDataclass
class JetStreamConfig:
    """
    Configuration parameters for NATS JetStream persistence and consumer policies.
    """
    enabled: bool = False
    stream_name: str = ""
    subjects: typeList[str] = dcField(default_factory=list)
    retention: str = "limits"
    storage: str = "file"
    replicas: int = 1
    max_age: float = 259200.0  # 72 hours in seconds
    max_msgs: int = -1
    max_bytes: int = -1
    max_msg_size: int = -1
    durable_consumer: str = ""
    ack_wait: float = 30.0  # seconds

# -----------------------------------------------------------------------------------------------
# ### NATS CONFIGURATION ###
# -----------------------------------------------------------------------------------------------

@dcDataclass
class NatsConfig:
    """
    Configuration parameters for core NATS client connections and reconnect policies.
    """
    servers: typeList[str] = dcField(default_factory=list)
    subject: str = ""
    cluster_id: str = ""
    client_id: str = ""
    token: str = ""
    user: str = ""
    password: str = ""
    connect_timeout: float = 5.0  # seconds
    reconnect_wait: float = 1.0  # seconds
    max_reconnects: int = -1  # infinite reconnects unless disable_reconnect is True
    disable_reconnect: bool = False
    flush_timeout: float = 5.0  # seconds
    ping_interval: float = 30.0  # seconds
    ping_max: int = 3
    subject_prefix: str = ""
    jetstream: typeOptional[JetStreamConfig] = None
    tls: typeOptional["TLSConfig"] = None

# -----------------------------------------------------------------------------------------------
# ### TLS CONFIGURATION ###
# -----------------------------------------------------------------------------------------------

@dcDataclass
class TLSConfig:
    """
    Configuration parameters for NATS TLS wire encryption and mutual authentication.
    """
    enabled: bool = False
    cert_file: str = ""
    key_file: str = ""
    ca_file: str = ""
    verify_client: bool = False
    insecure_skip_verify: bool = False


# -----------------------------------------------------------------------------------------------
# ### APPCONFIG NATS RESOLVER ###
# -----------------------------------------------------------------------------------------------


def _parse_bool_flag(raw: typeAny) -> bool:
    if isinstance(raw, bool):
        return raw
    if isinstance(raw, (int, float)):
        return raw != 0
    if isinstance(raw, str):
        return raw.strip().lower() in ("true", "1", "yes", "on")
    return False


def _extract_server_host(raw_server: str) -> str:
    cleaned = raw_server.strip()
    if not cleaned:
        return ""
    if "://" in cleaned:
        parsed = urlParse(cleaned)
        return (parsed.hostname or "").strip().lower()
    if ":" in cleaned:
        return cleaned.rsplit(":", 1)[0].strip("[]").strip().lower()
    return cleaned.lower()


def _resolve_local_tls_for_service(app_config: typeAny, service_key: str) -> typeAny:
    getter = getattr(app_config, "get_local_tls_config", None)
    if callable(getter):
        return getter(service_key)
    raw_data = getattr(app_config, "data", None)
    if not isinstance(raw_data, dict):
        raw_data = app_config if isinstance(app_config, dict) else {}
    local_block = raw_data.get("local", {})
    if not isinstance(local_block, dict):
        return extract_local_tls_config(None)
    for key in (service_key, service_key.replace("-", "_"), service_key.replace("_", "-")):
        svc_block = local_block.get(key)
        if isinstance(svc_block, dict) and isinstance(svc_block.get("tls"), dict):
            return extract_local_tls_config(svc_block["tls"])
    return extract_local_tls_config(local_block.get("tls"))


def build_nats_config_from_app_config(
    app_config: typeAny,
    *,
    default_client_id: str = "generic_client",
    connect_timeout: float = 5.0,
    reconnect_wait: float = 1.0,
    max_reconnects: int = -1,
) -> typeOptional[NatsConfig]:
    """
    Resolves NatsConfig from AppConfig capabilities.nats and merges service-private
    local.<service>.tls / local.tls certificates with non-127.0.0.1 auto-mTLS activation.
    """
    raw_data = getattr(app_config, "data", None)
    if not isinstance(raw_data, dict):
        raw_data = app_config if isinstance(app_config, dict) else None
    if not isinstance(raw_data, dict):
        return None

    caps = raw_data.get("capabilities", {})
    if not isinstance(caps, dict):
        return None
    nats_cap = caps.get("nats") or caps.get("nats_server")
    if not isinstance(nats_cap, dict):
        return None

    servers = nats_cap.get("servers")
    if isinstance(servers, str):
        server_list = [s.strip() for s in servers.split(",") if s.strip()]
    elif isinstance(servers, list):
        server_list = [str(s).strip() for s in servers if str(s).strip()]
    else:
        ip = nats_cap.get("ip") or nats_cap.get("host")
        port = nats_cap.get("port")
        if ip and port:
            server_list = [f"nats://{ip}:{port}"]
        else:
            addr_fn = getattr(app_config, "get_listen_addr", None)
            addr = addr_fn("nats") if callable(addr_fn) else ""
            server_list = [f"nats://{addr}"] if addr else []

    if not server_list:
        return None

    decrypt_fn = getattr(app_config, "decrypt_secret", None)
    raw_token = nats_cap.get("token")
    token = ""
    if isinstance(raw_token, str) and raw_token:
        token = decrypt_fn(raw_token) if callable(decrypt_fn) else raw_token

    raw_user = str(nats_cap.get("user", "") or "")
    raw_password = nats_cap.get("password")
    password = ""
    if isinstance(raw_password, str) and raw_password:
        password = decrypt_fn(raw_password) if callable(decrypt_fn) else raw_password

    common_block = raw_data.get("common", {})
    service_name = ""
    if isinstance(common_block, dict):
        service_name = str(common_block.get("name", "") or "").strip()
    if not service_name:
        service_name = default_client_id

    local_tls = _resolve_local_tls_for_service(app_config, service_name)
    raw_tls = nats_cap.get("tls") if isinstance(nats_cap.get("tls"), dict) else {}

    ca_file = str(raw_tls.get("ca_file") or local_tls.ca_file or "").strip()
    cert_file = str(raw_tls.get("cert_file") or local_tls.cert_file or "").strip()
    key_file = str(raw_tls.get("key_file") or local_tls.key_file or "").strip()
    tls_enabled = _parse_bool_flag(raw_tls.get("enabled", False))
    verify_client = _parse_bool_flag(raw_tls.get("verify_client", raw_tls.get("verify", False)))
    insecure_skip = _parse_bool_flag(raw_tls.get("insecure_skip_verify", False))

    has_tls_scheme = any(s.lower().startswith("tls://") for s in server_list)
    has_non_localhost = any(
        _extract_server_host(s) not in ("", "127.0.0.1", "localhost", "::1")
        for s in server_list
    )

    if has_tls_scheme:
        tls_enabled = True
    elif has_non_localhost and not tls_enabled:
        if ca_file and cert_file and key_file and osPathIsfile(ca_file) and osPathIsfile(cert_file) and osPathIsfile(key_file):
            tls_enabled = True
            verify_client = True

    tls_cfg: typeOptional[TLSConfig] = None
    if tls_enabled or ca_file or cert_file or key_file or insecure_skip:
        tls_cfg = TLSConfig(
            enabled=tls_enabled,
            cert_file=cert_file,
            key_file=key_file,
            ca_file=ca_file,
            verify_client=verify_client,
            insecure_skip_verify=insecure_skip,
        )

    client_id = str(nats_cap.get("client_id") or default_client_id)
    subject_prefix = str(nats_cap.get("subject_prefix") or "bastien-antigravity")

    return NatsConfig(
        servers=server_list,
        client_id=client_id,
        token=token,
        user=raw_user,
        password=password,
        connect_timeout=connect_timeout,
        reconnect_wait=reconnect_wait,
        max_reconnects=max_reconnects,
        subject_prefix=subject_prefix,
        tls=tls_cfg,
    )
