//! ESSENTIAL PROCESS:
//! Defines WireTap JSON wire contracts, cache-line aligned atomic accumulator structs,
//! cardinality bounds, and secret-redacting payload summary sanitization for Rust services.
//!
//! DATA FLOW:
//! 1. Input: Raw payload summaries and telemetry event metrics.
//! 2. Logic: Redacts ENC(...), Bearer tokens, and credential key-value fragments,
//!    truncates UTF-8 safely to 256 bytes, and accumulates relaxed atomics.
//! 3. Output: Serializable ChannelMetric, EdgeReport, IngestPayload, and IngestResponse structs.
//!
//! KEY PARAMETERS:
//! - MAX_PAYLOAD_SUMMARY_BYTES: Maximum byte length retained per payload summary (256B).
//! - MAX_EDGES / MAX_CHANNELS_PER_EDGE: Hard telemetry cardinality caps preventing OOM.

use regex::{Captures, Regex};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

//-----------------------------------------------------------------------------------------------

pub const MAX_PAYLOAD_SUMMARY_BYTES: usize = 256;
pub const MAX_EDGES: usize = 512;
pub const MAX_REPORTERS: usize = 256;
pub const MAX_CHANNELS_PER_EDGE: usize = 128;
pub const OVERFLOW_CHANNEL_NAME: &str = "_overflow";
pub const DEFAULT_REPORTER_TTL_MS: i64 = 15_000;
pub const DEFAULT_STARTUP_WINDOW_MS: i64 = 6_000;
const REDACTED_ENC_TOKEN: &str = "ENC([REDACTED])";

fn bearer_secret_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\bbearer\s+[A-Za-z0-9\-._~+/=]+").unwrap())
}

fn kv_secret_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?i)\b(password|passwd|secret|api_key|apikey|token|authorization)(["']?\s*[:=]\s*["']?)([^\s,&;"'}]+)"#).unwrap()
    })
}

//-----------------------------------------------------------------------------------------------

fn contains_ascii_fold(haystack: &[u8], needle_lower: &[u8]) -> bool {
    let nlen = needle_lower.len();
    if nlen == 0 || haystack.len() < nlen {
        return false;
    }
    haystack.windows(nlen).any(|w| {
        w.iter()
            .zip(needle_lower.iter())
            .all(|(&a, &b)| a.to_ascii_lowercase() == b)
    })
}

#[inline]
fn may_contain_secret(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.windows(4).any(|w| w == b"ENC(") {
        return true;
    }
    if contains_ascii_fold(bytes, b"bearer") {
        return true;
    }
    if !bytes.contains(&b':') && !bytes.contains(&b'=') {
        return false;
    }
    contains_ascii_fold(bytes, b"password")
        || contains_ascii_fold(bytes, b"passwd")
        || contains_ascii_fold(bytes, b"secret")
        || contains_ascii_fold(bytes, b"api_key")
        || contains_ascii_fold(bytes, b"apikey")
        || contains_ascii_fold(bytes, b"token")
        || contains_ascii_fold(bytes, b"authorization")
}

pub fn sanitize_payload_summary(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    if !may_contain_secret(raw) {
        if raw.len() <= MAX_PAYLOAD_SUMMARY_BYTES {
            return raw.to_string();
        }
        let mut cut = MAX_PAYLOAD_SUMMARY_BYTES - 3;
        while cut > 0 && !raw.is_char_boundary(cut) {
            cut -= 1;
        }
        return format!("{}...", &raw[..cut]);
    }
    let after_enc = if raw.contains("ENC(") {
        let mut out = String::with_capacity(raw.len());
        let mut rem = raw;
        while let Some(idx) = rem.find("ENC(") {
            out.push_str(&rem[..idx]);
            out.push_str(REDACTED_ENC_TOKEN);
            let after = &rem[idx + 4..];
            if let Some(close_idx) = after.find(')') {
                rem = &after[close_idx + 1..];
            } else {
                rem = "";
                break;
            }
        }
        out.push_str(rem);
        out
    } else {
        raw.to_string()
    };

    let after_bearer = bearer_secret_re().replace_all(&after_enc, "Bearer [REDACTED]");
    let sanitized = kv_secret_re()
        .replace_all(&after_bearer, |caps: &Captures| {
            let val = caps.get(3).map(|m| m.as_str()).unwrap_or("");
            if val.starts_with("ENC(")
                || val.starts_with("[REDACTED]")
                || val.eq_ignore_ascii_case("bearer")
            {
                caps.get(0).map(|m| m.as_str()).unwrap_or("").to_string()
            } else {
                format!("{}{}[REDACTED]", &caps[1], &caps[2])
            }
        })
        .into_owned();

    if sanitized.len() <= MAX_PAYLOAD_SUMMARY_BYTES {
        return sanitized;
    }
    let mut cut = MAX_PAYLOAD_SUMMARY_BYTES - 3;
    while cut > 0 && !sanitized.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}...", &sanitized[..cut])
}

