#!/usr/bin/env python
# coding:utf-8

"""
ESSENTIAL PROCESS:
Unit tests verifying polyglot NATS auto-mTLS configuration resolution from AppConfig.

DATA FLOW:
1. Constructs local 127.0.0.1 and remote/Docker AppConfig-like payloads with temp PEM files.
2. Calls build_nats_config_from_app_config and asserts plaintext vs mTLS activation rules.

KEY PARAMETERS:
- tmp_path: Pytest temporary directory holding ephemeral dummy PEM files.
"""

from pathlib import Path as pathlibPath

from microservice_toolbox.messaging import build_nats_config_from_app_config

# -----------------------------------------------------------------------------------------------


def test_build_nats_config_local_127_0_0_1_stays_plaintext(tmp_path: pathlibPath) -> None:
    ca_file = tmp_path / "ca.crt"
    cert_file = tmp_path / "rag-engine.crt"
    key_file = tmp_path / "rag-engine.key"
    for p in (ca_file, cert_file, key_file):
        p.write_text("dummy", encoding="utf-8")

    cfg_dict = {
        "common": {"name": "rag-engine"},
        "capabilities": {
            "nats": {
                "ip": "127.0.0.1",
                "port": "4222",
                "servers": ["nats://127.0.0.1:4222"],
                "tls": {"enabled": False},
            }
        },
        "local": {
            "rag_engine": {
                "tls": {
                    "ca_file": str(ca_file),
                    "cert_file": str(cert_file),
                    "key_file": str(key_file),
                }
            }
        },
    }

    nats_cfg = build_nats_config_from_app_config(cfg_dict, default_client_id="rag-engine-delta-sync")
    assert nats_cfg is not None
    assert nats_cfg.tls is not None
    assert nats_cfg.tls.enabled is False
    assert nats_cfg.tls.cert_file == str(cert_file)


# -----------------------------------------------------------------------------------------------


def test_build_nats_config_remote_host_auto_enables_mtls(tmp_path: pathlibPath) -> None:
    ca_file = tmp_path / "ca.crt"
    cert_file = tmp_path / "squad-agent.crt"
    key_file = tmp_path / "squad-agent.key"
    for p in (ca_file, cert_file, key_file):
        p.write_text("dummy", encoding="utf-8")

    cfg_dict = {
        "common": {"name": "squad-agent"},
        "capabilities": {
            "nats": {
                "ip": "nats-server",
                "port": "4222",
                "servers": ["nats://nats-server:4222"],
            }
        },
        "local": {
            "tls": {
                "ca_file": str(ca_file),
                "cert_file": str(cert_file),
                "key_file": str(key_file),
            }
        },
    }

    nats_cfg = build_nats_config_from_app_config(cfg_dict, default_client_id="python_agent_squad")
    assert nats_cfg is not None
    assert nats_cfg.tls is not None
    assert nats_cfg.tls.enabled is True
    assert nats_cfg.tls.verify_client is True
    assert nats_cfg.tls.ca_file == str(ca_file)
    assert nats_cfg.tls.cert_file == str(cert_file)
    assert nats_cfg.tls.key_file == str(key_file)
