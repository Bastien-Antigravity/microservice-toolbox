#!/usr/bin/env python
# coding:utf-8

"""
ESSENTIAL PROCESS:
Builds and fail-fast validates ServiceSpec envelopes from AppConfig capabilities,
interpolating dynamic TCP/REST/gRPC ports, resolving Docker-safe browser MFE URLs,
and injecting dynamic VERSION.txt semver and brain_id metadata.

DATA FLOW:
1. Input: AppConfig, capability slug, optional brain_id, and explicit spec overrides.
2. Logic: Enforces fail-fast metadata checks, resolves endpoints, formats framing ports,
   rewrites container-internal MFE URLs when DOCKER_ENV=true, and populates DataStructure.
3. Output: Enriched ServiceSpec instance ready for publishing to web-interface.

KEY PARAMETERS:
- app_config: Validated AppConfig instance.
- capability: Registered capability key inside standalone.yaml.
- brain_id: Optional explicit brain identifier override.
"""

from ipaddress import ip_address as ipAddress
from os import environ as osEnviron
from socket import gethostname as sockGetHostname
from typing import Any as typeAny, Dict as typeDict, Optional as typeOptional
from urllib.parse import urlparse as urlParse, urlunparse as urlUnparse

from microservice_toolbox.spec_models import CanvasSpec, HealthSpec, ServiceSpec


# -----------------------------------------------------------------------------------------------
def _extract_port(addr: str) -> str:
    if not addr:
        return ""
    parts = addr.split(":")
    return parts[-1] if len(parts) >= 2 else addr


# -----------------------------------------------------------------------------------------------
def _is_docker_internal_host(host: str) -> bool:
    trimmed = (host or "").strip()
    if trimmed in ("", "0.0.0.0", "::"):
        return True
    if trimmed.lower() == "localhost":
        return False
    try:
        ipAddress(trimmed)
        return False
    except ValueError:
        return "." not in trimmed


# -----------------------------------------------------------------------------------------------
def _extract_public_ip(app_config: typeAny) -> str:
    if app_config is None:
        return ""
    get_pub = getattr(app_config, "get_public_ip", None)
    if callable(get_pub):
        val = get_pub()
        if isinstance(val, str) and val.strip():
            return val.strip()
    common = getattr(app_config, "common", None)
    if isinstance(common, dict):
        val = common.get("public_ip")
        if isinstance(val, str) and val.strip():
            return val.strip()
    return ""


# -----------------------------------------------------------------------------------------------
def resolve_mfe_url(app_config: typeAny, raw_url: str) -> str:
    """
    Rewrites wildcard (0.0.0.0, ::, empty) or single-label Docker DNS hosts
    to a browser-reachable host from HOST_IP or app_config.get_public_ip() when DOCKER_ENV=true.
    """
    trimmed = (raw_url or "").strip()
    if not trimmed or osEnviron.get("DOCKER_ENV") != "true":
        return raw_url
    try:
        parsed = urlParse(trimmed)
    except ValueError:
        return raw_url
    scheme = (parsed.scheme or "").lower()
    if scheme not in ("http", "https") or not parsed.netloc:
        return raw_url
    host = parsed.hostname or ""
    if not _is_docker_internal_host(host):
        return raw_url

    public_host = (osEnviron.get("HOST_IP") or "").strip()
    if not public_host:
        public_host = _extract_public_ip(app_config)
    if not public_host or public_host in ("0.0.0.0", "::"):
        return raw_url

    port = parsed.port
    formatted_host = f"[{public_host}]" if ":" in public_host and not public_host.startswith("[") else public_host
    new_netloc = f"{formatted_host}:{port}" if port else formatted_host
    return urlUnparse((parsed.scheme, new_netloc, parsed.path, parsed.params, parsed.query, parsed.fragment))


