#!/usr/bin/env python
# coding:utf-8

"""
ESSENTIAL PROCESS:
Provides pure YAML environment-variable expansion and unique capability port
collision validation helpers extracted from AppConfig in config/loader.py.

DATA FLOW:
1. Input: YAML file path or AppConfig instance carrying capability definitions.
2. Logic: Reads and expands ${VAR[:default]} placeholders without TOCTOU checks,
   and validates that no two capabilities collide on the same IP:Port.
3. Output: Expanded YAML dictionary or ValueError on port collision.

KEY PARAMETERS:
- filename: Path to YAML override file.
- app_config: AppConfig instance queried for TCP/gRPC/REST endpoints.
"""

from os import getenv as osGetenv
from re import sub as reSub
from typing import Any as typeAny, Dict as typeDict, Optional as typeOptional
from yaml import safe_load as yamlSafeLoad


# -----------------------------------------------------------------------------------------------
def read_and_expand_yaml_file(
    filename: str,
    logger: typeOptional[typeAny] = None,
    owner_name: str = "AppConfig",
) -> typeDict[str, typeAny]:
    """Reads a YAML file and expands ${VAR}, ${VAR:default}, and ${VAR:-default} placeholders."""
    try:
        with open(filename, "r", encoding="utf-8") as f:
            raw_content = f.read()
    except FileNotFoundError:
        return {}
    except OSError as e:
        if logger is not None:
            logger.warning(f"{owner_name} : Failed to load {filename}: {e}")
        return {}

    def _env_expander(match: typeAny) -> str:
        token = match.group(1)
        parts = token.split(":", 1)
        var_name = parts[0]
        default_val = ""
        if len(parts) > 1:
            default_val = parts[1][1:] if parts[1].startswith("-") else parts[1]
        return osGetenv(var_name, default_val)

    try:
        expanded_content = reSub(r"\${([^}]+)}", _env_expander, raw_content)
        return yamlSafeLoad(expanded_content) or {}
    except Exception as e:
        if logger is not None:
            logger.warning(f"{owner_name} : Failed to parse {filename}: {e}")
        return {}


# -----------------------------------------------------------------------------------------------
def _normalize_ip(ip_val: str) -> str:
    val = str(ip_val).strip().strip("[]").lower()
    if val == "localhost":
        return "127.0.0.1"
    return val


# -----------------------------------------------------------------------------------------------
def _is_wildcard(ip_val: str) -> bool:
    return ip_val in ("0.0.0.0", "::")


# -----------------------------------------------------------------------------------------------
def validate_unique_ports_for_config(app_config: typeAny) -> None:
    """Validates that no two configured capabilities collide on the same IP:Port endpoint."""
    caps = app_config.data.get("capabilities", {})
    if not caps:
        return

    seen_endpoints: typeDict[typeAny, str] = {}

    def _check_and_add(ip_val: str, port_val: typeAny, desc: str) -> None:
        if not ip_val or port_val is None:
            return
        try:
            port = int(port_val)
        except (ValueError, TypeError):
            return

        nip = _normalize_ip(ip_val)
        for (seen_ip, seen_port), seen_desc in seen_endpoints.items():
            if seen_port == port:
                if nip == seen_ip or _is_wildcard(nip) or _is_wildcard(seen_ip):
                    raise ValueError(
                        f"Duplicate endpoint detected: {ip_val}:{port} for {desc} "
                        f"conflicts with {seen_ip}:{seen_port} for {seen_desc}"
                    )
        seen_endpoints[(nip, port)] = desc

    for cap_name in caps.keys():
        for getter, label in (
            (app_config.get_listen_addr, "TCP"),
            (app_config.get_grpc_listen_addr, "gRPC"),
            (app_config.get_rest_addr, "REST"),
        ):
            try:
                addr = getter(cap_name)
                ip_val, port_val = addr.rsplit(":", 1)
            except (ValueError, KeyError, RuntimeError):
                continue
            _check_and_add(ip_val, port_val, f"{cap_name} ({label})")
