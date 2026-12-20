#!/usr/bin/env python
# coding:utf-8

"""
ESSENTIAL PROCESS:
Executes the shared polyglot behavioral contract specifications in specs/
(ownership.yaml and test-vectors/*.json) against the Python microservice-toolbox SDK.

DATA FLOW:
specs/ownership.yaml + specs/test-vectors/*.json -> Python SDK calls -> Conformance assertions

KEY PARAMETERS:
- SPECS_DIR: Repository root specs/ directory containing ownership map and test vectors.
"""

from json import loads as jsonLoads
from pathlib import Path as pathPath
from threading import Event as threadingEvent
from time import sleep as timeSleep
from typing import Any as typeAny
from unittest.mock import MagicMock as mockMagicMock

from pytest import raises as pytestRaises
from yaml import safe_load as yamlSafeLoad

from microservice_toolbox import wiretap
from microservice_toolbox.config import loader as cfg_loader
from microservice_toolbox.conn_manager import DeliveryUnknownError, NetworkManager
from microservice_toolbox.lifecycle import LifecycleManager

# -----------------------------------------------------------------------------------------------

SPECS_DIR = pathPath(__file__).resolve().parents[2] / "specs"


def _load_vector(name: str) -> typeAny:
    return jsonLoads((SPECS_DIR / "test-vectors" / name).read_text(encoding="utf-8"))


# -----------------------------------------------------------------------------------------------


def test_specs_ownership_map_valid() -> None:
    doc = yamlSafeLoad((SPECS_DIR / "ownership.yaml").read_text(encoding="utf-8"))
    assert doc["schema_version"] == 1
    assert doc["architecture"] == "standards-first-thin-adapter"
    responsibilities = doc["responsibilities"]
    for key in (
        "tcp_framing_tls_handshake",
        "reliable_udp_delivery",
        "connection_retry_policy",
        "config_resolution_live_sync",
        "lifecycle_shutdown",
        "wiretap_telemetry",
    ):
        assert key in responsibilities
        entry = responsibilities[key]
        assert entry["owner"]
        assert entry["toolbox_role"]
        assert entry["layer"] >= 2
        assert len(entry["forbidden_duplication"]) >= 1
    assert responsibilities["tcp_framing_tls_handshake"]["owner"] == "safe-socket"
    assert responsibilities["config_resolution_live_sync"]["owner"] == "distributed-config"


# -----------------------------------------------------------------------------------------------


def test_specs_transport_retry_and_delivery_outcomes() -> None:
    vec = _load_vector("transport_retry.json")

    for tc in vec["retry_attempt_cases"]:
        attempts = {"n": 0}
        nm = NetworkManager(max_retries=tc["max_attempts"], base_delay_ms=1, max_delay_ms=2, jitter=0.0)

        def _fake_dial(*_args: typeAny, fail_count: int = tc["fail_count"], **_kwargs: typeAny):
            attempts["n"] += 1
            if attempts["n"] <= fail_count:
                raise ConnectionRefusedError("dial failed")
            return mockMagicMock()

        nm.establish_connection = _fake_dial
        if tc["expect_success"]:
            conn = nm.connect_with_retry("127.0.0.1", "1", "", "tcp")
            assert conn is not None
        else:
            with pytestRaises(Exception):
                nm.connect_with_retry("127.0.0.1", "1", "", "tcp")
        assert attempts["n"] == tc["expected_attempts"], tc["name"]

    bc = vec["backoff_ceiling_case"]
    nm_bo = NetworkManager(
        base_delay_ms=bc["base_delay_ms"],
        max_delay_ms=bc["max_delay_ms"],
        backoff=bc["multiplier"],
        jitter=bc["jitter"],
    )
    for attempt in range(bc["max_probe_attempt"] + 1):
        assert nm_bo.get_next_delay(attempt) <= bc["max_delay_ms"] / 1000.0

    # DELIVERY_UNKNOWN forbids automatic replay
    class _PartialError(RuntimeError):
        status = 2
        bytes_written = 4

    mock_sock = mockMagicMock()
    mock_sock.send.side_effect = _PartialError("DELIVERY_UNKNOWN: mid-frame reset")
    dials = {"n": 0}
    nm_du = NetworkManager(max_retries=3, base_delay_ms=1, max_delay_ms=2, jitter=0.0)

    def _dial_once(*_args: typeAny, **_kwargs: typeAny):
        dials["n"] += 1
        return mock_sock

    nm_du.establish_connection = _dial_once
    mc = nm_du.connect_blocking("127.0.0.1", "1", "", "tcp")
    with pytestRaises(DeliveryUnknownError):
        mc.write(b"non-idempotent-order")
    assert mock_sock.send.call_count == 1
    assert dials["n"] == 1
    assert mock_sock.close.call_count == 1


# -----------------------------------------------------------------------------------------------


