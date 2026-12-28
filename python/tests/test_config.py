import os

import pytest
import yaml

from microservice_toolbox.config import LocalTLSConfig
from microservice_toolbox.config.loader import AppConfig, load_config

# ---- Deep Merge ----

def test_app_config_deep_merge():
    dst = {"a": 1, "b": {"c": 2}}
    src = {"b": {"d": 3}, "e": 4}

    AppConfig.deep_merge(dst, src)

    assert dst["a"] == 1
    assert dst["e"] == 4
    assert dst["b"]["c"] == 2
    assert dst["b"]["d"] == 3


# ---- Config Loading ----

def test_load_config_factory(tmp_path):
    """Verify the load_config() factory function works (Go LoadConfig parity)."""
    config_file = tmp_path / "test_factory.yaml"
    yaml.dump({"common": {"name": "factory-app"}}, open(config_file, "w"))

    old_cwd = os.getcwd()
    os.chdir(tmp_path)
    try:
        ac = load_config("test_factory", input_args=[])
        assert isinstance(ac, AppConfig)
        assert ac.profile == "test_factory"
    finally:
        os.chdir(old_cwd)


def test_app_config_loading_and_addresses(tmp_path):
    """Verify loading, get_listen_addr, and get_grpc_listen_addr."""
    config_file = tmp_path / "standalone_load.yaml"
    config_data = {
        "common": {"name": "test-app"},
        "capabilities": {
            "test-service": {
                "ip": "1.2.3.4", "port": "8080",
                "grpc_ip": "1.2.3.4", "grpc_port": "8081",
            }
        },
    }
    yaml.dump(config_data, open(config_file, "w"))

    old_cwd = os.getcwd()
    os.chdir(tmp_path)
    try:
        ac = load_config("standalone_load", input_args=[])
        assert ac.profile == "standalone_load"
        assert ac.get_listen_addr("test-service") == "1.2.3.4:8080"
        assert ac.get_grpc_listen_addr("test-service") == "1.2.3.4:8081"
    finally:
        os.chdir(old_cwd)


def test_app_config_missing_file(tmp_path, monkeypatch):
    """Verify FileNotFoundError on missing profile (no bridge fallback)."""
    monkeypatch.chdir(tmp_path)
    monkeypatch.delenv("CONFIG_PATH", raising=False)
    monkeypatch.delenv("SHARED_CONFIG_PATH", raising=False)
    with pytest.raises(FileNotFoundError):
        load_config("non-existent-profile", input_args=[])


def test_grpc_missing_raises(tmp_path):
    """Verify get_grpc_listen_addr raises when grpc_ip/grpc_port are absent (Go parity)."""
    config_file = tmp_path / "standalone_grpc.yaml"
    yaml.dump({"capabilities": {"svc": {"ip": "1.2.3.4", "port": "8080"}}}, open(config_file, "w"))

    old_cwd = os.getcwd()
    os.chdir(tmp_path)
    try:
        ac = load_config("standalone_grpc", input_args=[])
        with pytest.raises(ValueError):
            ac.get_grpc_listen_addr("svc")
    finally:
        os.chdir(old_cwd)


def test_address_resolution_and_fallback(tmp_path):
    """Verify primary, gRPC, and REST address resolution with ip fallback."""
    config_file = tmp_path / "standalone_addr.yaml"
    data = {
        "capabilities": {
            "full_svc": {
                "ip": "10.0.0.1",
                "port": "8000",
                "grpc_ip": "10.0.0.2",
                "grpc_port": "8001",
                "rest_ip": "10.0.0.3",
                "rest_port": "8002",
            },
            "fallback_svc": {
                "ip": "10.0.0.1",
                "port": "9000",
                "grpc_port": "9001",
                "rest_port": "9002",
            },
        }
    }
    yaml.dump(data, open(config_file, "w"))

    old_cwd = os.getcwd()
    os.chdir(tmp_path)
    try:
        ac = load_config("standalone_addr", input_args=[])
        assert ac.get_listen_addr("full_svc") == "10.0.0.1:8000"
        assert ac.get_grpc_listen_addr("full_svc") == "10.0.0.2:8001"
        assert ac.get_rest_addr("full_svc") == "10.0.0.3:8002"

        # Fallback to ip
        assert ac.get_listen_addr("fallback_svc") == "10.0.0.1:9000"
        assert ac.get_grpc_listen_addr("fallback_svc") == "10.0.0.1:9001"
        assert ac.get_rest_addr("fallback_svc") == "10.0.0.1:9002"
    finally:
        os.chdir(old_cwd)


