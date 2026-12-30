#!/usr/bin/env python
# coding:utf-8

"""
ESSENTIAL PROCESS:
Standardized, reliable bootstrapper for Python microservices. Aligns the local virtual
environment, dynamic CGO library bindings, layered distributed configuration, universal
logging, trace binding, and WireTap transport telemetry in a single call.

DATA FLOW:
1. Input: Application identity, optional profile/logger/level overrides, and caller file path.
2. Logic: Validates app_name and libunilog, delegates local .venv and FFI setup to
   bootstrap_microservice, resolves profile/logger/level dynamically (matching Go BootstrapService),
   loads AppConfig, binds UniLog, mission trace, and WireTap.
3. Output: Tuple of (config: AppConfig, logger: UniLog).

KEY PARAMETERS:
- app_name: Canonical identifier of the microservice application.
- config_profile: Optional configuration profile override (auto-resolves CONFIG_PROFILE / DOCKER_ENV / standalone).
- logger_profile: Optional logging profile override (auto-resolves LOGGER_PROFILE / cloud in Docker / standard on host).
- log_level: Optional minimum logging level override (auto-resolves LOG_LEVEL / info).
- file_path: Optional caller __file__ path for deterministic repo-root discovery.
"""

from os import environ as osEnviron
from pathlib import Path as pathPath
from sys import argv as sysArgv, platform as sysPlatform
from typing import Any as typeAny, List as typeList, Optional as typeOptional, Tuple as typeTuple

from ..config.loader import load_config
from ..logger import UniLog
from ..trace import bind_from_env as bind_mission_from_env
from ..wiretap import configure_from_config
from .bootstrap import bootstrap_microservice, discover_repo_root
from .lib_loader import load_libdistconf, resolve_library_path

# -----------------------------------------------------------------------------------------------
# ### SERVICE BOOTSTRAPPER ###
# -----------------------------------------------------------------------------------------------


def init_microservice(
    app_name: str,
    config_profile: typeOptional[str] = None,
    logger_profile: typeOptional[str] = None,
    log_level: typeOptional[str] = None,
    *,
    file_path: typeOptional[str] = None,
    specific_flags: typeOptional[typeList[str]] = None,
    input_args: typeOptional[typeList[str]] = None,
) -> typeTuple[typeAny, typeAny]:
    """
    Standardized, reliable bootstrapper for Python microservices.

    Aligns the process with the local virtualenv, binds to native CGO libraries (libunilog,
    libdistconf), resolves configuration and logger profiles dynamically (matching Go
    BootstrapService), loads AppConfig, and initializes UniLog, trace, and WireTap.

    Args:
        app_name: Canonical identifier of the microservice application.
        config_profile: Optional profile override. When omitted, resolves CONFIG_PROFILE,
            then 'production' if DOCKER_ENV=true and production.yaml exists, else 'standalone'.
        logger_profile: Optional sink profile override. When omitted, resolves LOGGER_PROFILE,
            then 'cloud' if DOCKER_ENV=true, else 'standard'.
        log_level: Optional minimum threshold ('debug', 'info', 'warning', etc.). Defaults to
            LOG_LEVEL or 'info'.
        file_path: Optional caller __file__ for deterministic repo root resolution.
        specific_flags: Optional list of CLI flag names forwarded to load_config.
        input_args: Optional explicit CLI argv list forwarded to load_config.

    Returns:
        Tuple[AppConfig, UniLog]: Initialized and bound configuration and logging instances.

    Raises:
        ValueError: If app_name is empty.
        RuntimeError: If libunilog is missing or configuration fails to load.
    """
    resolved_app_name = (app_name or "").strip()
    if not resolved_app_name:
        raise ValueError("init_microservice requires a non-empty app_name")

    target_file = file_path or (sysArgv[0] if sysArgv and sysArgv[0] else __file__)
    repo_root = discover_repo_root(str(pathPath(target_file).resolve().parent))

    # Delegate local .venv enforcement, FFI env alignment, cwd normalization, and workspace SDK paths first
    bootstrap_microservice(target_file, app_name=resolved_app_name)

    # Verify master libunilog shared library is resolvable in the active virtualenv/FFI environment
    dylib_path = resolve_library_path("libunilog", "LIBUNILOG_PATH")
    if not dylib_path:
        ext = ".dylib" if sysPlatform == "darwin" else (".dll" if sysPlatform == "win32" else ".so")
        raise RuntimeError(
            f"libunilog shared library (libunilog{ext}) not found in workspace candidates or LIBUNILOG_PATH. "
            "Please compile the CGO library ('make build-lib' or 'make setup') or set LIBUNILOG_PATH."
        )

    is_docker = osEnviron.get("DOCKER_ENV") == "true"

    resolved_profile = (config_profile or "").strip()
    if not resolved_profile:
        env_profile = (osEnviron.get("CONFIG_PROFILE") or "").strip()
        if env_profile:
            resolved_profile = env_profile
        elif is_docker and (
            (repo_root / "production.yaml").is_file()
            or (repo_root / "config" / "production.yaml").is_file()
            or bool((osEnviron.get("CONFIG_PATH") or "").strip())
        ):
            resolved_profile = "production"
        else:
            resolved_profile = "standalone"

    resolved_logger_profile = (logger_profile or "").strip()
    if not resolved_logger_profile:
        resolved_logger_profile = (
            osEnviron.get("LOGGER_PROFILE")
            or ("cloud" if is_docker else "standard")
        ).strip()

    resolved_log_level = (log_level or osEnviron.get("LOG_LEVEL") or "info").strip().lower()

    load_libdistconf()

    config = load_config(resolved_profile, specific_flags=specific_flags, input_args=input_args)
    if not config:
        raise RuntimeError(f"Failed to load configuration for profile '{resolved_profile}'.")

    if not config.get_service_name():
        config.data["common"] = config.data.get("common", {})
        config.data["common"]["name"] = resolved_app_name

    config_handle = getattr(config, "_handle", 0) or 0

    logger = UniLog(
        app_name=resolved_app_name,
        config_profile=config.profile,
        logger_profile=resolved_logger_profile,
        log_level=resolved_log_level,
        config_handle=config_handle,
    )

    config.set_logger(logger)
    bind_mission_from_env(logger)
    if resolved_logger_profile != "minimal":
        try:
            configure_from_config(resolved_app_name, config, logger=logger)
        except Exception as e:
            logger.error(f"Failed to initialize WireTap transport telemetry: {e}")

    logger.info(f"{resolved_app_name} : Initialized via microservice-toolbox (version: {config.get_version()})")
    return config, logger
