#!/usr/bin/env python
# coding:utf-8

"""
ESSENTIAL PROCESS:
Provides a distinct, switchable real-time transport telemetry wrapper ("WireTap")
for Python microservices (SafeSocket, gRPC, FastMCP/SSE, NATS, PostgreSQL/ChromaDB).
Tracks inter-service and external client connections and segregated information
channels under thread-safe synchronization, with power-of-two bitmask sampling,
bounded edge/channel cardinality, per-reporter remote aggregation, and credential redaction.

DATA FLOW:
1. Input: Transport wrappers (ManagedConnection, TeleClient, FastMCP ASGI/tool hooks).
2. Logic: Lock-free boolean fast-off (`is_enabled()`) + power-of-two `should_sample(mask)`.
   When enabled, updates bounded edge/channel stores under `_lock`.
3. Output: Periodic 2s non-blocking HTTP/HTTPS flush to web-interface
   (/api/v1/system/wiretap/ingest) with optional M2M Bearer auth and toggle sync.

KEY PARAMETERS:
- _enabled: Fast boolean switch modifiable via config or UI toggle.
- _lock: Synchronizes `_edges`, `_remote_reporters`, and channel mutations across threads.
- MAX_EDGES / MAX_CHANNELS_PER_EDGE: Hard cardinality bounds preventing OOM.
"""

from datetime import datetime as dtDateTime, timezone as dtTimezone
from json import dumps as jsonDumps, loads as jsonLoads
from os import getenv as osGetenv, getpid as osGetpid
from re import IGNORECASE as reIGNORECASE, compile as reCompile
from secrets import token_hex as secretsTokenHex
from socket import gethostname as socketGethostname
from threading import (
    Event as threadingEvent,
    Lock as threadingLock,
    Thread as threadingThread,
    local as threadingLocal,
)
from time import monotonic as timeMonotonic, time as timeTime
from typing import Any as typeAny, Dict as typeDict, List as typeList, Optional as typeOptional
from urllib.request import Request as urllibRequest, urlopen as urllibUrlopen

# -----------------------------------------------------------------------------------------------
# Switch, Thread-Safe Store, Cardinality Caps & Bitmask Sampling State
# -----------------------------------------------------------------------------------------------

MAX_PAYLOAD_SUMMARY_BYTES = 256
MAX_EDGES = 512
MAX_REPORTERS = 256
MAX_CHANNELS_PER_EDGE = 128
OVERFLOW_CHANNEL_NAME = "_overflow"
DEFAULT_REPORTER_TTL_SEC = 15.0
DEFAULT_STARTUP_WINDOW_SEC = 6.0
_REDACTED_ENC_TOKEN = "ENC([REDACTED])"

_BEARER_SECRET_RE = reCompile(r"\bbearer\s+[A-Za-z0-9\-._~+/=]+", reIGNORECASE)
_KV_SECRET_RE = reCompile(
    r"\b(password|passwd|secret|api_key|apikey|token|authorization)([\"']?\s*[:=]\s*[\"']?)([^\s,&;\"'}]+)",
    reIGNORECASE,
)

_boot_nonce: str = secretsTokenHex(4)
_enabled: bool = False
_configured_enabled: bool = False
_startup_deadline_mono: float = 0.0
_outgoing_seq: int = 0
_local_service: str = "unknown_service"
_instance_id: str = f"{_local_service}@{socketGethostname() or 'local'}:{osGetpid()}:{_boot_nonce}"
_web_hub_url: str = ""
_auth_token: str = ""
_reporter_ttl_sec: float = DEFAULT_REPORTER_TTL_SEC
_reporter_started: bool = False
_reporter_stop_event: threadingEvent = threadingEvent()
_reporter_thread: typeOptional[threadingThread] = None
_reporter_logger: typeOptional[typeAny] = None
_REPORTER_WARN_INTERVAL_SEC: float = 60.0
_lock = threadingLock()
_sample_tls = threadingLocal()
_reporter_health: typeDict[str, int] = {
    "last_success_ms": 0,
    "last_error_ms": 0,
    "dropped_reports": 0,
    "last_latency_ms": 0,
}

# _edges maps "source|target|protocol" -> dict of local edge metrics and channels dict
_edges: typeDict[str, typeDict[str, typeAny]] = {}
# _remote_reporters maps reporter_id -> {"last_seen_ts": float, "edges": list[dict]}
_remote_reporters: typeDict[str, typeDict[str, typeAny]] = {}