# ---- Decryption ----

def test_decrypt_secret_plaintext_passthrough(tmp_path):
    """Verify plaintext strings pass through unchanged."""
    config_file = tmp_path / "plain.yaml"
    yaml.dump({"common": {"name": "plain"}}, open(config_file, "w"))

    old_cwd = os.getcwd()
    os.chdir(tmp_path)
    try:
        ac = load_config("plain", input_args=[])
        assert ac.decrypt_secret("normal_pass") == "normal_pass"
        assert ac.decrypt_secret("") == ""
        assert ac.decrypt_secret("ENC(no-closing-paren") == "ENC(no-closing-paren"
        assert ac.decrypt_secret("not-ENC(data)") == "not-ENC(data)"
    finally:
        os.chdir(old_cwd)


def test_decrypt_secret_enc_raises(tmp_path):
    """Verify ENC(...) block raises ValueError when decryption fails."""
    config_file = tmp_path / "test_decrypt.yaml"
    yaml.dump({"password": "ENC(dummy)"}, open(config_file, "w"))

    old_cwd = os.getcwd()
    os.chdir(tmp_path)
    try:
        ac = load_config("test_decrypt", input_args=[])

        # Raw data is preserved
        assert ac.data["password"] == "ENC(dummy)"

        # Valid ENC() block but dummy content → must raise
        with pytest.raises(ValueError):
            ac.decrypt_secret("ENC(dummy)")
    finally:
        os.chdir(old_cwd)


# ---- Local Config ----

def test_get_local(tmp_path):
    """Verify get_local() returns values from the 'local' YAML section."""
    config_file = tmp_path / "test_local.yaml"
    data = {
        "local": {
            "local_setting": "value_xyz",
            "nested": {
                "val": 123,
                "key": "nested_value"
            }
        }
    }
    yaml.dump(data, open(config_file, "w"))

    old_cwd = os.getcwd()
    os.chdir(tmp_path)
    try:
        ac = load_config("test_local", input_args=[])
        assert ac.get_local("local_setting") == "value_xyz"
        assert ac.get_local("nested.val") == 123
        assert ac.get_local("nested.key") == "nested_value"
        assert ac.get_local("nested.missing") is None
        assert ac.get_local("missing") is None

        # Test default value support
        assert ac.get_local("missing", "default_val") == "default_val"
        assert ac.get_local("nested.missing", 999) == 999
        assert ac.get_local("local_setting", "ignored") == "value_xyz"
    finally:
        os.chdir(old_cwd)


def test_get_local_empty(tmp_path):
    """Verify get_local() returns None when no local section exists."""
    config_file = tmp_path / "no-local.yaml"
    yaml.dump({"common": {"name": "test"}}, open(config_file, "w"))

    old_cwd = os.getcwd()
    os.chdir(tmp_path)
    try:
        ac = load_config("no-local", input_args=[])
        assert ac.get_local("anything") is None
    finally:
        os.chdir(old_cwd)


def test_unmarshal_local(tmp_path):
    """Verify unmarshal_local() maps the local section to a class."""
    config_file = tmp_path / "unmarshal.yaml"
    yaml.dump({"local": {"local_setting": "value_xyz", "item_count": 5}}, open(config_file, "w"))

    class MyConfig:
        def __init__(self, local_setting=None, item_count=0):
            self.local_setting = local_setting
            self.item_count = item_count

    old_cwd = os.getcwd()
    os.chdir(tmp_path)
    try:
        ac = load_config("unmarshal", input_args=[])

        # Test instantiating a type
        cfg = ac.unmarshal_local(MyConfig)
        assert cfg.local_setting == "value_xyz"
        assert cfg.item_count == 5

        # Test updating an existing instance
        cfg2 = MyConfig()
        ac.unmarshal_local(cfg2)
        assert cfg2.local_setting == "value_xyz"
        assert cfg2.item_count == 5
    finally:
        os.chdir(old_cwd)


# ---- Set Logger ----

