#!/usr/bin/env python
# coding:utf-8

"""
ESSENTIAL PROCESS:
Initializes a configuration loader following the Microservice Toolbox 'Hierarchy of Truth'.
Ensures service settings remain consistent across standalone and production fleets.

DATA FLOW:
1. Load base configuration from YAML profile.
2. Apply context-aware overrides (standalone/test modes).
3. Merge CLI overrides (highest priority).

KEY PARAMETERS:
- profile: The active configuration profile (e.g., standalone, production).
- specific_flags: Optional list of CLI flags to parse.
"""

from dataclasses import dataclass as dcDataclass
from datetime import datetime as dtDateTime, timezone as dtTimezone
from json import dumps as jsonDumps, loads as jsonLoads
from os import environ as osEnviron, getenv as osGetenv
from os.path import basename as osPathBasename, exists as osPathExists, join as osPathJoin
from typing import Any as typeAny, Callable as typeCallable, Dict as typeDict, List as typeList, Optional as typeOptional

from ..logger import Logger, ensure_safe_logger
from ..utils.helpers import get_base_dir
from ..utils.lib_loader import CALLBACK_TYPE, DISTCONF_ERR_KEY_NOT_FOUND, ffi_ptr_to_str, load_libdistconf
from .args import parse_cli_args
from .local_tls import LocalTLSConfig, extract_local_tls_config
from .merger import deep_merge
from .yaml_helpers import read_and_expand_yaml_file, validate_unique_ports_for_config

_LIB_UNLOADED = object()
lib: typeAny = _LIB_UNLOADED


def _get_distconf_lib() -> typeAny:
    """Lazily loads libdistconf on first use while respecting test monkeypatching of loader.lib."""
    global lib
    if lib is _LIB_UNLOADED:
        lib = load_libdistconf()
    return lib

CONFIG_MODE_LOCAL_ONLY = "LOCAL_ONLY"
CONFIG_MODE_REMOTE_OPTIONAL = "REMOTE_OPTIONAL"
CONFIG_MODE_REMOTE_REQUIRED = "REMOTE_REQUIRED"

REMOTE_SYNC_CONNECTED = "CONNECTED"
REMOTE_SYNC_DEGRADED = "DEGRADED"
REMOTE_SYNC_DISABLED = "DISABLED"


@dcDataclass(frozen=True)
class ConfigStatus:
    """Observable configuration authority mode and remote synchronization state."""

    ready: bool
    mode: str
    remote_sync: str
    last_sync: str
    source: str


def parse_config_mode(raw: str) -> str:
    """Validates and normalizes an explicit configuration mode string."""
    val = (raw or "").strip().upper()
    if val in (CONFIG_MODE_LOCAL_ONLY, CONFIG_MODE_REMOTE_OPTIONAL, CONFIG_MODE_REMOTE_REQUIRED):
        return val
    raise ValueError(
        f"Invalid config_mode '{raw}': expected LOCAL_ONLY, REMOTE_OPTIONAL, or REMOTE_REQUIRED"
    )


def _is_local_only_profile(profile: str) -> bool:
    return (profile or "").strip().lower() in ("", "standalone", "test", "empty", "local", "default")

# -----------------------------------------------------------------------------------------------


def load_config(
    profile: str, specific_flags: typeOptional[typeList[str]] = None, input_args: typeOptional[typeList[str]] = None
) -> "AppConfig":
    """Semantic helper to match Go LoadConfig()."""
    return AppConfig(profile, specific_flags, input_args=input_args)


# -----------------------------------------------------------------------------------------------


def load_config_with_logger(
    profile: str, logger: typeOptional[Logger], specific_flags: typeOptional[typeList[str]] = None
) -> "AppConfig":
    """Semantic helper to match Go LoadConfigWithLogger()."""
    return AppConfig(profile, specific_flags, logger=logger)


# -----------------------------------------------------------------------------------------------