def _needs_redaction_scan(raw: str) -> bool:
    for ch in (":", "=", "(", "b", "B"):
        if ch in raw:
            return True
    return False


def sanitize_payload_summary(raw: str) -> str:
    """Redacts ENC(...), Bearer tokens, and sensitive credential key-value pairs,
    then truncates UTF-8 safely to at most 256 bytes.
    Fast-path skips regex engines when no redaction trigger characters are present.
    """
    if not raw:
        return ""
    if not _needs_redaction_scan(raw):
        encoded = raw.encode("utf-8")
        if len(encoded) <= MAX_PAYLOAD_SUMMARY_BYTES:
            return raw
        return encoded[: MAX_PAYLOAD_SUMMARY_BYTES - 3].decode("utf-8", errors="ignore") + "..."
    s = raw
    if "ENC(" in s:
        parts: typeList[str] = []
        rem = s
        while True:
            idx = rem.find("ENC(")
            if idx == -1:
                parts.append(rem)
                break
            parts.append(rem[:idx])
            after_prefix = rem[idx + 4 :]
            close_idx = after_prefix.find(")")
            parts.append(_REDACTED_ENC_TOKEN)
            if close_idx == -1:
                break
            rem = after_prefix[close_idx + 1 :]
        s = "".join(parts)

    s = _BEARER_SECRET_RE.sub("Bearer [REDACTED]", s)

    def _kv_replace(match: typeAny) -> str:
        val = match.group(3)
        if val.startswith("ENC(") or val.startswith("[REDACTED]") or val.lower() == "bearer":
            return match.group(0)
        return f"{match.group(1)}{match.group(2)}[REDACTED]"

    s = _KV_SECRET_RE.sub(_kv_replace, s)

    encoded = s.encode("utf-8")
    if len(encoded) <= MAX_PAYLOAD_SUMMARY_BYTES:
        return s
    cut_bytes = encoded[: MAX_PAYLOAD_SUMMARY_BYTES - 3]
    return cut_bytes.decode("utf-8", errors="ignore") + "..."