def test_set_logger(tmp_path):
    """Verify set_logger replaces the logger safely and restores the NoOpLogger singleton on None."""
    from microservice_toolbox.logger.logger import NoOpLogger, PythonLogger

    config_file = tmp_path / "logger.yaml"
    yaml.dump({"common": {"name": "logger-test"}}, open(config_file, "w"))

    old_cwd = os.getcwd()
    os.chdir(tmp_path)
    try:
        ac = load_config("logger", input_args=[])
        custom = PythonLogger("custom-config-logger")
        ac.set_logger(custom)
        assert ac.logger is custom

        # Setting None restores the shared NoOpLogger singleton without crashing
        ac.set_logger(None)
        assert isinstance(ac.logger, NoOpLogger)
        assert ac.logger is not custom
    finally:
        os.chdir(old_cwd)


# ---- CLI Override Scope ----

def test_cli_override_targets_single_capability(tmp_path):
    """Verify CLI --host/--port overrides only the target capability (Go parity)."""
    config_file = tmp_path / "standalone_cli.yaml"
    yaml.dump({
        "common": {"name": "my-svc"},
        "capabilities": {
            "my-svc": {"ip": "0.0.0.0", "port": "9000"},
            "other-svc": {"ip": "0.0.0.0", "port": "9010"},
        },
    }, open(config_file, "w"))

    old_cwd = os.getcwd()
    os.chdir(tmp_path)
    try:
        ac = load_config("standalone_cli", input_args=["--host", "10.0.0.1", "--port", "5555"])

        # Target capability (my-svc from common.name) should be overridden
        assert ac.get_listen_addr("my-svc") == "10.0.0.1:5555"

        # Other capability should NOT be affected
        assert ac.get_listen_addr("other-svc") == "0.0.0.0:9010"
    finally:
        os.chdir(old_cwd)


# ---- Env Expansion ----

def test_env_expansion(tmp_path):
    """Verify ${VAR:default} and ${VAR:-default} expansion in YAML loading."""
    config_file = tmp_path / "test_env.yaml"
    yaml.dump({
        "local": {
            "host": "${TEST_HOST:localhost}",
            "port": "${TEST_PORT:8080}",
            "rg_port": "${RG_PORT:-8090}",
            "auto_repair": "${AUTO_REPAIR_ENABLED:-true}",
        }
    }, open(config_file, "w"))

    os.environ["TEST_HOST"] = "127.0.0.5"
    for k in ("TEST_PORT", "RG_PORT", "AUTO_REPAIR_ENABLED"):
        if k in os.environ:
            del os.environ[k]

    old_cwd = os.getcwd()
    os.chdir(tmp_path)
    try:
        ac = load_config("test_env", input_args=[])
        assert ac.get_local("host") == "127.0.0.5"
        # YAML parses 8080 as int unless quoted
        assert int(ac.get_local("port")) == 8080
        assert int(ac.get_local("rg_port")) == 8090
        assert ac.get_local("auto_repair") is True
    finally:
        os.chdir(old_cwd)


def test_cli_docker_guard_uses_docker_env_var(monkeypatch):
    from microservice_toolbox.config.args import parse_cli_args

    monkeypatch.delenv("DOCKER_ENV", raising=False)
    native_args = parse_cli_args(input_args=["--host", "10.0.0.1", "--port", "5555"])
    assert native_args.host == "10.0.0.1"
    assert native_args.port == 5555

    monkeypatch.setenv("DOCKER_ENV", "true")
    docker_args = parse_cli_args(input_args=["--host", "10.0.0.1", "--port", "5555"])
    assert docker_args.host is None
    assert docker_args.port is None


# ---- Local TLS Config ----

def test_local_tls_config_should_verify_client():
    empty = LocalTLSConfig()
    assert empty.is_empty() is True
    assert empty.should_verify_client() is False

    ca_only = LocalTLSConfig(ca_file="  /tmp/ca.crt  ")
    assert ca_only.is_empty() is False
    assert ca_only.should_verify_client() is True

    explicit_false = LocalTLSConfig(ca_file="/tmp/ca.crt", verify_client=False)
    assert explicit_false.is_empty() is False
    assert explicit_false.should_verify_client() is False

    explicit_true = LocalTLSConfig(verify_client=True)
    assert explicit_true.is_empty() is False
    assert explicit_true.should_verify_client() is True