class AppConfig:
    """
    AppConfig wraps configuration data and provides layered resolution logic.
    It ensures that service settings remain consistent whether running in
    standalone development mode or across a containerized production fleet.
    """

    Name = "AppConfig"

    # -----------------------------------------------------------------------------------------------

    def __init__(
        self,
        profile: str,
        specific_flags: typeOptional[typeList[str]] = None,
        logger: typeOptional[Logger] = None,
        input_args: typeOptional[typeList[str]] = None,
    ):
        self.logger = ensure_safe_logger(logger)
        self.cli_args = parse_cli_args(specific_flags, input_args=input_args, logger=self.logger)
        if self.cli_args.profile:
            profile = self.cli_args.profile

        self.profile = profile
        self.data: typeDict[str, typeAny] = {}
        self._cli_override_target: str = ""
        self._cli_cap_overrides: typeDict[str, str] = {}
        self.args = self.cli_args  # Expose as self.args for consistency with Go
        base_dir = get_base_dir()
        filename = f"{profile}.yaml"
        candidates = []
        custom_config_path = (osGetenv("CONFIG_PATH") or osGetenv("SHARED_CONFIG_PATH") or "").strip()
        if custom_config_path:
            if not osPathExists(custom_config_path):
                raise FileNotFoundError(
                    f"{self.Name} : Explicit CONFIG_PATH '{custom_config_path}' does not exist"
                )
            candidates.append(custom_config_path)

        explicit_conf = getattr(self.cli_args, "conf", None)
        if explicit_conf and not osPathExists(explicit_conf):
            raise FileNotFoundError(
                f"{self.Name} : Explicit --conf file '{explicit_conf}' does not exist"
            )
        candidates.extend([
            filename,
            f"config/{profile}.yaml",
            osPathJoin(base_dir, filename),
            osPathJoin(base_dir, "config", filename),
        ])
        if profile != "standalone":
            candidates.extend([
                "standalone.yaml",
                "config/standalone.yaml",
                osPathJoin(base_dir, "standalone.yaml"),
                osPathJoin(base_dir, "config", "standalone.yaml"),
            ])

        # ### PHASE 1: Resolve explicit ConfigMode hint & Initialize Bridge ###
        raw_mode_hint = (getattr(self.cli_args, "config_mode", None) or osGetenv("CONFIG_MODE") or "").strip()
        explicit_mode = parse_config_mode(raw_mode_hint) if raw_mode_hint else ""

        self._handle = None
        self._callback_refs = {}  # Keep references to avoid GC
        distconf_lib = _get_distconf_lib()

        if distconf_lib and explicit_mode != CONFIG_MODE_LOCAL_ONLY:
            try:
                self._handle = distconf_lib.DistConf_New(profile.encode('utf-8'))
                if self._handle:
                    self.logger.info("{0} : Unified Shared Engine initialized (handle: {1})".format(self.Name, self._handle))
                    # Sync local data with bridge state
                    self._sync_from_bridge()

                    # If bridge is empty (unknown profile or no data), force native fallback
                    if not self.data or (not self.data.get("capabilities") and not self.data.get("local")):
                        self.logger.warning("{0} : Bridge returned empty state. Activating Native Fallback for profile: {1}".format(self.Name, profile))
                        self._handle = None # Force native fallback logic below
            except Exception as e:
                self.logger.warning("{0} : Shared Engine initialization failed: {1}. Falling back to native loader.".format(self.Name, e))

        # ### PHASE 2: Native Fallback (Only if Bridge is missing or failed) ###
        if not self._handle:
            if explicit_mode == CONFIG_MODE_REMOTE_REQUIRED:
                raise RuntimeError(
                    f"{self.Name} : CONFIG_MODE=REMOTE_REQUIRED requires libdistconf and live config-server sync for profile '{profile}'"
                )
            allow_native_fallback = explicit_mode in (CONFIG_MODE_LOCAL_ONLY, CONFIG_MODE_REMOTE_OPTIONAL)
            if profile in ("production", "staging") and not allow_native_fallback:
                raise RuntimeError(
                    f"{self.Name} : libdistconf FFI bridge is mandatory for profile '{profile}' "
                    "(set CONFIG_MODE=REMOTE_OPTIONAL or CONFIG_MODE=LOCAL_ONLY for explicit offline operation)"
                )

            found_path = None
            for path in candidates:
                if osPathExists(path):
                    found_path = path
                    break

            if not found_path:
                raise FileNotFoundError(f"{self.Name} : Config file not found for profile '{profile}'")

            self._load_from_file(found_path)
            # Sync back to bridge if needed (Optional, depending on bridge state)
            if self._handle:
                self.share_config(self.data)

        # ### PHASE 2: Apply context-aware overrides ###
        self.logger.info("{0} : Applying Local File as Hard Override (Ecosystem Parity).".format(self.Name))

        # Determine which file to use for override
        override_file = self.cli_args.conf if getattr(self.cli_args, "conf", None) else None
        if not override_file:
            for path in candidates:
                if osPathExists(path):
                    override_file = path
                    break

        if override_file:
            is_seed_fallback = (
                profile in ("production", "staging")
                and self._handle is not None
                and not getattr(self.cli_args, "conf", None)
                and not custom_config_path
                and osPathBasename(override_file) == "standalone.yaml"
            )
            if is_seed_fallback:
                seed_data = self._read_and_expand_yaml(override_file)
                if seed_data:
                    if isinstance(seed_data.get("local"), dict):
                        self.data["local"] = self.data.get("local") or {}
                        self.deep_merge(self.data["local"], seed_data["local"])
                    if isinstance(seed_data.get("capabilities"), dict):
                        # Preserve server-synced scalar values while hydrating nested YAML blocks
                        merged_caps = {}
                        self.deep_merge(merged_caps, seed_data["capabilities"])
                        self.deep_merge(merged_caps, self.data.get("capabilities") or {})
                        self.data["capabilities"] = merged_caps
            else:
                self._apply_file_override(override_file, must_exist=bool(explicit_conf))
        else:
            # Fallback to current behavior if nothing found locally
            self._apply_file_override(filename, must_exist=False)

        # ### PHASE 3: Apply CLI Overrides (The absolute Highest Priority) ###
        self._apply_cli_overrides()

        # If --key flag provided, set it as ENV override for the Private Key (decryption engine)
        if self.cli_args.key:
            osEnviron["BASTIEN_PRIVATE_KEY_PATH"] = self.cli_args.key

        # ### PHASE 4: Load Public Key ###
        self._load_public_key()

        # ### PHASE 5: Validate Unique Ports & Finalize ConfigStatus ###
        self.validate_unique_ports()

        resolved_mode = explicit_mode
        if not resolved_mode:
            local_mode_raw = str(self.get_local("config_mode") or "").strip()
            if local_mode_raw:
                resolved_mode = parse_config_mode(local_mode_raw)
            elif _is_local_only_profile(self.profile):
                resolved_mode = CONFIG_MODE_LOCAL_ONLY
            else:
                resolved_mode = CONFIG_MODE_REMOTE_OPTIONAL

        if resolved_mode == CONFIG_MODE_LOCAL_ONLY:
            self._status = ConfigStatus(
                ready=True,
                mode=CONFIG_MODE_LOCAL_ONLY,
                remote_sync=REMOTE_SYNC_DISABLED,
                last_sync="",
                source="local_yaml",
            )
        elif resolved_mode == CONFIG_MODE_REMOTE_OPTIONAL:
            remote_ok = False
            distconf_lib = _get_distconf_lib()
            if self._handle and distconf_lib and not _is_local_only_profile(self.profile):
                try:
                    remote_ok = bool(distconf_lib.DistConf_Sync(self._handle) != 0)
                except Exception:
                    remote_ok = False
            if remote_ok:
                now_iso = dtDateTime.now(tz=dtTimezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
                self._status = ConfigStatus(
                    ready=True,
                    mode=CONFIG_MODE_REMOTE_OPTIONAL,
                    remote_sync=REMOTE_SYNC_CONNECTED,
                    last_sync=now_iso,
                    source="distributed_config_remote",
                )
            else:
                self._status = ConfigStatus(
                    ready=True,
                    mode=CONFIG_MODE_REMOTE_OPTIONAL,
                    remote_sync=REMOTE_SYNC_DEGRADED,
                    last_sync="",
                    source="local_yaml_degraded",
                )
        else:
            distconf_lib = _get_distconf_lib()
            if not self._handle or not distconf_lib or _is_local_only_profile(self.profile):
                raise RuntimeError(
                    f"{self.Name} : CONFIG_MODE=REMOTE_REQUIRED cannot operate without remote config-server sync (profile='{self.profile}')"
                )
            if distconf_lib.DistConf_Sync(self._handle) == 0:
                raise RuntimeError(
                    f"{self.Name} : CONFIG_MODE=REMOTE_REQUIRED failed remote config-server synchronization for profile '{self.profile}'"
                )
            now_iso = dtDateTime.now(tz=dtTimezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
            self._status = ConfigStatus(
                ready=True,
                mode=CONFIG_MODE_REMOTE_REQUIRED,
                remote_sync=REMOTE_SYNC_CONNECTED,
                last_sync=now_iso,
                source="distributed_config_remote",
            )

    # -----------------------------------------------------------------------------------------------

    @property
    def status(self) -> ConfigStatus:
        """Returns observable configuration readiness, mode, and remote sync state."""
        return self.get_status()

    def get_status(self) -> ConfigStatus:
        """Returns observable configuration readiness, mode, and remote sync state."""
        st = getattr(self, "_status", None)
        if st is not None:
            return st
        return ConfigStatus(
            ready=True,
            mode=CONFIG_MODE_LOCAL_ONLY,
            remote_sync=REMOTE_SYNC_DISABLED,
            last_sync="",
            source="in_memory",
        )

    # -----------------------------------------------------------------------------------------------

    def _load_public_key(self) -> None:
        """Finds and loads scoped service or fleet public key into self.data['common']['public_key']."""
        candidates: typeList[str] = []
        env_path = (osGetenv("BASTIEN_PUBLIC_KEY_PATH") or "").strip()
        if env_path:
            candidates.append(env_path)
        else:
            svc_name = self.get_service_name()
            if svc_name:
                pub_dir = (osGetenv("BASTIEN_PUBLIC_KEYS_DIR") or "/etc/bastien/pubkeys").strip() or "/etc/bastien/pubkeys"
                slug = svc_name.strip().lower().replace("_", "-")
                candidates.append(osPathJoin(pub_dir, f"{slug}.pub"))
                candidates.append(osPathJoin(pub_dir, f"{slug}.pem"))
            candidates.append("/etc/bastien/public.pem")
            if (osGetenv("APP_ENV") or "").strip().lower() != "production":
                candidates.append("./public.pem")

        for path in candidates:
            try:
                with open(path, "r", encoding="utf-8") as f:
                    content = f.read().strip()
                if content:
                    self.data["common"] = self.data.get("common", {})
                    self.data["common"]["public_key"] = content
                    self.logger.info(f"{self.Name} : Public Key Loaded from {path}")
                    return
            except FileNotFoundError:
                continue
            except Exception as e:
                self.logger.warning(f"{self.Name} : Failed to load public key from {path}: {e}")
                return

    # -----------------------------------------------------------------------------------------------

    @property
    def common(self) -> typeDict[str, typeAny]:
        """Provides direct access to the 'common' configuration block."""
        return self.data.get("common", {})

    # -----------------------------------------------------------------------------------------------

    def get_service_name(self) -> str:
        """Returns the configured service name, or empty string when unset."""
        val = self.common.get("name", "")
        return str(val).strip() if val is not None else ""

    # -----------------------------------------------------------------------------------------------

    def get_public_ip(self) -> str:
        """Returns the configured public IP from common.public_ip."""
        val = self.common.get("public_ip", "")
        return str(val).strip() if val is not None else ""

    # -----------------------------------------------------------------------------------------------

    def get_version(self) -> str:
        """Returns the dynamic semantic version of the microservice from VERSION.txt."""
        from microservice_toolbox.version import get_version as resolve_ver
        return resolve_ver()

    @property
    def version(self) -> str:
        """Property alias for get_version()."""
        return self.get_version()

    # -----------------------------------------------------------------------------------------------

    def decrypt_secret(self, ciphertext: str) -> str:
        """
        Explicitly decrypts a single ENC(...) ciphertext string.
        Uses the hardened distributed-config engine to ensure cross-language consistency.
        Raises ValueError if decryption fails for an ENC(...) block.
        """
        if not isinstance(ciphertext, str) or not ciphertext.startswith("ENC(") or not ciphertext.endswith(")"):
            return ciphertext

        distconf_lib = _get_distconf_lib()
        if self._handle and distconf_lib:
            try:
                res_ptr = distconf_lib.DistConf_Decrypt(self._handle, ciphertext.encode('utf-8'))
                val = ffi_ptr_to_str(distconf_lib, res_ptr)
                if val is not None:
                    return val
                else:
                    # Fetch raw error from bridge (static buffer, do not free)
                    err = distconf_lib.DistConf_GetLastError()
                    msg = err.decode('utf-8') if err else "Unknown decryption error"
                    raise ValueError(msg)
            except Exception as e:
                if isinstance(e, ValueError):
                    raise
                self.logger.error(f"{self.Name} : Decryption failed via bridge: {e}")

        # If we reach here, it's an ENC(...) block but we couldn't decrypt it
        raise ValueError(f"{self.Name} : Decryption not available or failed for ENC block")

    # -----------------------------------------------------------------------------------------------

    def _load_from_file(self, filename: str) -> None:
        """Full merge of all file data into self.data"""
        file_data = self._read_and_expand_yaml(filename, must_exist=True)
        if file_data:
            self.deep_merge(self.data, file_data)

    # -----------------------------------------------------------------------------------------------

    def _apply_file_override(self, filename: str, must_exist: bool = False) -> None:
        """
        Delegates file override logic to the Go bridge.
        This ensures 100% logic identity for environment variable expansion
        and YAML AST processing across all languages.
        """
        distconf_lib = _get_distconf_lib()
        if not self._handle or not distconf_lib:
            # Native fallback if bridge is unavailable
            file_data = self._read_and_expand_yaml(filename, must_exist=must_exist)
            if file_data:
                if "capabilities" in file_data:
                    self.data["capabilities"] = self.data.get("capabilities") or {}
                    self.deep_merge(self.data["capabilities"], file_data["capabilities"])
                if "local" in file_data:
                    self.data["local"] = self.data.get("local") or {}
                    self.deep_merge(self.data["local"], file_data["local"])
            return

        # Pre-validate syntax when explicit file is present so malformed YAML fails fast
        if osPathExists(filename):
            self._read_and_expand_yaml(filename, must_exist=must_exist)

        # Attempt override via bridge
        try:
            res_ptr = distconf_lib.DistConf_ApplyFileOverride(self._handle, filename.encode('utf-8'))
            local_json = ffi_ptr_to_str(distconf_lib, res_ptr)
            if local_json is not None:
                if local_json and local_json != "{}":
                    local_data = jsonLoads(local_json)
                    self.data["local"] = self.data.get("local") or {}
                    self.deep_merge(self.data["local"], local_data)
                    self.logger.info(f"{self.Name} : Standardized Local overrides merged via bridge: {filename}")

                # Always sync bridge state back to mirror to capture 'capabilities' and 'common' updates
                self._sync_from_bridge()
        except Exception as e:
            self.logger.warning(f"{self.Name} : Bridge ApplyFileOverride failed: {e}. Falling back to native loader.")
            if must_exist:
                raise

    # -----------------------------------------------------------------------------------------------

    def _read_and_expand_yaml(self, filename: str, must_exist: bool = False) -> typeDict[str, typeAny]:
        """Helper to read YAML file with environment variable expansion."""
        return read_and_expand_yaml_file(
            filename, logger=self.logger, owner_name=self.Name, must_exist=must_exist
        )

    # -----------------------------------------------------------------------------------------------

    def _reapply_cli_mirror_overrides(self) -> None:
        """Re-applies CLI --name and network flag overrides onto self.data after bridge syncs."""
        if self.cli_args.name:
            self.data["common"] = self.data.get("common", {})
            self.data["common"]["name"] = self.cli_args.name
        if self._cli_override_target and self._cli_cap_overrides:
            self.data["capabilities"] = self.data.get("capabilities") or {}
            cap = self.data["capabilities"].get(self._cli_override_target)
            if not isinstance(cap, dict):
                cap = {}
            cap.update(self._cli_cap_overrides)
            self.data["capabilities"][self._cli_override_target] = cap

    # -----------------------------------------------------------------------------------------------

    def _apply_cli_overrides(self) -> None:
        if self.cli_args.name:
            self.data["common"] = self.data.get("common", {})
            self.data["common"]["name"] = self.cli_args.name

        # If network flags provided and not blocked by Docker Guard
        if any([self.cli_args.host, self.cli_args.port, self.cli_args.grpc_host, self.cli_args.grpc_port]):
            target = (self.cli_args.name or self.data.get("common", {}).get("name") or "").strip()
            if not target:
                raise ValueError(
                    f"{self.Name} : cannot apply CLI --host/--port/--grpc_host/--grpc_port override without service name (common.name or --name)"
                )
            updates: typeDict[str, str] = {}
            if self.cli_args.host:
                updates["ip"] = self.cli_args.host
            if self.cli_args.port:
                updates["port"] = str(self.cli_args.port)
            if self.cli_args.grpc_host:
                updates["grpc_ip"] = self.cli_args.grpc_host
            if self.cli_args.grpc_port:
                updates["grpc_port"] = str(self.cli_args.grpc_port)

            self._cli_override_target = target
            self._cli_cap_overrides = updates
            self._reapply_cli_mirror_overrides()

            distconf_lib = _get_distconf_lib()
            if self._handle and distconf_lib:
                target_b = target.encode('utf-8')
                for field, value in updates.items():
                    val_b = value.encode('utf-8')
                    distconf_lib.DistConf_Set(self._handle, b"capabilities", f"{target}.{field}".encode('utf-8'), val_b)
                    distconf_lib.DistConf_Set(self._handle, target_b, field.encode('utf-8'), val_b)
                # Refresh mirror while keeping CLI overrides highest priority even when offline
                self._sync_from_bridge()

    # -----------------------------------------------------------------------------------------------

    def _resolve_cli_override_addr(self, capability: str, host_key: str, port_key: str) -> typeOptional[str]:
        if not self._cli_override_target or capability != self._cli_override_target:
            return None
        if host_key not in self._cli_cap_overrides and port_key not in self._cli_cap_overrides:
            return None
        return self._get_addr(capability, host_key, port_key)

    # -----------------------------------------------------------------------------------------------

    @staticmethod
    def deep_merge(dst: typeDict[str, typeAny], src: typeDict[str, typeAny]) -> None:
        """Wrapper around standalone deep_merge for backward compatibility."""
        deep_merge(dst, src)

    # -----------------------------------------------------------------------------------------------

    def get_listen_addr(self, capability: str) -> str:
        """
        Resolves the listening address for a capability.
        Prioritizes CLI overrides, then live bridge resolution (Service Discovery) over local snapshots.
        """
        cli_addr = self._resolve_cli_override_addr(capability, "ip", "port")
        if cli_addr is not None:
            return cli_addr

        distconf_lib = _get_distconf_lib()
        if self._handle and distconf_lib:
            try:
                res_ptr = distconf_lib.DistConf_GetAddress(self._handle, capability.encode('utf-8'))
                val = ffi_ptr_to_str(distconf_lib, res_ptr)
                if val is not None:
                    return val
            except Exception as e:
                self.logger.warning(f"{self.Name} : Bridge GetAddress failed: {e}")

        return self._get_addr(capability, "ip", "port")

    # -----------------------------------------------------------------------------------------------

    def get_grpc_listen_addr(self, capability: str) -> str:
        """
        Resolves the gRPC listening address for a capability.
        Requires explicit grpc_ip and grpc_port (matching Go GetGRPCAddress behavior).
        """
        cli_addr = self._resolve_cli_override_addr(capability, "grpc_ip", "grpc_port")
        if cli_addr is not None:
            return cli_addr

        distconf_lib = _get_distconf_lib()
        if self._handle and distconf_lib:
            try:
                res_ptr = distconf_lib.DistConf_GetGRPCAddress(self._handle, capability.encode('utf-8'))
                val = ffi_ptr_to_str(distconf_lib, res_ptr)
                if val is not None:
                    return val
            except Exception as e:
                self.logger.warning(f"{self.Name} : Bridge GetGRPCAddress failed: {e}")

        return self._get_addr(capability, "grpc_ip", "grpc_port")

    def get_rest_addr(self, capability: str) -> str:
        """
        Resolves the REST Management address for a capability.
        Requires explicit rest_port (falls back to ip if rest_ip is absent).
        """
        distconf_lib = _get_distconf_lib()
        if self._handle and distconf_lib:
            try:
                res_ptr = distconf_lib.DistConf_GetRESTAddress(self._handle, capability.encode('utf-8'))
                val = ffi_ptr_to_str(distconf_lib, res_ptr)
                if val is not None:
                    return val
            except Exception as e:
                self.logger.warning(f"{self.Name} : Bridge GetRESTAddress failed: {e}")

        return self._get_addr(capability, "rest_ip", "rest_port")

    # -----------------------------------------------------------------------------------------------

    def _is_own_capability(self, capability: str) -> bool:
        """Returns True when capability matches this process's common.name identity."""
        svc = self.get_service_name()
        if not svc:
            return False
        norm_svc = svc.strip().lower().replace("-", "_")
        norm_cap = capability.strip().lower().replace("-", "_")
        return norm_svc == norm_cap

    # -----------------------------------------------------------------------------------------------

    @staticmethod
    def _is_concrete_host(val: typeAny) -> bool:
        """Returns True when val is a non-empty host string without unresolved ${...} templates."""
        return isinstance(val, str) and bool(val.strip()) and "${" not in val

    # -----------------------------------------------------------------------------------------------

    def _get_addr(self, capability: str, host_key: str, port_key: str) -> str:
        caps = self.data.get("capabilities", {})
        cap = caps.get(capability)
        if not cap:
            raise ValueError(f"{self.Name} : capability {capability} not found")

        host: typeAny = None
        if self._is_own_capability(capability):
            bind_val = cap.get(f"bind_{host_key}")
            if self._is_concrete_host(bind_val):
                host = bind_val.strip()
            elif host_key != "ip" and not self._is_concrete_host(cap.get(host_key)):
                bind_ip = cap.get("bind_ip")
                if self._is_concrete_host(bind_ip):
                    host = bind_ip.strip()
        else:
            adv_val = cap.get(f"advertise_{host_key}")
            if self._is_concrete_host(adv_val):
                host = adv_val.strip()
            elif host_key == "ip":
                adv_ip = cap.get("advertise_ip")
                if self._is_concrete_host(adv_ip):
                    host = adv_ip.strip()
            else:
                direct_host = cap.get(host_key)
                direct_wildcard = isinstance(direct_host, str) and direct_host.strip() in ("0.0.0.0", "::")
                if not self._is_concrete_host(direct_host) or direct_wildcard:
                    adv_ip = cap.get("advertise_ip")
                    if self._is_concrete_host(adv_ip):
                        host = adv_ip.strip()

        if not host:
            host = cap.get(host_key)
        if not host and host_key != "ip":
            host = cap.get("ip")
        if not host:
            raise ValueError(f"{self.Name} : host key {host_key} (or 'ip') missing or empty in capability {capability}")

        port = cap.get(port_key)
        if not port:
            raise ValueError(f"{self.Name} : port key {port_key} missing or empty in capability {capability}")

        return f"{host}:{port}"

    # -----------------------------------------------------------------------------------------------

    def _sync_from_bridge(self) -> None:
        """Pulls the full authoritative configuration snapshot from the Go bridge into self.data.
        Replaces shared sections ('common', 'capabilities') atomically so remotely deleted keys
        are never retained, while preserving service-private 'local' settings.
        """
        distconf_lib = _get_distconf_lib()
        if not self._handle or not distconf_lib:
            return

        try:
            full_ptr = distconf_lib.DistConf_GetFullConfig(self._handle)
            full_json = ffi_ptr_to_str(distconf_lib, full_ptr)
            if full_json:
                bridge_data = jsonLoads(full_json)
                if isinstance(bridge_data, dict):
                    preserved_local = self.data.get("local")
                    next_data: typeDict[str, typeAny] = dict(bridge_data)
                    if isinstance(preserved_local, dict):
                        merged_local: typeDict[str, typeAny] = {}
                        if isinstance(bridge_data.get("local"), dict):
                            self.deep_merge(merged_local, bridge_data["local"])
                        self.deep_merge(merged_local, preserved_local)
                        next_data["local"] = merged_local
                    self.data = next_data
                    self._reapply_cli_mirror_overrides()
        except Exception:
            err = distconf_lib.DistConf_GetLastError()
            if err:
                self.logger.warning(err.decode('utf-8'))

    # -----------------------------------------------------------------------------------------------

    def sync(self) -> bool:
        """Synchronizes configuration state with the remote Config Server via the bridge."""
        distconf_lib = _get_distconf_lib()
        if not self._handle or not distconf_lib:
            return False
        try:
            res = distconf_lib.DistConf_Sync(self._handle) != 0
            self._sync_from_bridge()
            return res
        except Exception as e:
            self.logger.warning(f"{self.Name} : sync failed: {e}")
            return False

    # -----------------------------------------------------------------------------------------------

    def lookup(self, section: str, key: str) -> typeOptional[str]:
        """Exact presence lookup distinguishing missing keys (None) from present empty-string values ('')."""
        distconf_lib = _get_distconf_lib()
        if self._handle and distconf_lib:
            res_ptr = distconf_lib.DistConf_Get(self._handle, section.encode('utf-8'), key.encode('utf-8'))
            val = ffi_ptr_to_str(distconf_lib, res_ptr)
            if val is not None:
                return val
            if hasattr(distconf_lib, "DistConf_GetLastErrorCode"):
                code = int(distconf_lib.DistConf_GetLastErrorCode())
                if code == DISTCONF_ERR_KEY_NOT_FOUND:
                    return None
                err = distconf_lib.DistConf_GetLastError()
                err_msg = err.decode('utf-8') if err else f"error code {code}"
                raise RuntimeError(f"{self.Name} : lookup({section!r}, {key!r}) failed: {err_msg}")
            return None

        sect = self.data.get(section)
        if isinstance(sect, dict) and key in sect:
            raw_val = sect[key]
            return "" if raw_val is None else str(raw_val)
        return None

    # -----------------------------------------------------------------------------------------------

    def get_config(self, section: str, key: str, default: typeAny = None) -> typeAny:
        """Retrieves a value from the bridge or local data."""
        distconf_lib = _get_distconf_lib()
        if self._handle and distconf_lib:
            res_ptr = distconf_lib.DistConf_Get(self._handle, section.encode('utf-8'), key.encode('utf-8'))
            val = ffi_ptr_to_str(distconf_lib, res_ptr)
            if val is not None:
                return val

        # Fallback to local data
        sect = self.data.get(section, {})
        return sect.get(key, default)

    # -----------------------------------------------------------------------------------------------

    def get_capability(self, capability: str, default: typeAny = None) -> typeDict[str, typeAny]:
        """Returns the dictionary for a named capability from the 'capabilities' section."""
        caps = self.data.get("capabilities")
        if isinstance(caps, dict) and capability in caps:
            val = caps.get(capability)
            if isinstance(val, dict):
                svc_name = self.get_service_name()
                if svc_name and not self._is_own_capability(capability):
                    promoted = dict(val)
                    adv_ip = promoted.get("advertise_ip")
                    if self._is_concrete_host(adv_ip):
                        trimmed_adv = adv_ip.strip()
                        promoted["ip"] = trimmed_adv
                        for sub_key in ("grpc_ip", "rest_ip"):
                            existing = promoted.get(sub_key)
                            if isinstance(existing, str) and existing.strip() in ("0.0.0.0", "::"):
                                promoted[sub_key] = trimmed_adv
                    adv_grpc = promoted.get("advertise_grpc_ip")
                    if self._is_concrete_host(adv_grpc):
                        promoted["grpc_ip"] = adv_grpc.strip()
                    adv_rest = promoted.get("advertise_rest_ip")
                    if self._is_concrete_host(adv_rest):
                        promoted["rest_ip"] = adv_rest.strip()
                    return promoted
                return val
        return default if default is not None else {}

    # -----------------------------------------------------------------------------------------------

    def get_local(self, key: str, default: typeAny = None) -> typeAny:
        """
        Returns a value from the 'local' configuration section.
        Supports nested lookups using dot notation (e.g., "database.host").
        """
        local_data = self.data.get("local")
        if local_data is None:
            return default

        parts = key.split(".")
        current = local_data
        for part in parts:
            if isinstance(current, dict):
                current = current.get(part)
                if current is None:
                    return default
            else:
                return default
        return current

    # -----------------------------------------------------------------------------------------------

    def get_local_tls_config(self, service_key: str = "") -> LocalTLSConfig:
        """
        Resolves service-private X.509 TLS/mTLS paths strictly from local:.
        Precedence: local.<service_key>.tls (exact, then '-'/'_' normalized) -> local.tls.
        """
        trimmed_key = service_key.strip() if isinstance(service_key, str) else ""
        if trimmed_key:
            candidates = [f"{trimmed_key}.tls"]
            under = trimmed_key.replace("-", "_")
            if under != trimmed_key:
                candidates.append(f"{under}.tls")
            dash = trimmed_key.replace("_", "-")
            if dash != trimmed_key:
                candidates.append(f"{dash}.tls")

            for key in candidates:
                cfg = extract_local_tls_config(self.get_local(key))
                if not cfg.is_empty():
                    return cfg

        return extract_local_tls_config(self.get_local("tls"))

    # -----------------------------------------------------------------------------------------------

    def unmarshal_local(self, target: typeAny) -> typeAny:
        """
        Unmarshals the 'local' configuration section into a target type or instance.
        Parity with Go's UnmarshalLocal.
        """
        local_data = self.data.get("local")
        if not local_data:
            raise ValueError(f"{self.Name} : No local configuration found")

        raw_json = jsonDumps(local_data)
        data = jsonLoads(raw_json)

        if isinstance(target, type):
            # If target is a class (e.g. a dataclass), instantiate it
            return target(**data)
        else:
            # If target is an existing instance, update its attributes
            for k, v in data.items():
                setattr(target, k, v)
            return target

    # -----------------------------------------------------------------------------------------------

    def set_logger(self, logger: typeAny) -> None:
        """Updates the logger after instantiation."""
        self.logger = ensure_safe_logger(logger)

    # -----------------------------------------------------------------------------------------------

    def on_live_conf_update(self, callback: typeCallable[[typeDict[str, typeAny]], None]) -> None:
        """Registers a callback for live configuration updates (Dynamic Fleet Config)."""
        distconf_lib = _get_distconf_lib()
        if not self._handle or not distconf_lib:
            self.logger.warning(f"{self.Name} : Live updates not supported (no bridge)")
            return

        def _bridge_cb(handle: int, json_data: bytes) -> None:
            try:
                data = jsonLoads(json_data.decode('utf-8'))
                self._sync_from_bridge()  # Keep local data in sync before callback reads AppConfig
                callback(data)
            except Exception as e:
                self.logger.error(f"{self.Name} : Live update callback failed: {e}")

        self._callback_refs["live"] = CALLBACK_TYPE(_bridge_cb)
        distconf_lib.DistConf_OnLiveConfUpdate(self._handle, self._callback_refs["live"])

    # -----------------------------------------------------------------------------------------------

    def on_registry_update(self, callback: typeCallable[[typeDict[str, typeAny]], None]) -> None:
        """Registers a callback for service registry changes (Service Discovery)."""
        distconf_lib = _get_distconf_lib()
        if not self._handle or not distconf_lib:
            self.logger.warning(f"{self.Name} : Registry updates not supported (no bridge)")
            return

        def _bridge_cb(handle: int, json_data: bytes) -> None:
            try:
                data = jsonLoads(json_data.decode('utf-8'))
                callback(data)
                self._sync_from_bridge()
            except Exception as e:
                self.logger.error(f"{self.Name} : Registry update callback failed: {e}")

        self._callback_refs["registry"] = CALLBACK_TYPE(_bridge_cb)
        distconf_lib.DistConf_OnRegistryUpdate(self._handle, self._callback_refs["registry"])

    # -----------------------------------------------------------------------------------------------

    def on_update(self, callback: typeCallable[[typeDict[str, typeAny]], None]) -> None:
        """Deprecated: Use on_live_conf_update(). Semantic alias for backward compatibility."""
        self.on_live_conf_update(callback)

    # -----------------------------------------------------------------------------------------------

    def share_config(self, payload: typeDict[str, typeAny]) -> bool:
        """Shares service configuration with the ecosystem."""
        distconf_lib = _get_distconf_lib()
        if not self._handle or not distconf_lib:
            return False
        try:
            return distconf_lib.DistConf_ShareConfig(self._handle, jsonDumps(payload).encode('utf-8')) != 0
        except Exception as e:
            self.logger.error(f"{self.Name} : ShareConfig failed: {e}")
            return False

    # -----------------------------------------------------------------------------------------------

    def close(self) -> None:
        """Releases the underlying DistConf handle."""
        distconf_lib = _get_distconf_lib()
        if hasattr(self, "_handle") and self._handle and distconf_lib:
            distconf_lib.DistConf_Close(self._handle)
            self._handle = None

    # -----------------------------------------------------------------------------------------------

    def __del__(self) -> None:
        self.close()

    # -----------------------------------------------------------------------------------------------

    def validate_unique_ports(self) -> None:
        validate_unique_ports_for_config(self)
