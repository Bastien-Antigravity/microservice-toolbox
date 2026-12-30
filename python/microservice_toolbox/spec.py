#!/usr/bin/env python
# coding:utf-8

"""
ESSENTIAL PROCESS:
Standardizes self-describing service specifications and dynamic registration
with web-interface for Python microservices (rag-engine, squad-agent).
Auto-resolves runtime listen/REST addresses, dynamic semver, active profile,
and documentation links from AppConfig.

FAIL-FAST PRINCIPLE:
Zero silent fallbacks, zero default values, and zero dummy placeholders.
Microservices must explicitly declare their own specification metadata
(name, tag, layer, category, description, doc_link, protocol, framing).
Configuration addresses (including web_interface) must resolve strictly;
missing capabilities, missing ports, or missing metadata FAIL FAST immediately.

DATA FLOW:
1. Microservice ServiceSpec + Capability Name -> Dynamic AppConfig Lookups
2. Strict Fail-Fast Validation of all required fields & dynamic endpoints
3. POST to /api/v1/register with exponential backoff and randomized jitter

KEY PARAMETERS:
- app_config: Active AppConfig for capability host/port/version resolution.
- logger: Logger instance for status and diagnostic logging.
- spec_or_capability: Service capability name or custom ServiceSpec instance.
- overrides: Microservice-provided specification attributes.
"""

from dataclasses import asdict as dcAsdict, is_dataclass as dcIsDataclass
from json import dumps as jsonDumps
from os import environ as osEnviron
from random import uniform as rndUniform
from threading import Event as thEvent, Thread as thThread
from time import sleep as timeSleep
from typing import Any as typeAny, Dict as typeDict, Optional as typeOptional, Union as typeUnion
from urllib.request import Request as urlRequest, urlopen as urlOpen

from microservice_toolbox.spec_builder import (
    build_spec_from_config as microserviceToolboxSpecBuilderBuildSpecFromConfig,
    resolve_mfe_url as microserviceToolboxSpecBuilderResolveMfeUrl,
)
from microservice_toolbox.spec_models import (
    CanvasSpec as microserviceToolboxSpecModelsCanvasSpec,
    DependencySpec as microserviceToolboxSpecModelsDependencySpec,
    HealthSpec as microserviceToolboxSpecModelsHealthSpec,
    ProtocolSpec as microserviceToolboxSpecModelsProtocolSpec,
    ServiceSpec as microserviceToolboxSpecModelsServiceSpec,
)

build_spec_from_config = microserviceToolboxSpecBuilderBuildSpecFromConfig
resolve_mfe_url = microserviceToolboxSpecBuilderResolveMfeUrl
CanvasSpec = microserviceToolboxSpecModelsCanvasSpec
DependencySpec = microserviceToolboxSpecModelsDependencySpec
HealthSpec = microserviceToolboxSpecModelsHealthSpec
ProtocolSpec = microserviceToolboxSpecModelsProtocolSpec
ServiceSpec = microserviceToolboxSpecModelsServiceSpec


# -----------------------------------------------------------------------------------------------
def _resolve_spec_m2m_token(app_config: typeAny, capability: str) -> str:
    """Resolves optional fleet M2M bearer token from AppConfig local section or BASTIEN_M2M_TOKEN."""
    raw_token = ""
    if app_config is not None and hasattr(app_config, "get_local"):
        if capability:
            val = app_config.get_local(f"{capability}.m2m_token")
            if isinstance(val, str):
                raw_token = val.strip()
        if not raw_token:
            val = app_config.get_local("m2m_token")
            if isinstance(val, str):
                raw_token = val.strip()
    if not raw_token:
        raw_token = osEnviron.get("BASTIEN_M2M_TOKEN", "").strip()
    if not raw_token or raw_token.startswith("${"):
        return ""
    if raw_token.startswith("ENC(") and raw_token.endswith(")") and app_config is not None and hasattr(app_config, "decrypt_secret"):
        return str(app_config.decrypt_secret(raw_token)).strip()
    return raw_token