def test_get_local_tls_config_precedence_and_normalization(tmp_path):
    config_file = tmp_path / "tls_precedence.yaml"
    data = {
        "capabilities": {
            "tele_remote": {
                "tls": {
                    "cert_file": "/cap/should-be-ignored.crt",
                    "key_file": "/cap/should-be-ignored.key",
                    "ca_file": "/cap/ca.crt",
                }
            }
        },
        "local": {
            "tls": {
                "cert_file": "/local/default.crt",
                "key_file": "/local/default.key",
                "ca_file": "/local/ca.crt",
            },
            "tele-remote": {
                "tls": {
                    "cert_file": "  /local/tele.crt  ",
                    "key_file": "  /local/tele.key  ",
                    "ca_file": "  /local/tele-ca.crt ",
                    "verify_client": "false",
                }
            },
            "watchdog_agent": {
                "tls": {
                    "cert_file": "/local/wd.crt",
                    "key_file": "/local/wd.key",
                    "ca_file": "/local/wd-ca.crt",
                    "verify_client": "TRUE",
                }
            },
        },
    }
    with open(config_file, "w") as f:
        yaml.dump(data, f)

    old_cwd = os.getcwd()
    os.chdir(tmp_path)
    try:
        ac = load_config("tls_precedence", input_args=[])

        tele_cfg = ac.get_local_tls_config("tele_remote")
        assert tele_cfg.cert_file == "/local/tele.crt"
        assert tele_cfg.key_file == "/local/tele.key"
        assert tele_cfg.ca_file == "/local/tele-ca.crt"
        assert tele_cfg.verify_client is False
        assert tele_cfg.should_verify_client() is False

        wd_cfg = ac.get_local_tls_config("watchdog-agent")
        assert wd_cfg.cert_file == "/local/wd.crt"
        assert wd_cfg.verify_client is True
        assert wd_cfg.should_verify_client() is True

        fallback_cfg = ac.get_local_tls_config("unknown-service")
        assert fallback_cfg.cert_file == "/local/default.crt"
        assert fallback_cfg.key_file == "/local/default.key"
        assert fallback_cfg.ca_file == "/local/ca.crt"
        assert fallback_cfg.verify_client is None
        assert fallback_cfg.should_verify_client() is True

        empty_key_cfg = ac.get_local_tls_config("")
        assert empty_key_cfg.cert_file == "/local/default.crt"
    finally:
        os.chdir(old_cwd)


def test_get_local_tls_config_never_reads_capabilities(tmp_path):
    config_file = tmp_path / "tls_cap_only.yaml"
    data = {
        "capabilities": {
            "tele_remote": {
                "tls": {
                    "cert_file": "/cap/cert.crt",
                    "key_file": "/cap/cert.key",
                    "ca_file": "/cap/ca.crt",
                }
            }
        }
    }
    with open(config_file, "w") as f:
        yaml.dump(data, f)

    old_cwd = os.getcwd()
    os.chdir(tmp_path)
    try:
        ac = load_config("tls_cap_only", input_args=[])
        cfg = ac.get_local_tls_config("tele_remote")
        assert cfg.is_empty() is True
        assert cfg.should_verify_client() is False
    finally:
        os.chdir(old_cwd)


def test_split_bind_and_advertise_host_discovery(tmp_path):
    """Verify own capability resolves bind_ip/ip while peer capability resolves advertise_ip."""
    own_file = tmp_path / "own_adv.yaml"
    peer_file = tmp_path / "peer_adv.yaml"
    shared_caps = {
        "notif_server": {
            "ip": "0.0.0.0",
            "bind_ip": "0.0.0.0",
            "advertise_ip": "100.64.0.22",
            "port": "1026",
            "grpc_port": "1027",
            "rest_port": "1029",
        }
    }
    with open(own_file, "w") as f:
        yaml.dump({"common": {"name": "notif-server"}, "capabilities": shared_caps}, f)
    with open(peer_file, "w") as f:
        yaml.dump({"common": {"name": "web-interface"}, "capabilities": shared_caps}, f)

    old_cwd = os.getcwd()
    os.chdir(tmp_path)
    try:
        own_ac = load_config("own_adv", input_args=[])
        assert own_ac.get_listen_addr("notif_server") == "0.0.0.0:1026"
        assert own_ac.get_grpc_listen_addr("notif_server") == "0.0.0.0:1027"
        assert own_ac.get_rest_addr("notif_server") == "0.0.0.0:1029"

        peer_ac = load_config("peer_adv", input_args=[])
        assert peer_ac.get_listen_addr("notif_server") == "100.64.0.22:1026"
        assert peer_ac.get_grpc_listen_addr("notif_server") == "100.64.0.22:1027"
        assert peer_ac.get_rest_addr("notif_server") == "100.64.0.22:1029"
        assert peer_ac.get_capability("notif_server")["ip"] == "100.64.0.22"
    finally:
        os.chdir(old_cwd)