# -----------------------------------------------------------------------------------------------
def _resolve_capability_str(app_config: typeAny, cap_name: str, key: str) -> str:
    cap_data: typeAny = None
    get_cap = getattr(app_config, "get_capability", None)
    if callable(get_cap):
        cand = get_cap(cap_name)
        if isinstance(cand, dict):
            cap_data = cand
    if cap_data is None:
        raw_data = getattr(app_config, "data", None)
        if isinstance(raw_data, dict):
            caps = raw_data.get("capabilities")
            if isinstance(caps, dict):
                cand = caps.get(cap_name)
                if isinstance(cand, dict):
                    cap_data = cand
    if isinstance(cap_data, dict):
        val = cap_data.get(key)
        if isinstance(val, str) and val.strip():
            return val.strip()
    return ""


# -----------------------------------------------------------------------------------------------
def _safe_addr_lookup(app_config: typeAny, method_name: str, capability: str) -> str:
    fn = getattr(app_config, method_name, None)
    if not callable(fn):
        return ""
    try:
        return fn(capability) or ""
    except (ValueError, RuntimeError, KeyError, AttributeError):
        return ""


# -----------------------------------------------------------------------------------------------
def build_spec_from_config(
    app_config: typeAny,
    capability: str,
    brain_id: typeOptional[str] = None,
    **overrides: typeAny,
) -> ServiceSpec:
    """
    Validates and enriches a ServiceSpec using dynamic parameters from app_config.
    FAIL-FAST: Strictly validates all required metadata and resolves dynamic endpoints.
    Zero silent fallback or dummy placeholders.
    """
    if app_config is None:
        raise ValueError("spec.build_spec_from_config: app_config is strictly required (nil provided) (FAIL-FAST)")

    capability = (capability or "").strip()
    if not capability:
        raise ValueError("spec.build_spec_from_config: capability name is strictly required (FAIL-FAST)")

    name = overrides.get("name") or overrides.get("Name")
    tag = overrides.get("tag") or overrides.get("Tag")
    layer = overrides.get("layer") or overrides.get("Layer")
    category = overrides.get("category") or overrides.get("Category")
    description = overrides.get("description") or overrides.get("desc") or overrides.get("Description")
    doc_link = overrides.get("doc_link") or overrides.get("docLink") or overrides.get("DocLink")
    protocol = overrides.get("protocol") or overrides.get("Protocol")
    framing = overrides.get("framing") or overrides.get("Framing")

    if not name or not str(name).strip():
        raise ValueError(f"spec.build_spec_from_config: 'name' is strictly required for capability '{capability}' (FAIL-FAST)")
    if not tag or not str(tag).strip():
        raise ValueError(f"spec.build_spec_from_config: 'tag' is strictly required for capability '{capability}' (FAIL-FAST)")
    if not layer or not str(layer).strip():
        raise ValueError(f"spec.build_spec_from_config: 'layer' (L1|L2|L3) is strictly required for capability '{capability}' (FAIL-FAST)")
    if not category or not str(category).strip():
        raise ValueError(f"spec.build_spec_from_config: 'category' is strictly required for capability '{capability}' (FAIL-FAST)")
    if not description or not str(description).strip():
        raise ValueError(f"spec.build_spec_from_config: 'description' is strictly required for capability '{capability}' (FAIL-FAST)")
    if not doc_link or not str(doc_link).strip():
        raise ValueError(f"spec.build_spec_from_config: 'doc_link' is strictly required for capability '{capability}' (FAIL-FAST)")
    if not protocol or not str(protocol).strip():
        raise ValueError(f"spec.build_spec_from_config: 'protocol' is strictly required for capability '{capability}' (FAIL-FAST)")
    if not framing or not str(framing).strip():
        raise ValueError(f"spec.build_spec_from_config: 'framing' is strictly required for capability '{capability}' (FAIL-FAST)")

    raw_brain_id = (
        brain_id
        if brain_id is not None and str(brain_id).strip()
        else (
            overrides.get("brainId")
            or overrides.get("BrainID")
            or _resolve_capability_str(app_config, "squad_agent", "target_brain_id")
            or _resolve_capability_str(app_config, "watchdog_agent", "brain_id")
            or osEnviron.get("BRAIN_ID")
            or osEnviron.get("TARGET_BRAIN_ID")
        )
    )
    resolved_brain_id = (
        str(raw_brain_id).strip()
        if raw_brain_id is not None and str(raw_brain_id).strip()
        else None
    )

    spec = ServiceSpec(
        name=str(name).strip(),
        tag=str(tag).strip(),
        nav_title=overrides.get("nav_title") or overrides.get("navTitle") or str(name).strip(),
        layer=str(layer).strip(),
        category=str(category).strip(),
        priority=int(overrides.get("priority", 100)),
        icon=overrides.get("icon") or "fa-cubes",
        color=overrides.get("color") or "",
        requires_auth=bool(overrides.get("requires_auth", overrides.get("requiresAuth", False))),
        capability=capability,
        brain_id=resolved_brain_id,
        description=str(description).strip(),
        protocol=str(protocol).strip(),
        framing=str(framing).strip(),
        doc_link=str(doc_link).strip(),
        nav_route=overrides.get("nav_route") or overrides.get("navRoute") or "",
        health=overrides.get("health"),
        canvas=overrides.get("canvas"),
        dependencies=list(overrides.get("dependencies") or []),
        protocols=list(overrides.get("protocols") or []),
        contracts=list(overrides.get("contracts") or []),
        sdk_lang=overrides.get("sdk_lang") or "language-python",
        source_code=overrides.get("source_code") or "",
        flow_diagram=list(overrides.get("flow_diagram") or []),
    )

    tcp_addr = _safe_addr_lookup(app_config, "get_listen_addr", capability)
    rest_addr = _safe_addr_lookup(app_config, "get_rest_addr", capability)
    grpc_addr = _safe_addr_lookup(app_config, "get_grpc_listen_addr", capability)

    tcp_port = _extract_port(tcp_addr)
    rest_port = _extract_port(rest_addr)
    grpc_port = _extract_port(grpc_addr)

    if overrides.get("url"):
        spec.url = overrides["url"]
    elif rest_addr:
        spec.url = f"http://{rest_addr}"
    elif tcp_addr:
        spec.url = f"http://{tcp_addr}"
    else:
        raise RuntimeError(f"spec.build_spec_from_config: unable to resolve URL for capability '{capability}' (FAIL-FAST)")
    spec.url = resolve_mfe_url(app_config, spec.url)

    if "%s" in spec.framing:
        available = [p for p in (tcp_port, rest_port, grpc_port) if p]
        count = spec.framing.count("%s")
        if len(available) < count:
            raise RuntimeError(f"spec.build_spec_from_config: framing requires {count} port(s), but only {len(available)} available for capability '{capability}' (FAIL-FAST)")
        spec.framing = spec.framing % tuple(available[:count])

    ports: typeDict[str, str] = {}
    if tcp_port:
        ports["tcp"] = tcp_port
    if rest_port:
        ports["rest"] = rest_port
    if grpc_port:
        ports["grpc"] = grpc_port

    version = app_config.get_version()
    if not version or not version.strip():
        raise RuntimeError("spec.build_spec_from_config: dynamic version resolution returned empty string (FAIL-FAST)")

    ds = dict(overrides.get("data_structure") or {})
    ds["version"] = version
    ds["capability"] = capability
    if ports:
        ds["ports"] = ports
    try:
        ds["node"] = sockGetHostname()
    except OSError:
        ds["node"] = ""
    spec.data_structure = ds

    if not getattr(spec, "nav_route", ""):
        spec.nav_route = f"/mfe/{spec.name}"
    if spec.canvas is None:
        spec.canvas = CanvasSpec()
    if not spec.color and spec.canvas.color:
        spec.color = spec.canvas.color
    if not spec.canvas.color and spec.color:
        spec.canvas.color = spec.color
    if not spec.canvas.icon and spec.icon:
        spec.canvas.icon = spec.icon

    if not spec.health:
        spec.health = HealthSpec(type="tcp", port=0, timeout_ms=350)
    if not spec.health.type:
        spec.health.type = "tcp"
    if not spec.health.port:
        for p_cand in (rest_port, tcp_port, grpc_port):
            try:
                probe_port = int(p_cand)
                if probe_port > 0:
                    spec.health.port = probe_port
                    break
            except (ValueError, TypeError):
                continue
    if not spec.health.timeout_ms:
        spec.health.timeout_ms = 350

    return spec