# -----------------------------------------------------------------------------------------------
def publish_sync(
    app_config: typeAny,
    logger: typeOptional[typeAny],
    capability: str,
    spec: typeOptional[typeUnion[ServiceSpec, typeDict[str, typeAny]]] = None,
    **overrides: typeAny
) -> None:
    """
    Synchronously publishes a service specification to web-interface via POST /api/v1/register
    with exponential backoff and retries until success or fatal error.
    """
    # 1. Validate app_config (FAIL-FAST)
    if app_config is None:
        if logger and hasattr(logger, "critical"):
            logger.critical("spec.publish_sync: app_config is strictly required (nil provided) (FAIL-FAST)")
        raise ValueError("spec.publish_sync: app_config is strictly required (FAIL-FAST)")

    # 2. Resolve web_interface address (FAIL-FAST, ZERO SILENT FALLBACK)
    web_addr = None
    try:
        web_addr = app_config.get_listen_addr("web_interface")
    except Exception as e:
        if logger and hasattr(logger, "critical"):
            logger.critical(f"spec.publish_sync: Failed to resolve capability 'web_interface': {e} (FAIL-FAST)")
        raise RuntimeError(f"spec.publish_sync: capability 'web_interface' is unresolvable: {e} (FAIL-FAST)")

    if not web_addr or not str(web_addr).strip():
        if logger and hasattr(logger, "critical"):
            logger.critical("spec.publish_sync: Capability 'web_interface' resolved to empty address (FAIL-FAST)")
        raise RuntimeError("spec.publish_sync: capability 'web_interface' is unresolvable from configuration (FAIL-FAST)")

    reg_url = f"http://{web_addr}/api/v1/register"

    # 3. Synchronous Spec Validation and Enrichment (FAIL-FAST)
    if spec is None:
        spec_obj = build_spec_from_config(app_config, capability, **overrides)
    elif isinstance(spec, ServiceSpec):
        merged = dcAsdict(spec)
        merged.update(overrides)
        spec_obj = build_spec_from_config(app_config, capability or spec.capability, **merged)
    elif dcIsDataclass(spec):
        merged = dcAsdict(spec)
        merged.update(overrides)
        spec_obj = build_spec_from_config(app_config, capability or merged.get("capability", ""), **merged)
    else:
        merged = dict(spec)
        merged.update(overrides)
        spec_obj = build_spec_from_config(app_config, capability or merged.get("capability", ""), **merged)

    spec_dict = spec_obj.to_dict()
    payload_bytes = jsonDumps(spec_dict).encode("utf-8")
    delay = 1.0
    max_delay = 30.0

    while True:
        try:
            headers = {"Content-Type": "application/json"}
            m2m_token = _resolve_spec_m2m_token(app_config, capability)
            if m2m_token:
                headers["Authorization"] = f"Bearer {m2m_token}"
            req = urlRequest(
                reg_url,
                data=payload_bytes,
                headers=headers
            )
            with urlOpen(req, timeout=3.0) as resp:
                if resp.status in (200, 201):
                    if logger and hasattr(logger, "info"):
                        logger.info(f"spec.publish_sync: Service '{spec_dict.get('name')}' successfully published spec to {reg_url}")
                    return
                if logger and hasattr(logger, "warning"):
                    logger.warning(f"spec.publish_sync: Registration for '{spec_dict.get('name')}' returned status {resp.status}. Retrying...")
        except Exception as e:
            if logger and hasattr(logger, "debug"):
                logger.debug(f"spec.publish_sync: Waiting for web-interface at {reg_url} ({e}). Retrying in {delay:.1f}s...")

        jitter = rndUniform(0, delay * 0.5)
        timeSleep(min(delay + jitter, max_delay))
        delay = min(delay * 2, max_delay)


