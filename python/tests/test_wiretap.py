#!/usr/bin/env python
# coding:utf-8

"""
ESSENTIAL PROCESS:
Unit tests for Python WireTap thread-safe telemetry store, sampling, and snapshot merge.
"""

from microservice_toolbox import wiretap


def test_wiretap_basic_sampling_and_merge():
    wiretap.reset()
    assert wiretap.is_enabled() is True

    wiretap.set_local_service("py-svc")
    assert wiretap.get_local_service() == "py_svc"
    wiretap.set_web_hub_url("http://127.0.0.1:5000/")
    assert wiretap.get_web_hub_url() == "http://127.0.0.1:5000"

    wiretap.record_event("py-svc", "nats-broker", "NATS", "raw", "events.tick", bytes_count=128)
    wiretap.record_event("py-svc", "nats-broker", "NATS", "NATS JetStream", "events.tick", bytes_count=256)
    snap = wiretap.snapshot()
    assert len(snap) == 1
    assert snap[0]["target"] == "nats"
    assert snap[0]["framing"] == "NATS JetStream"
    assert "last_payload" not in snap[0]["channels"][0]

    assert wiretap.should_sample(0) is True
    hits = sum(1 for _ in range(16) if wiretap.should_sample(0x3))
    assert hits == 4

    wiretap.merge_remote_snapshot([{
        "source": "ext-client",
        "target": "rag_mcp",
        "protocol": "SSE",
        "framing": "FastMCP",
        "active_conns": 1,
        "total_frames": 3,
        "total_bytes": 100,
        "total_errors": 0,
        "is_external": True,
        "channels": [{"channel": "mcp:tool:ping", "category": "mcp_tool", "direction": "inbound", "frames": 3, "bytes": 100}],
    }])
    assert len(wiretap.snapshot()) == 2
    wiretap.reset()


def test_wiretap_per_reporter_aggregation_restart_zero_conns_and_utf8_redaction():
    wiretap.reset()
    wiretap.set_enabled(True)

    wiretap.merge_remote_payload({
        "reporter": "worker_a",
        "enabled": True,
        "edges": [{
            "source": "worker_pool",
            "target": "log_server",
            "protocol": "SAFESOCKET",
            "framing": "SafeSocket/TCP",
            "active_conns": 2,
            "total_frames": 100,
            "total_bytes": 1000,
            "channels": [{"channel": "safesocket:frame", "frames": 100, "bytes": 1000}],
        }],
    })
    wiretap.merge_remote_payload({
        "reporter": "worker_b",
        "enabled": True,
        "edges": [{
            "source": "worker_pool",
            "target": "log_server",
            "protocol": "SAFESOCKET",
            "framing": "SafeSocket/TCP",
            "active_conns": 1,
            "total_frames": 80,
            "total_bytes": 800,
            "channels": [{"channel": "safesocket:frame", "frames": 80, "bytes": 800}],
        }],
    })

    snap = wiretap.snapshot()
    assert len(snap) == 1
    assert snap[0]["total_frames"] == 180
    assert snap[0]["active_conns"] == 3

    # Reporter A restarts (counter resets to 5) & closes connections (active_conns == 0)
    wiretap.merge_remote_payload({
        "reporter": "worker_a",
        "enabled": True,
        "edges": [{
            "source": "worker_pool",
            "target": "log_server",
            "protocol": "SAFESOCKET",
            "active_conns": 0,
            "total_frames": 5,
            "total_bytes": 50,
        }],
    })
    wiretap.merge_remote_payload({
        "reporter": "worker_b",
        "enabled": True,
        "edges": [{
            "source": "worker_pool",
            "target": "log_server",
            "protocol": "SAFESOCKET",
            "active_conns": 0,
            "total_frames": 80,
            "total_bytes": 800,
        }],
    })
    snap = wiretap.snapshot()
    assert snap[0]["total_frames"] == 85
    assert snap[0]["active_conns"] == 0

    # UTF-8 256-byte cap (200 * 2-byte 'é' = 400 UTF-8 bytes)
    utf8_capped = wiretap.sanitize_payload_summary("é" * 200)
    assert len(utf8_capped.encode("utf-8")) <= wiretap.MAX_PAYLOAD_SUMMARY_BYTES
    assert utf8_capped.endswith("...")

    # Expanded credential redaction
    redacted = wiretap.sanitize_payload_summary("Authorization: Bearer secret_jwt_123 password=my_pw api_key=sk_123 enc=ENC(xyz)")
    assert "secret_jwt_123" not in redacted
    assert "my_pw" not in redacted
    assert "sk_123" not in redacted
    assert "ENC([REDACTED])" in redacted

    # Cardinality cap routes excess channels into _overflow
    wiretap.reset()
    for i in range(wiretap.MAX_CHANNELS_PER_EDGE + 10):
        wiretap.record_event("svc_a", "svc_b", "NATS", "JetStream", channel=f"ch:{i:03d}")
    snap = wiretap.snapshot()
    ch_names = {c["channel"] for c in snap[0]["channels"]}
    assert wiretap.OVERFLOW_CHANNEL_NAME in ch_names
    assert len(ch_names) <= wiretap.MAX_CHANNELS_PER_EDGE + 1
    wiretap.reset()

