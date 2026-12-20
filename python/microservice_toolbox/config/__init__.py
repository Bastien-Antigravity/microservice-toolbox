#!/usr/bin/env python
# coding:utf-8

"""
Configuration management submodule.
"""

from .args import CLIArgs, parse_cli_args
from .loader import (
    CONFIG_MODE_LOCAL_ONLY,
    CONFIG_MODE_REMOTE_OPTIONAL,
    CONFIG_MODE_REMOTE_REQUIRED,
    REMOTE_SYNC_CONNECTED,
    REMOTE_SYNC_DEGRADED,
    REMOTE_SYNC_DISABLED,
    AppConfig,
    ConfigStatus,
    load_config,
    load_config_with_logger,
    parse_config_mode,
)
from .local_tls import LocalTLSConfig

__all__ = [
    "AppConfig",
    "CLIArgs",
    "CONFIG_MODE_LOCAL_ONLY",
    "CONFIG_MODE_REMOTE_OPTIONAL",
    "CONFIG_MODE_REMOTE_REQUIRED",
    "ConfigStatus",
    "LocalTLSConfig",
    "REMOTE_SYNC_CONNECTED",
    "REMOTE_SYNC_DEGRADED",
    "REMOTE_SYNC_DISABLED",
    "load_config",
    "load_config_with_logger",
    "parse_cli_args",
    "parse_config_mode",
]