# -----------------------------------------------------------------------------------------------
def _background_publisher(
    app_config: typeAny,
    logger: typeOptional[typeAny],
    capability: str,
    spec: typeOptional[typeUnion[ServiceSpec, typeDict[str, typeAny]]] = None,
    stop_event: typeOptional[thEvent] = None,
    **overrides: typeAny
) -> None:
    """
    Background worker maintaining spec registration and periodic 30s heartbeats with web-interface.
    """
    try:
        web_addr = app_config.get_listen_addr("web_interface")
    except Exception as e:
        if logger and hasattr(logger, "critical"):
            logger.critical(f"spec._background_publisher: web_interface unresolvable: {e}")
        return

    reg_url = f"http://{web_addr}/api/v1/register"

    try:
        if spec is None:
            spec_obj = build_spec_from_config(app_config, capability, **overrides)
        elif isinstance(spec, ServiceSpec):
            merged = dcAsdict(spec)
            merged.update(overrides)
            spec_obj = build_spec_from_config(app_config, capability or spec.capability, **merged)
        elif dcIsDataclass(spec):
            merged = dcAsdict(spec)
            merged.update(overrides)
            spec_obj = build_spec_from_config(app_config, capability or merged.get("capability", ""), **merged)
        else:
            merged = dict(spec)
            merged.update(overrides)
            spec_obj = build_spec_from_config(app_config, capability or merged.get("capability", ""), **merged)

        payload_bytes = jsonDumps(spec_obj.to_dict()).encode("utf-8")
        svc_name = spec_obj.name
    except Exception as e:
        if logger and hasattr(logger, "error"):
            logger.error(f"spec._background_publisher: Spec serialization failed: {e}")
        return

    delay = 1.0
    max_delay = 30.0
    is_first_success = True

    while stop_event is None or not stop_event.is_set():
        try:
            active_web_addr = app_config.get_listen_addr("web_interface")
            if active_web_addr:
                reg_url = f"http://{active_web_addr}/api/v1/register"
        except Exception as exc:
            if logger and hasattr(logger, "debug"):
                logger.debug(f"spec._background_publisher: Keeping previous web_interface URL ({exc})")

        registered = False
        try:
            headers = {"Content-Type": "application/json"}
            m2m_token = _resolve_spec_m2m_token(app_config, capability)
            if m2m_token:
                headers["Authorization"] = f"Bearer {m2m_token}"
            req = urlRequest(reg_url, data=payload_bytes, headers=headers)
            with urlOpen(req, timeout=3.0) as resp:
                if resp.status in (200, 201):
                    registered = True
                    if is_first_success:
                        if logger and hasattr(logger, "info"):
                            logger.info(f"spec: Service '{svc_name}' registered with web-interface at {reg_url}")
                        is_first_success = False
                    elif logger and hasattr(logger, "debug"):
                        logger.debug(f"spec: Heartbeat for '{svc_name}' accepted by web-interface at {reg_url}")
                    delay = 1.0
                elif logger and hasattr(logger, "warning"):
                    logger.warning(f"spec: Registration for '{svc_name}' returned status {resp.status}. Retrying...")
        except Exception as e:
            if logger and hasattr(logger, "debug"):
                logger.debug(f"spec: Waiting for web-interface at {reg_url} ({e}). Retrying in {delay:.1f}s...")

        if registered:
            interval = 30.0 + rndUniform(0, 3.0)
        else:
            jitter = rndUniform(0, delay * 0.5)
            interval = min(delay + jitter, max_delay)
            delay = min(delay * 2, max_delay)

        if stop_event is not None:
            stop_event.wait(timeout=interval)
        else:
            timeSleep(interval)


# -----------------------------------------------------------------------------------------------
def publish(
    app_config: typeAny,
    logger: typeOptional[typeAny],
    capability: str,
    spec: typeOptional[typeUnion[ServiceSpec, typeDict[str, typeAny]]] = None,
    **overrides: typeAny
) -> None:
    """
    Validates spec synchronously (FAIL-FAST) and publishes to web-interface
    in a non-blocking background thread with exponential backoff and 30s heartbeats.
    """
    # Fail-fast synchronous validation of config, web_interface, and spec before spawning thread
    if app_config is None:
        if logger and hasattr(logger, "critical"):
            logger.critical("spec.publish: app_config is strictly required (nil provided) (FAIL-FAST)")
        raise ValueError("spec.publish: app_config is strictly required (FAIL-FAST)")

    # Validate web_interface capability
    try:
        web_addr = app_config.get_listen_addr("web_interface")
        if not web_addr or not str(web_addr).strip():
            raise ValueError("empty web_interface address")
    except Exception as e:
        if logger and hasattr(logger, "critical"):
            logger.critical(f"spec.publish: capability 'web_interface' is unresolvable: {e} (FAIL-FAST)")
        raise RuntimeError(f"spec.publish: capability 'web_interface' is unresolvable: {e} (FAIL-FAST)")

    # Validate spec
    if spec is None:
        _ = build_spec_from_config(app_config, capability, **overrides)
    elif isinstance(spec, ServiceSpec):
        merged = dcAsdict(spec)
        merged.update(overrides)
        _ = build_spec_from_config(app_config, capability or spec.capability, **merged)
    elif dcIsDataclass(spec):
        merged = dcAsdict(spec)
        merged.update(overrides)
        _ = build_spec_from_config(app_config, capability or merged.get("capability", ""), **merged)
    else:
        merged = dict(spec)
        merged.update(overrides)
        _ = build_spec_from_config(app_config, capability or merged.get("capability", ""), **merged)

    t = thThread(
        target=_background_publisher,
        args=(app_config, logger, capability, spec),
        kwargs=overrides,
        daemon=True
    )
    t.start()