def test_specs_config_modes_and_status(tmp_path: pathPath, monkeypatch: typeAny) -> None:
    vec = _load_vector("config_modes.json")
    cfg_file = tmp_path / "config.yaml"
    cfg_file.write_text(
        "common:\n  name: spec-py-svc\ncapabilities:\n  spec_py_svc:\n    ip: '127.0.0.1'\n    port: '19912'\n",
        encoding="utf-8",
    )
    monkeypatch.setenv("CONFIG_PATH", str(cfg_file))
    monkeypatch.delenv("BASTIEN_ALLOW_NATIVE_CONFIG_FALLBACK", raising=False)
    monkeypatch.setattr(cfg_loader, "lib", None)

    for tc in vec["mode_cases"]:
        monkeypatch.setenv("CONFIG_MODE", tc["config_mode"])
        if tc["expect_error"]:
            with pytestRaises((ValueError, RuntimeError)):
                cfg_loader.load_config(tc["profile"], input_args=[])
        else:
            ac = cfg_loader.load_config(tc["profile"], input_args=[])
            st = ac.get_status()
            assert st.ready is True
            assert st.mode == tc["expected_mode"], tc["name"]
            assert st.remote_sync == tc["expected_remote_sync"], tc["name"]


# -----------------------------------------------------------------------------------------------


def test_specs_wiretap_multi_instance_and_bounds() -> None:
    vec = _load_vector("wiretap_aggregation.json")
    wiretap.reset()
    wiretap.set_enabled(True)
    wiretap.set_reporter_ttl(15.0)
    try:
        mc = vec["multi_instance_case"]
        for inst in mc["instances"]:
            wiretap.merge_remote_payload({
                "reporter": mc["service_id"],
                "service_id": mc["service_id"],
                "instance_id": inst["instance_id"],
                "enabled": True,
                "edges": [{
                    "source": mc["service_id"],
                    "target": mc["target"],
                    "protocol": mc["protocol"],
                    "framing": mc["framing"],
                    "active_conns": inst["active_conns"],
                    "total_frames": inst["total_frames"],
                    "total_bytes": inst["total_bytes"],
                    "total_errors": inst["total_errors"],
                }],
            })
        snap = wiretap.snapshot()
        assert len(snap) == 1
        assert snap[0]["active_conns"] == mc["expected_initial"]["active_conns"]
        assert snap[0]["total_frames"] == mc["expected_initial"]["total_frames"]
        assert snap[0]["total_bytes"] == mc["expected_initial"]["total_bytes"]
        assert snap[0]["total_errors"] == mc["expected_initial"]["total_errors"]

        ru = mc["restart_update"]
        wiretap.merge_remote_payload({
            "reporter": mc["service_id"],
            "service_id": mc["service_id"],
            "instance_id": ru["instance_id"],
            "enabled": True,
            "edges": [{
                "source": mc["service_id"],
                "target": mc["target"],
                "protocol": mc["protocol"],
                "framing": mc["framing"],
                "active_conns": ru["active_conns"],
                "total_frames": ru["total_frames"],
                "total_bytes": ru["total_bytes"],
                "total_errors": ru["total_errors"],
            }],
        })
        snap2 = wiretap.snapshot()
        assert snap2[0]["active_conns"] == mc["expected_after_restart"]["active_conns"]
        assert snap2[0]["total_frames"] == mc["expected_after_restart"]["total_frames"]
        assert snap2[0]["total_bytes"] == mc["expected_after_restart"]["total_bytes"]
        assert snap2[0]["total_errors"] == mc["expected_after_restart"]["total_errors"]

        wiretap.reset()
        cap = vec["max_reporters_case"]
        for i in range(cap["insert_count"]):
            wiretap.merge_remote_payload({
                "reporter": "worker_pool",
                "service_id": "worker_pool",
                "instance_id": f"worker_pool@host:{i}:nonce",
                "enabled": True,
                "edges": [{
                    "source": f"src_{i}",
                    "target": "db",
                    "protocol": "TCP",
                    "active_conns": 1,
                    "total_frames": 1,
                }],
            })
        assert len(wiretap.snapshot()) <= cap["expected_max_retained"]
    finally:
        wiretap.reset()


# -----------------------------------------------------------------------------------------------


def test_specs_lifecycle_shutdown_contract() -> None:
    vec = _load_vector("lifecycle_shutdown.json")

    lm = LifecycleManager()
    order = []
    for name in vec["lifo_order_case"]["register_order"]:
        assert lm.register(name, lambda n=name: order.append(n)) is True
    lm.execute_cleanups()
    lm.execute_cleanups()
    assert order == vec["lifo_order_case"]["expected_execution_order"]
    assert lm.register("late_hook", lambda: order.append("late")) is False

    tc = vec["cooperative_timeout_case"]
    lm_to = LifecycleManager(hook_timeout=tc["hook_timeout_ms"] / 1000.0)
    cancel_seen = threadingEvent()
    next_ran = threadingEvent()

    lm_to.register("runs_after_timeout", lambda: next_ran.set())

    def _blocking_hook(cancel_ev: threadingEvent) -> None:
        if cancel_ev.wait(timeout=tc["blocking_hook_sleep_ms"] / 1000.0):
            cancel_seen.set()

    assert lm_to.register_with_cancel("blocking_hook", _blocking_hook) is True
    lm_to.execute_cleanups()
    assert cancel_seen.wait(timeout=0.3) is tc["expect_cancel_signaled"]
    assert next_ran.is_set() is tc["expect_subsequent_hook_executed"]
    timeSleep(0.01)