//-----------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChannelMetric {
    pub channel: String,
    pub category: String,
    pub direction: String,
    pub frames: u64,
    pub bytes: u64,
    pub errors: u64,
    pub avg_latency_ms: f64,
    pub last_seen: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_payload: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EdgeReport {
    pub source: String,
    pub target: String,
    pub protocol: String,
    pub framing: String,
    pub active_conns: i64,
    pub total_frames: u64,
    pub total_bytes: u64,
    pub total_errors: u64,
    pub last_seen: String,
    pub is_external: bool,
    pub channels: Vec<ChannelMetric>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngestPayload {
    pub reporter: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    pub timestamp: String,
    pub enabled: bool,
    pub edges: Vec<EdgeReport>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReporterHealth {
    pub last_success_ms: i64,
    pub last_error_ms: i64,
    pub dropped_reports: u64,
    pub last_latency_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngestResponse {
    pub status: String,
    pub enabled: bool,
}

//-----------------------------------------------------------------------------------------------

#[repr(align(64))]
pub struct AtomicChannelEntry {
    pub channel: String,
    pub category: String,
    pub direction: String,
    pub frames: AtomicU64,
    pub bytes: AtomicU64,
    pub errors: AtomicU64,
    pub total_lat_us: AtomicU64,
    pub lat_samples: AtomicU64,
    pub last_seen_ms: AtomicI64,
    pub last_payload: RwLock<Option<String>>,
}

impl AtomicChannelEntry {
    pub fn new(channel: String, category: String, direction: String) -> Self {
        Self {
            channel,
            category,
            direction,
            frames: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            errors: AtomicU64::new(0),
            total_lat_us: AtomicU64::new(0),
            lat_samples: AtomicU64::new(0),
            last_seen_ms: AtomicI64::new(0),
            last_payload: RwLock::new(None),
        }
    }

    #[inline(always)]
    pub fn record(&self, byte_count: u64, lat_ms: f64, is_err: bool, payload: Option<&str>, now_ms: i64) {
        self.frames.fetch_add(1, Ordering::Relaxed);
        if byte_count > 0 {
            self.bytes.fetch_add(byte_count, Ordering::Relaxed);
        }
        if is_err {
            self.errors.fetch_add(1, Ordering::Relaxed);
        }
        if lat_ms > 0.0 {
            self.total_lat_us.fetch_add((lat_ms * 1000.0) as u64, Ordering::Relaxed);
            self.lat_samples.fetch_add(1, Ordering::Relaxed);
        }
        self.last_seen_ms.store(now_ms, Ordering::Relaxed);

        if let Some(p) = payload
            && !p.is_empty()
        {
            let sanitized = sanitize_payload_summary(p);
            if let Ok(mut lock) = self.last_payload.write() {
                *lock = Some(sanitized);
            }
        }
    }
}

//-----------------------------------------------------------------------------------------------

#[repr(align(64))]
pub struct AtomicEdgeEntry {
    pub source: String,
    pub target: String,
    pub protocol: String,
    pub framing: RwLock<String>,
    pub is_external: AtomicBool,
    pub active_conns: AtomicI64,
    pub total_frames: AtomicU64,
    pub total_bytes: AtomicU64,
    pub total_errors: AtomicU64,
    pub last_seen_ms: AtomicI64,
    pub channels: RwLock<HashMap<String, Arc<AtomicChannelEntry>>>,
}

impl AtomicEdgeEntry {
    pub fn new(source: String, target: String, protocol: String, framing: String) -> Self {
        Self {
            source,
            target,
            protocol,
            framing: RwLock::new(framing),
            is_external: AtomicBool::new(false),
            active_conns: AtomicI64::new(0),
            total_frames: AtomicU64::new(0),
            total_bytes: AtomicU64::new(0),
            total_errors: AtomicU64::new(0),
            last_seen_ms: AtomicI64::new(0),
            channels: RwLock::new(HashMap::new()),
        }
    }
}
