#!/usr/bin/env python
# coding:utf-8

"""
ESSENTIAL PROCESS:
Unit tests for Python WireTap thread-safe telemetry store, sampling, and snapshot merge.
"""

from microservice_toolbox import wiretap


def test_wiretap_basic_sampling_and_merge():
    wiretap.reset()
    wiretap.set_enabled(False)
    assert wiretap.is_enabled() is False
    wiretap.record_event("py-svc", "nats-broker", "NATS", "raw", "events.disabled", bytes_count=64)
    assert wiretap.snapshot() == []

    wiretap.set_enabled(True)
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
    wiretap.set_enabled(False)
    wiretap.reset()


def test_wiretap_startup_window_seq_ordering_and_json_redaction():
    import time

    wiretap.shutdown_reporter()
    wiretap.reset()
    try:
        # 1. JSON quoted secret key redaction
        redacted_json = wiretap.sanitize_payload_summary(
            '{"password":"secret123","api_key":"sk_live_abc","user":"bob"}'
        )
        assert "secret123" not in redacted_json
        assert "sk_live_abc" not in redacted_json
        assert '"user":"bob"' in redacted_json

        # 2. Out-of-order seq rejection in merge_remote_payload
        wiretap.set_enabled(True)
        wiretap.merge_remote_payload({
            "reporter": "worker_ord",
            "service_id": "worker_ord",
            "instance_id": "worker_ord@host:1:aaa",
            "seq": 10,
            "timestamp": "2026-12-30T12:00:10Z",
            "enabled": True,
            "edges": [{
                "source": "worker_ord",
                "target": "db",
                "protocol": "TCP",
                "active_conns": 2,
                "total_frames": 100,
            }],
        })
        wiretap.merge_remote_payload({
            "reporter": "worker_ord",
            "service_id": "worker_ord",
            "instance_id": "worker_ord@host:1:aaa",
            "seq": 5,
            "timestamp": "2026-12-30T12:00:05Z",
            "enabled": True,
            "edges": [{
                "source": "worker_ord",
                "target": "db",
                "protocol": "TCP",
                "active_conns": 99,
                "total_frames": 1,
            }],
        })
        snap = wiretap.snapshot()
        assert len(snap) == 1
        assert snap[0]["total_frames"] == 100
        assert snap[0]["active_conns"] == 2

        # 3. Bounded startup discovery window auto-closes when wiretap_enabled is false
        class _DummyConfig:
            common = {}
            logger = None

            def get_local(self, key):
                if key == "wiretap_enabled":
                    return "false"
                if key == "wiretap_startup_window_ms":
                    return "80"
                return None

            def get_listen_addr(self, _cap):
                return ""

        wiretap.set_web_hub_url("")
        wiretap.configure_from_config("web_interface", _DummyConfig())
        assert wiretap.is_enabled() is False

        wiretap.configure_from_config("demo_svc", _DummyConfig())
        assert wiretap.is_enabled() is True
        deadline = time.monotonic() + 1.0
        while time.monotonic() < deadline and wiretap.is_enabled():
            time.sleep(0.015)
        assert wiretap.is_enabled() is False

        # 4. Non-finite ("inf"/"nan") and bool startup window values rejected with warning; malformed seq safely coerced
        warnings = []

        class _WarnLogger:
            def warning(self, msg):
                warnings.append(str(msg))

        for bad_val in ("inf", "nan", True):
            class _BadWinConfig:
                common = {}
                logger = _WarnLogger()

                def get_local(self, key, _v=bad_val):
                    if key == "wiretap_enabled":
                        return "false"
                    if key == "wiretap_startup_window_ms":
                        return _v
                    return None

                def get_listen_addr(self, _cap):
                    return ""

            wiretap.shutdown_reporter()
            wiretap.configure_from_config("demo_svc_bad", _BadWinConfig())
            assert wiretap._startup_deadline_mono < float("inf")
        assert len(warnings) == 3

        wiretap.set_enabled(True)
        wiretap.merge_remote_payload({
            "reporter": "worker_bad_seq",
            "service_id": "worker_bad_seq",
            "instance_id": "worker_bad_seq@host:1:bbb",
            "seq": "bad",
            "edges": [],
        })
        wiretap.merge_remote_payload({
            "reporter": "worker_bad_seq",
            "service_id": "worker_bad_seq",
            "instance_id": "worker_bad_seq@host:1:bbb",
            "seq": -5,
            "edges": [],
        })
    finally:
        wiretap.shutdown_reporter()
        wiretap.set_enabled(False)
        wiretap.reset()