# -----------------------------------------------------------------------------------------------
def publish_with_lifecycle(
    app_config: typeAny,
    logger: typeOptional[typeAny],
    lm: typeAny,
    capability: str,
    spec: typeOptional[typeUnion[ServiceSpec, typeDict[str, typeAny]]] = None,
    **overrides: typeAny
) -> None:
    """
    Validates spec synchronously (FAIL-FAST), binds background cancellation to the lifecycle manager,
    and publishes to web-interface in a non-blocking background thread with 30s heartbeats.
    """
    # Fail-fast synchronous validation
    if app_config is None:
        if logger and hasattr(logger, "critical"):
            logger.critical("spec.publish_with_lifecycle: app_config is strictly required (nil provided) (FAIL-FAST)")
        raise ValueError("spec.publish_with_lifecycle: app_config is strictly required (FAIL-FAST)")

    try:
        web_addr = app_config.get_listen_addr("web_interface")
        if not web_addr or not str(web_addr).strip():
            raise ValueError("empty web_interface address")
    except Exception as e:
        if logger and hasattr(logger, "critical"):
            logger.critical(f"spec.publish_with_lifecycle: capability 'web_interface' is unresolvable: {e} (FAIL-FAST)")
        raise RuntimeError(f"spec.publish_with_lifecycle: capability 'web_interface' is unresolvable: {e} (FAIL-FAST)")

    # Validate spec
    if spec is None:
        _ = build_spec_from_config(app_config, capability, **overrides)
    elif isinstance(spec, ServiceSpec):
        merged = dcAsdict(spec)
        merged.update(overrides)
        _ = build_spec_from_config(app_config, capability or spec.capability, **merged)
    elif dcIsDataclass(spec):
        merged = dcAsdict(spec)
        merged.update(overrides)
        _ = build_spec_from_config(app_config, capability or merged.get("capability", ""), **merged)
    else:
        merged = dict(spec)
        merged.update(overrides)
        _ = build_spec_from_config(app_config, capability or merged.get("capability", ""), **merged)

    stop_event = thEvent()
    if lm is not None:
        if hasattr(lm, "register") and callable(lm.register):
            try:
                lm.register(f"OpenMFEPublisher_{capability}", stop_event.set)
            except Exception as exc:
                if logger and hasattr(logger, "warning"):
                    logger.warning(f"spec.publish_with_lifecycle: failed to register shutdown hook: {exc}")
        elif hasattr(lm, "add_shutdown_hook") and callable(lm.add_shutdown_hook):
            try:
                lm.add_shutdown_hook(stop_event.set)
            except Exception as exc:
                if logger and hasattr(logger, "warning"):
                    logger.warning(f"spec.publish_with_lifecycle: failed to add shutdown hook: {exc}")

    t = thThread(
        target=_background_publisher,
        args=(app_config, logger, capability, spec, stop_event),
        kwargs=overrides,
        daemon=True
    )
    t.start()


# -----------------------------------------------------------------------------------------------
def publish_service_spec(
    app_config: typeAny,
    logger: typeOptional[typeAny],
    spec_or_capability: typeUnion[str, ServiceSpec, typeDict[str, typeAny]],
    non_blocking: bool = True,
    brain_id: typeOptional[str] = None,
    **overrides: typeAny
) -> None:
    """Legacy alias for publish / publish_sync."""
    if brain_id is not None:
        overrides["brain_id"] = brain_id
    if isinstance(spec_or_capability, str):
        cap = spec_or_capability
        s = None
    elif isinstance(spec_or_capability, ServiceSpec):
        cap = spec_or_capability.capability
        s = spec_or_capability
    elif isinstance(spec_or_capability, dict):
        cap = spec_or_capability.get("capability", "")
        s = spec_or_capability
    else:
        cap = getattr(spec_or_capability, "capability", "")
        s = spec_or_capability

    if non_blocking:
        publish(app_config, logger, cap, s, **overrides)
    else:
        publish_sync(app_config, logger, cap, s, **overrides)


# -----------------------------------------------------------------------------------------------
# CamelCase / Go-parity aliases
# -----------------------------------------------------------------------------------------------
Publish = publish
PublishWithLifecycle = publish_with_lifecycle
PublishSync = publish_sync
BuildSpecFromConfig = build_spec_from_config
ResolveMFEURL = resolve_mfe_url