def _format_iso_ts(ts: float) -> str:
    return dtDateTime.fromtimestamp(ts, tz=dtTimezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def set_enabled(on: bool) -> None:
    """Switches real-time connection tracking ON or OFF, cancelling any pending startup window."""
    global _enabled, _startup_deadline_mono
    with _lock:
        _startup_deadline_mono = 0.0
        _enabled = bool(on)


def is_enabled() -> bool:
    """Returns whether real-time connection tracking is active."""
    return _enabled


def should_sample(mask: int = 0) -> bool:
    """Power-of-two thread-local bitmask sampler (mask == 0 always returns True)."""
    if mask <= 0:
        return True
    counter = getattr(_sample_tls, "counter", 0) + 1
    _sample_tls.counter = counter
    return (counter & mask) == 0


def _build_instance_id(service_id: str) -> str:
    host = (socketGethostname() or "local").strip() or "local"
    return f"{service_id}@{host}:{osGetpid()}:{_boot_nonce}"


def set_local_service(service_name: str) -> None:
    """Sets the canonical service identifier for this Python process."""
    global _local_service, _instance_id
    norm = normalize_service_id(service_name)
    _local_service = norm or "unknown_service"
    _instance_id = _build_instance_id(_local_service)


def get_local_service() -> str:
    """Returns the canonical service identifier for this Python process."""
    return _local_service or "unknown_service"


def set_instance_id(instance_id: str) -> None:
    """Overrides the unique per-process WireTap reporter instance identifier."""
    global _instance_id
    cleaned = (instance_id or "").strip()
    _instance_id = cleaned or _build_instance_id(get_local_service())


def get_instance_id() -> str:
    """Returns the unique per-process WireTap reporter instance identifier."""
    return _instance_id or _build_instance_id(get_local_service())


def get_reporter_health() -> typeDict[str, int]:
    """Returns snapshot of WireTap background reporter health metrics."""
    with _lock:
        return dict(_reporter_health)


def set_web_hub_url(url: str) -> None:
    """Sets the base HTTP/HTTPS URL for the central WireTap ingestion hub."""
    global _web_hub_url
    _web_hub_url = (url or "").strip().rstrip("/")


def get_web_hub_url() -> str:
    """Returns the configured base HTTP/HTTPS URL for the central WireTap ingestion hub."""
    return _web_hub_url


def set_auth_token(token: str) -> None:
    """Sets the optional M2M Bearer token sent to the WireTap ingestion hub."""
    global _auth_token
    _auth_token = (token or "").strip()


def get_auth_token() -> str:
    """Returns the configured M2M Bearer token."""
    return _auth_token


def set_reporter_ttl(seconds: float) -> None:
    """Sets expiration TTL (seconds) for remote reporter snapshots (<= 0 disables expiry)."""
    global _reporter_ttl_sec
    _reporter_ttl_sec = max(0.0, float(seconds))


def normalize_service_id(raw: str) -> str:
    """Normalizes arbitrary service or component names into canonical mesh IDs."""
    s = (raw or "").strip().lower().replace("-", "_")
    if s in ("09_rag_engine", "rag_service", "obsidian_rag"):
        return "rag_engine"
    if s in ("08_squad_agent", "squad_agent"):
        return "agent_squad"
    if s in ("nats_server", "nats_broker"):
        return "nats"
    if s in ("postgres", "postgresql", "timescaledb"):
        return "timescale_db"
    if s == "vector_db":
        return "chromadb"
    return s


# -----------------------------------------------------------------------------------------------
# Configuration & Background Reporter
# -----------------------------------------------------------------------------------------------


def set_logger(logger: typeOptional[typeAny]) -> None:
    """Binds an optional 11-level Logger for 60s-throttled WireTap background push failure warnings."""
    global _reporter_logger
    _reporter_logger = logger


def shutdown_reporter(timeout: float = 2.0) -> None:
    """Deterministically stops the background WireTap reporter daemon thread if running."""
    global _reporter_started, _reporter_thread
    with _lock:
        thread = _reporter_thread
        if not _reporter_started:
            return
        _reporter_started = False
        _reporter_thread = None
        _reporter_stop_event.set()
    if thread is not None and thread.is_alive():
        thread.join(timeout=timeout)


def configure_from_config(
    service_name: str, config: typeAny, *, logger: typeOptional[typeAny] = None
) -> None:
    """
    Initializes WireTap from validated AppConfig and starts the background reporter daemon thread.
    Enables a bounded startup discovery window on non-hub microservices when wiretap_enabled
    is false/omitted, then automatically applies the configured wiretap_enabled setting.
    """
    global _reporter_started, _reporter_thread, _configured_enabled, _enabled, _startup_deadline_mono

    if logger is not None:
        set_logger(logger)
    elif getattr(config, "logger", None) is not None:
        set_logger(config.logger)

    set_local_service(service_name)

    raw_local = config.get_local("wiretap_enabled")
    raw_enabled = str(
        raw_local
        if raw_local not in (None, "")
        else (config.common.get("wiretap_enabled") or "")
    ).strip()
    target_enabled = raw_enabled.lower() == "true"
    _configured_enabled = target_enabled

    eff_window_sec = DEFAULT_STARTUP_WINDOW_SEC
    raw_win = config.get_local("wiretap_startup_window_ms")
    if raw_win not in (None, ""):
        raw_win_str = str(raw_win).strip()
        if raw_win_str:
            try:
                if isinstance(raw_win, bool):
                    raise ValueError("boolean is not a valid millisecond duration")
                parsed_ms = int(raw_win_str)
                if parsed_ms >= 0:
                    eff_window_sec = parsed_ms / 1000.0
                elif _reporter_logger is not None:
                    _reporter_logger.warning(
                        f"WireTap: negative local.wiretap_startup_window_ms '{raw_win}'; keeping default {DEFAULT_STARTUP_WINDOW_SEC * 1000:.0f}ms"
                    )
            except (TypeError, ValueError) as exc:
                if _reporter_logger is not None:
                    _reporter_logger.warning(
                        f"WireTap: invalid local.wiretap_startup_window_ms '{raw_win}' ({exc}); keeping default {DEFAULT_STARTUP_WINDOW_SEC * 1000:.0f}ms"
                    )

    custom_hub = str(config.get_local("wiretap_hub_url") or "").strip()
    if custom_hub:
        set_web_hub_url(custom_hub)
    else:
        try:
            web_addr = config.get_listen_addr("web_interface").strip()
        except Exception:
            web_addr = ""
        if web_addr:
            if web_addr.lower().startswith(("http://", "https://")):
                set_web_hub_url(web_addr)
            else:
                set_web_hub_url(f"http://{web_addr}")

    raw_tok = str(config.get_local("wiretap_token") or osGetenv("BASTIEN_M2M_TOKEN") or "").strip()
    if raw_tok.startswith("ENC(") and raw_tok.endswith(")"):
        decrypt_fn = getattr(config, "decrypt_secret", None)
        if callable(decrypt_fn):
            try:
                raw_tok = str(decrypt_fn(raw_tok) or "").strip()
            except Exception:
                raw_tok = ""
    if raw_tok:
        set_auth_token(raw_tok)

    with _lock:
        _configured_enabled = target_enabled
        if get_local_service() == "web_interface":
            _startup_deadline_mono = 0.0
            _enabled = target_enabled
        elif target_enabled:
            _startup_deadline_mono = 0.0
            _enabled = True
        elif eff_window_sec > 0.0:
            _enabled = True
            _startup_deadline_mono = timeMonotonic() + eff_window_sec
        else:
            _startup_deadline_mono = 0.0
            _enabled = False
        if get_local_service() != "web_interface" and not _reporter_started:
            _reporter_stop_event.clear()
            _reporter_started = True
            _reporter_thread = threadingThread(target=_reporter_loop, name="wiretap-reporter", daemon=True)
            _reporter_thread.start()


# -----------------------------------------------------------------------------------------------
# Hot-Path Event Recording (Fast Boolean Exit When Disabled; Bounded Cardinality)
# -----------------------------------------------------------------------------------------------


def _evict_oldest_inactive_edge_locked() -> bool:
    oldest_key = None
    oldest_ts = None
    for k, edge in _edges.items():
        if int(edge.get("active_conns", 0)) == 0:
            ts = float(edge.get("last_seen_ts", 0.0))
            if oldest_ts is None or ts < oldest_ts:
                oldest_ts = ts
                oldest_key = k
    if oldest_key is not None:
        del _edges[oldest_key]
        return True
    return False


def record_event(
    source: str,
    target: str,
    protocol: str = "TCP",
    framing: str = "raw",
    channel: str = "",
    category: str = "data",
    direction: str = "outbound",
    payload_summary: str = "",
    bytes_count: int = 0,
    latency_ms: float = 0.0,
    is_err: bool = False,
    is_external: bool = False,
    conn_delta: int = 0,
) -> None:
    """
    Records a real-time transport event and segregated channel metric if enabled.
    Immediately returns if `_enabled` is False.
    """
    if not _enabled:
        return

    src_norm = normalize_service_id(source)
    tgt_norm = normalize_service_id(target)
    if not src_norm or not tgt_norm:
        return

    proto_upper = (protocol or "TCP").strip().upper()
    ch_name = channel or f"{proto_upper.lower()}:default"
    frame_val = framing or "raw"
    edge_key = f"{src_norm}|{tgt_norm}|{proto_upper}"
    now_ts = timeTime()

    with _lock:
        edge = _edges.get(edge_key)
        if edge is None:
            if len(_edges) >= MAX_EDGES and not _evict_oldest_inactive_edge_locked():
                return
            edge = {
                "source": src_norm,
                "target": tgt_norm,
                "protocol": proto_upper,
                "framing": frame_val,
                "active_conns": max(0, conn_delta) if conn_delta != 0 else 1,
                "total_frames": 0,
                "total_bytes": 0,
                "total_errors": 0,
                "last_seen_ts": now_ts,
                "is_external": bool(is_external),
                "channels": {},
            }
            _edges[edge_key] = edge
        else:
            if framing and framing != "raw":
                edge["framing"] = framing
            if is_external:
                edge["is_external"] = True
            if conn_delta != 0:
                edge["active_conns"] = max(0, int(edge.get("active_conns", 0)) + conn_delta)
            elif int(edge.get("active_conns", 0)) == 0:
                edge["active_conns"] = 1

        edge["total_frames"] = int(edge.get("total_frames", 0)) + 1
        if bytes_count > 0:
            edge["total_bytes"] = int(edge.get("total_bytes", 0)) + int(bytes_count)
        if is_err:
            edge["total_errors"] = int(edge.get("total_errors", 0)) + 1
        edge["last_seen_ts"] = now_ts

        channels_map: typeDict[str, typeDict[str, typeAny]] = edge["channels"]
        ch_entry = channels_map.get(ch_name)
        if ch_entry is None:
            if len(channels_map) >= MAX_CHANNELS_PER_EDGE:
                ch_name = OVERFLOW_CHANNEL_NAME
                ch_entry = channels_map.get(ch_name)
        if ch_entry is None:
            ch_entry = {
                "channel": ch_name,
                "category": category or "data",
                "direction": direction or "outbound",
                "frames": 0,
                "bytes": 0,
                "errors": 0,
                "total_lat_ms": 0.0,
                "lat_samples": 0,
                "avg_latency_ms": 0.0,
                "last_seen_ts": now_ts,
                "last_payload": "",
            }
            channels_map[ch_name] = ch_entry

        ch_entry["frames"] = int(ch_entry["frames"]) + 1
        if bytes_count > 0:
            ch_entry["bytes"] = int(ch_entry["bytes"]) + int(bytes_count)
        if is_err:
            ch_entry["errors"] = int(ch_entry["errors"]) + 1
        if latency_ms > 0:
            ch_entry["total_lat_ms"] = float(ch_entry["total_lat_ms"]) + float(latency_ms)
            ch_entry["lat_samples"] = int(ch_entry["lat_samples"]) + 1
            ch_entry["avg_latency_ms"] = ch_entry["total_lat_ms"] / max(1, ch_entry["lat_samples"])
        ch_entry["last_seen_ts"] = now_ts
        if payload_summary:
            ch_entry["last_payload"] = sanitize_payload_summary(str(payload_summary))


record_event_with_conn_delta = record_event


def _local_edges_snapshot_locked() -> typeList[typeDict[str, typeAny]]:
    out: typeList[typeDict[str, typeAny]] = []
    for edge in _edges.values():
        ch_list = []
        for ch in edge.get("channels", {}).values():
            ch_last_seen = _format_iso_ts(float(ch["last_seen_ts"])) if "last_seen_ts" in ch else str(ch.get("last_seen", ""))
            item: typeDict[str, typeAny] = {
                "channel": ch["channel"],
                "category": ch["category"],
                "direction": ch["direction"],
                "frames": ch["frames"],
                "bytes": ch["bytes"],
                "errors": ch["errors"],
                "avg_latency_ms": ch["avg_latency_ms"],
                "last_seen": ch_last_seen,
            }
            if ch.get("last_payload"):
                item["last_payload"] = sanitize_payload_summary(str(ch["last_payload"]))
            ch_list.append(item)
        ch_list.sort(key=lambda x: x["channel"])
        edge_last_seen = _format_iso_ts(float(edge["last_seen_ts"])) if "last_seen_ts" in edge else str(edge.get("last_seen", ""))
        out.append({
            "source": edge["source"],
            "target": edge["target"],
            "protocol": edge["protocol"],
            "framing": edge["framing"],
            "active_conns": edge["active_conns"],
            "total_frames": edge["total_frames"],
            "total_bytes": edge["total_bytes"],
            "total_errors": edge["total_errors"],
            "last_seen": edge_last_seen,
            "is_external": edge["is_external"],
            "channels": ch_list,
        })
    return out


def snapshot() -> typeList[typeDict[str, typeAny]]:
    """Returns a deterministic list of EdgeReport dicts aggregating local + live remote reporters."""
    now_ts = timeTime()
    merged: typeDict[str, typeDict[str, typeAny]] = {}

    def _merge_batch(batch: typeList[typeDict[str, typeAny]]) -> None:
        for rep in batch:
            key = f"{rep['source']}|{rep['target']}|{rep['protocol']}"
            acc = merged.get(key)
            if acc is None:
                acc = {
                    "source": rep["source"],
                    "target": rep["target"],
                    "protocol": rep["protocol"],
                    "framing": rep.get("framing") or "raw",
                    "active_conns": 0,
                    "total_frames": 0,
                    "total_bytes": 0,
                    "total_errors": 0,
                    "last_seen": rep.get("last_seen") or "",
                    "is_external": bool(rep.get("is_external")),
                    "_channels": {},
                }
                merged[key] = acc
            if rep.get("framing") and acc["framing"] in ("", "raw"):
                acc["framing"] = rep["framing"]
            if rep.get("is_external"):
                acc["is_external"] = True
            active = int(rep.get("active_conns") or 0)
            if active > 0:
                acc["active_conns"] += active
            acc["total_frames"] += int(rep.get("total_frames") or 0)
            acc["total_bytes"] += int(rep.get("total_bytes") or 0)
            acc["total_errors"] += int(rep.get("total_errors") or 0)
            rep_last = str(rep.get("last_seen") or "")
            if rep_last > acc["last_seen"]:
                acc["last_seen"] = rep_last

            ch_store: typeDict[str, typeDict[str, typeAny]] = acc["_channels"]
            for ch in rep.get("channels") or []:
                ch_name = str(ch.get("channel") or "")
                if not ch_name:
                    continue
                c_acc = ch_store.get(ch_name)
                if c_acc is None:
                    non_overflow = len(ch_store) - (1 if OVERFLOW_CHANNEL_NAME in ch_store else 0)
                    if ch_name != OVERFLOW_CHANNEL_NAME and non_overflow >= MAX_CHANNELS_PER_EDGE:
                        ch_name = OVERFLOW_CHANNEL_NAME
                        c_acc = ch_store.get(ch_name)
                if c_acc is None:
                    c_acc = {
                        "channel": ch_name,
                        "category": str(ch.get("category") or "data"),
                        "direction": str(ch.get("direction") or "outbound"),
                        "frames": 0,
                        "bytes": 0,
                        "errors": 0,
                        "lat_sum": 0.0,
                        "lat_weight": 0,
                        "last_seen": str(ch.get("last_seen") or ""),
                        "last_payload": str(ch.get("last_payload") or ""),
                    }
                    ch_store[ch_name] = c_acc
                ch_frames = int(ch.get("frames") or 0)
                c_acc["frames"] += ch_frames
                c_acc["bytes"] += int(ch.get("bytes") or 0)
                c_acc["errors"] += int(ch.get("errors") or 0)
                avg_lat = float(ch.get("avg_latency_ms") or 0.0)
                if avg_lat > 0:
                    w = ch_frames if ch_frames > 0 else 1
                    c_acc["lat_sum"] += avg_lat * w
                    c_acc["lat_weight"] += w
                ch_last = str(ch.get("last_seen") or "")
                if ch_last >= c_acc["last_seen"]:
                    if ch_last:
                        c_acc["last_seen"] = ch_last
                    if ch.get("last_payload"):
                        c_acc["last_payload"] = str(ch["last_payload"])

    with _lock:
        _merge_batch(_local_edges_snapshot_locked())
        for st in _remote_reporters.values():
            if _reporter_ttl_sec > 0 and (now_ts - float(st["last_seen_ts"])) > _reporter_ttl_sec:
                continue
            _merge_batch(st["edges"])

    out: typeList[typeDict[str, typeAny]] = []
    for acc in merged.values():
        ch_list = []
        for c_acc in acc["_channels"].values():
            item: typeDict[str, typeAny] = {
                "channel": c_acc["channel"],
                "category": c_acc["category"],
                "direction": c_acc["direction"],
                "frames": c_acc["frames"],
                "bytes": c_acc["bytes"],
                "errors": c_acc["errors"],
                "avg_latency_ms": (c_acc["lat_sum"] / c_acc["lat_weight"]) if c_acc["lat_weight"] > 0 else 0.0,
                "last_seen": c_acc["last_seen"],
            }
            if c_acc["last_payload"]:
                item["last_payload"] = c_acc["last_payload"]
            ch_list.append(item)
        ch_list.sort(key=lambda x: x["channel"])
        out.append({
            "source": acc["source"],
            "target": acc["target"],
            "protocol": acc["protocol"],
            "framing": acc["framing"],
            "active_conns": acc["active_conns"],
            "total_frames": acc["total_frames"],
            "total_bytes": acc["total_bytes"],
            "total_errors": acc["total_errors"],
            "last_seen": acc["last_seen"],
            "is_external": acc["is_external"],
            "channels": ch_list,
        })
    out.sort(key=lambda x: (x["source"], x["target"], x["protocol"]))
    return out


def _normalize_remote_edges(incoming: typeList[typeDict[str, typeAny]], now_ts: float) -> typeList[typeDict[str, typeAny]]:
    now_iso = _format_iso_ts(now_ts)
    normalized: typeList[typeDict[str, typeAny]] = []
    for rep in incoming or []:
        if len(normalized) >= MAX_EDGES:
            break
        src_norm = normalize_service_id(str(rep.get("source", "")))
        tgt_norm = normalize_service_id(str(rep.get("target", "")))
        proto_upper = str(rep.get("protocol", "")).strip().upper()
        if not src_norm or not tgt_norm or not proto_upper:
            continue
        ch_map: typeDict[str, typeDict[str, typeAny]] = {}
        for ch in rep.get("channels") or []:
            ch_name = str(ch.get("channel", ""))
            if not ch_name:
                continue
            if ch_name not in ch_map and len(ch_map) >= MAX_CHANNELS_PER_EDGE:
                ch_name = OVERFLOW_CHANNEL_NAME
            san_payload = sanitize_payload_summary(str(ch["last_payload"])) if ch.get("last_payload") else ""
            ch_last = str(ch.get("last_seen") or now_iso)
            if ch_name in ch_map:
                ex = ch_map[ch_name]
                ex["frames"] += int(ch.get("frames") or 0)
                ex["bytes"] += int(ch.get("bytes") or 0)
                ex["errors"] += int(ch.get("errors") or 0)
                if float(ch.get("avg_latency_ms") or 0.0) > 0:
                    ex["avg_latency_ms"] = float(ch["avg_latency_ms"])
                ex["last_seen"] = ch_last
                if san_payload:
                    ex["last_payload"] = san_payload
            else:
                item: typeDict[str, typeAny] = {
                    "channel": ch_name,
                    "category": str(ch.get("category") or "data"),
                    "direction": str(ch.get("direction") or "outbound"),
                    "frames": int(ch.get("frames") or 0),
                    "bytes": int(ch.get("bytes") or 0),
                    "errors": int(ch.get("errors") or 0),
                    "avg_latency_ms": float(ch.get("avg_latency_ms") or 0.0),
                    "last_seen": ch_last,
                }
                if san_payload:
                    item["last_payload"] = san_payload
                ch_map[ch_name] = item
        ch_list = sorted(ch_map.values(), key=lambda x: x["channel"])
        normalized.append({
            "source": src_norm,
            "target": tgt_norm,
            "protocol": proto_upper,
            "framing": str(rep.get("framing") or "raw"),
            "active_conns": max(0, int(rep.get("active_conns") or 0)),
            "total_frames": int(rep.get("total_frames") or 0),
            "total_bytes": int(rep.get("total_bytes") or 0),
            "total_errors": int(rep.get("total_errors") or 0),
            "last_seen": str(rep.get("last_seen") or now_iso),
            "is_external": bool(rep.get("is_external")),
            "channels": ch_list,
        })
    return normalized


def merge_remote_payload(payload: typeDict[str, typeAny]) -> None:
    """Stores/replaces the authoritative edge snapshot for a single reporting process instance."""
    if not _enabled:
        return
    p = payload or {}
    logical_service = normalize_service_id(str(p.get("service_id") or "")) or normalize_service_id(
        str(p.get("reporter") or "")
    )
    instance_key = str(p.get("instance_id") or "").strip() or logical_service or "_legacy_remote"
    now_ts = timeTime()
    raw_edges = p.get("edges") or []
    if logical_service:
        prepared_edges = []
        for rep in raw_edges:
            if isinstance(rep, dict) and not str(rep.get("source") or "").strip():
                copy_rep = dict(rep)
                copy_rep["source"] = logical_service
                prepared_edges.append(copy_rep)
            else:
                prepared_edges.append(rep)
    else:
        prepared_edges = raw_edges
    normalized = _normalize_remote_edges(prepared_edges, now_ts)
    try:
        seq = max(0, int(p.get("seq") or 0))
    except (TypeError, ValueError):
        seq = 0
    ts_str = str(p.get("timestamp") or "")
    with _lock:
        if _reporter_ttl_sec > 0:
            expired = [k for k, v in _remote_reporters.items() if (now_ts - float(v["last_seen_ts"])) > _reporter_ttl_sec]
            for k in expired:
                del _remote_reporters[k]
        existing = _remote_reporters.get(instance_key)
        if existing is not None:
            ex_seq = int(existing.get("last_seq") or 0)
            ex_ts = str(existing.get("last_timestamp") or "")
            if seq > 0 and ex_seq > 0 and seq < ex_seq:
                return
            if seq == 0 and ex_seq == 0 and ts_str and ex_ts and ts_str < ex_ts:
                return
        if instance_key not in _remote_reporters and len(_remote_reporters) >= MAX_REPORTERS:
            oldest_key = min(_remote_reporters.items(), key=lambda kv: float(kv[1]["last_seen_ts"]))[0]
            del _remote_reporters[oldest_key]
        _remote_reporters[instance_key] = {
            "last_seen_ts": now_ts,
            "last_seq": seq,
            "last_timestamp": ts_str,
            "edges": normalized,
        }


def merge_remote_snapshot(incoming: typeList[typeDict[str, typeAny]]) -> None:
    """Upserts an anonymous batch of remote EdgeReport dicts into '_legacy_remote'."""
    if not _enabled:
        return
    now_ts = timeTime()
    normalized = _normalize_remote_edges(incoming or [], now_ts)
    with _lock:
        existing_edges = _remote_reporters.get("_legacy_remote", {}).get("edges", [])
        by_key = {f"{e['source']}|{e['target']}|{e['protocol']}": e for e in existing_edges}
        for e in normalized:
            by_key[f"{e['source']}|{e['target']}|{e['protocol']}"] = e
        _remote_reporters["_legacy_remote"] = {
            "last_seen_ts": now_ts,
            "edges": list(by_key.values())[:MAX_EDGES],
        }


def reset() -> None:
    """Clears all recorded local edges and remote reporter snapshots (useful for unit tests)."""
    with _lock:
        _edges.clear()
        _remote_reporters.clear()


# -----------------------------------------------------------------------------------------------
# Background Hub Telemetry Reporter
# -----------------------------------------------------------------------------------------------


def _maybe_expire_startup_window() -> None:
    global _enabled, _startup_deadline_mono
    if _startup_deadline_mono <= 0.0:
        return
    with _lock:
        deadline = _startup_deadline_mono
        if deadline > 0.0 and timeMonotonic() >= deadline:
            _startup_deadline_mono = 0.0
            _enabled = _configured_enabled


def _next_reporter_wait_sec() -> float:
    deadline = _startup_deadline_mono
    if deadline <= 0.0:
        return 2.0
    rem = deadline - timeMonotonic()
    if rem <= 0.0:
        return 0.01
    return min(2.0, max(0.02, rem))


def _reporter_loop() -> None:
    global _outgoing_seq
    last_warn_mono = 0.0
    while not _reporter_stop_event.wait(_next_reporter_wait_sec()):
        if not _web_hub_url:
            _maybe_expire_startup_window()
            continue
        start_mono = timeMonotonic()
        synced_from_hub = False
        try:
            with _lock:
                edges_data = _local_edges_snapshot_locked() if _enabled else []
                _outgoing_seq += 1
                seq_num = _outgoing_seq
            svc_id = get_local_service()
            payload = {
                "reporter": svc_id,
                "service_id": svc_id,
                "instance_id": get_instance_id(),
                "seq": seq_num,
                "timestamp": dtDateTime.now(dtTimezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
                "enabled": _enabled,
                "edges": edges_data,
            }
            data_bytes = jsonDumps(payload).encode("utf-8")
            headers = {
                "Content-Type": "application/json",
                "X-Bastien-Service": svc_id,
            }
            if _auth_token:
                headers["Authorization"] = f"Bearer {_auth_token}"
            req = urllibRequest(
                f"{_web_hub_url}/api/v1/system/wiretap/ingest",
                data=data_bytes,
                headers=headers,
                method="POST",
            )
            with urllibUrlopen(req, timeout=1.5) as resp:
                resp_body = resp.read().decode("utf-8")
                elapsed_ms = int((timeMonotonic() - start_mono) * 1000)
                with _lock:
                    _reporter_health["last_latency_ms"] = elapsed_ms
                    _reporter_health["last_success_ms"] = int(timeTime() * 1000)
                if resp_body:
                    parsed = jsonLoads(resp_body)
                    if isinstance(parsed, dict) and "enabled" in parsed:
                        synced_from_hub = True
                        set_enabled(bool(parsed["enabled"]))
        except Exception as err:  # safe:ignore — background telemetry loop records error metrics instead of crashing service
            with _lock:
                _reporter_health["dropped_reports"] += 1
                _reporter_health["last_error_ms"] = int(timeTime() * 1000)
                dropped = _reporter_health["dropped_reports"]
            now_mono = timeMonotonic()
            if _reporter_logger is not None and (last_warn_mono == 0.0 or (now_mono - last_warn_mono) >= _REPORTER_WARN_INTERVAL_SEC):
                last_warn_mono = now_mono
                _reporter_logger.warning(
                    f"WireTap : background telemetry push failed ({err}); dropped_reports={dropped}"
                )
        if not synced_from_hub:
            _maybe_expire_startup_window()