def test_explicit_missing_config_path_and_malformed_yaml_fail_fast(tmp_path, monkeypatch):
    missing = tmp_path / "does_not_exist.yaml"
    monkeypatch.setenv("CONFIG_PATH", str(missing))
    with pytest.raises(FileNotFoundError, match="Explicit CONFIG_PATH"):
        load_config("standalone", input_args=[])

    bad_yaml = tmp_path / "malformed.yaml"
    bad_yaml.write_text("capabilities:\n  svc:\n    ip: [unterminated\n", encoding="utf-8")
    monkeypatch.setenv("CONFIG_PATH", str(bad_yaml))
    with pytest.raises(ValueError, match="Failed to parse YAML"):
        load_config("standalone", input_args=[])


def test_port_validation_rejects_non_numeric_and_out_of_range(tmp_path, monkeypatch):
    monkeypatch.delenv("CONFIG_PATH", raising=False)
    monkeypatch.delenv("SHARED_CONFIG_PATH", raising=False)

    bad_alpha = tmp_path / "bad_alpha.yaml"
    bad_alpha.write_text("capabilities:\n  svc:\n    ip: '127.0.0.1'\n    port: 'abc'\n", encoding="utf-8")
    monkeypatch.setenv("CONFIG_PATH", str(bad_alpha))
    with pytest.raises(ValueError, match="Invalid port"):
        load_config("standalone", input_args=[])

    bad_range = tmp_path / "bad_range.yaml"
    bad_range.write_text("capabilities:\n  svc:\n    ip: '127.0.0.1'\n    port: '70000'\n", encoding="utf-8")
    monkeypatch.setenv("CONFIG_PATH", str(bad_range))
    with pytest.raises(ValueError, match="out of TCP/UDP range"):
        load_config("standalone", input_args=[])


def test_production_requires_ffi_bridge_without_explicit_fallback(tmp_path, monkeypatch):
    from microservice_toolbox.config import loader as cfg_loader

    cfg_file = tmp_path / "production.yaml"
    cfg_file.write_text("common:\n  name: prod-svc\n", encoding="utf-8")
    monkeypatch.setenv("CONFIG_PATH", str(cfg_file))
    monkeypatch.delenv("BASTIEN_ALLOW_NATIVE_CONFIG_FALLBACK", raising=False)
    monkeypatch.setattr(cfg_loader, "lib", None)

    with pytest.raises(RuntimeError, match="libdistconf FFI bridge is mandatory"):
        load_config("production", input_args=[])

    monkeypatch.setenv("BASTIEN_ALLOW_NATIVE_CONFIG_FALLBACK", "true")
    ac = load_config("production", input_args=[])
    assert ac.get_service_name() == "prod-svc"


def test_sync_from_bridge_replaces_deleted_remote_keys_atomically(monkeypatch):
    import json
    from unittest.mock import MagicMock
    from microservice_toolbox.config import loader as cfg_loader

    ac = object.__new__(AppConfig)
    ac._handle = 42
    ac.logger = MagicMock()
    ac.data = {
        "common": {"name": "svc", "removed_key": "stale"},
        "capabilities": {
            "svc_a": {"ip": "127.0.0.1", "port": "8000"},
            "removed_svc": {"ip": "127.0.0.1", "port": "8001"},
        },
        "local": {"private_flag": True},
    }

    bridge_payload = json.dumps({
        "common": {"name": "svc"},
        "capabilities": {"svc_a": {"ip": "127.0.0.1", "port": "8000"}},
    })
    fake_lib = MagicMock()
    fake_lib.DistConf_GetFullConfig.return_value = bridge_payload
    monkeypatch.setattr(cfg_loader, "lib", fake_lib)
    monkeypatch.setattr(cfg_loader, "ffi_ptr_to_str", lambda _lib, val: val)

    ac._sync_from_bridge()

    assert "removed_svc" not in ac.data["capabilities"]
    assert "removed_key" not in ac.data["common"]
    assert ac.data["local"]["private_flag"] is True
