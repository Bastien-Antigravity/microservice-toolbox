//! ESSENTIAL PROCESS:
//! Provides Exchange Contract helpers and static IDL schema extractors for
//! Protobuf (.proto) and Cap'n Proto (.capnp) definitions with polyglot parity
//! across Go, Python, Rust, C++, and C.
//!
//! DATA FLOW:
//! 1. Raw .proto / .capnp IDL text or address strings -> Extractor functions
//! 2. Parsed ContractOperation vectors & UTC-stamped ContractsEnvelope
//!
//! KEY PARAMETERS:
//! - proto_text: Raw .proto IDL source text.
//! - capnp_text: Raw .capnp schema text (e.g., LOGGER_CAPNP_SCHEMA).
//! - addr: Network host:port string for port/display normalization.

use crate::spec::models::{ContractOperation, ContractsEnvelope, ExchangeContract};
use chrono::SecondsFormat;
use regex::Regex;
use std::path::Path;

//-----------------------------------------------------------------------------------------------
/// Extracts the TCP/UDP port integer from a host:port string.
pub fn resolve_contract_port(addr: &str) -> i32 {
    let clean = addr.trim();
    if clean.is_empty() {
        return 0;
    }
    if let Some(idx) = clean.rfind(':') {
        if let Ok(port) = clean[idx + 1..].trim().parse::<i32>() {
            if port > 0 && port <= 65535 {
                return port;
            }
        }
    }
    0
}

//-----------------------------------------------------------------------------------------------
/// Normalizes wildcard or shorthand bind addresses into displayable addresses.
pub fn display_address(addr: &str) -> String {
    let clean = addr.trim();
    if clean.is_empty() {
        return "dynamic".to_string();
    }
    if clean.starts_with(':') {
        return format!("127.0.0.1{}", clean);
    }
    if let Some(rest) = clean.strip_prefix("0.0.0.0:") {
        return format!("127.0.0.1:{}", rest);
    }
    clean.to_string()
}

//-----------------------------------------------------------------------------------------------
/// Reads an embedded or disk schema file cleanly, returning empty string when missing.
pub fn read_schema_file<P: AsRef<Path>>(file_path: P) -> String {
    std::fs::read_to_string(file_path).unwrap_or_default()
}

//-----------------------------------------------------------------------------------------------
/// Wraps microservice-owned contracts with explicit reliability and exhaustiveness flags.
pub fn new_contracts_envelope_with_options(
    service: &str,
    version: &str,
    source: &str,
    contracts: Vec<ExchangeContract>,
    reliable: bool,
    exhaustive: bool,
) -> ContractsEnvelope {
    let ver = version.trim().to_string();
    let src = if source.trim().is_empty() {
        format!("{} runtime", service)
    } else {
        source.to_string()
    };
    ContractsEnvelope {
        service: service.to_string(),
        version: ver,
        reliable,
        exhaustive,
        generated_at: chrono::Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
        source: src,
        contracts,
    }
}

//-----------------------------------------------------------------------------------------------
/// Wraps microservice-owned contracts with UTC generation metadata.
pub fn new_contracts_envelope(
    service: &str,
    version: &str,
    source: &str,
    contracts: Vec<ExchangeContract>,
) -> ContractsEnvelope {
    new_contracts_envelope_with_options(service, version, source, contracts, true, true)
}

//-----------------------------------------------------------------------------------------------
/// Alias matching Python's `build_contracts_envelope`.
pub fn build_contracts_envelope(
    service: &str,
    version: &str,
    source: &str,
    contracts: Vec<ExchangeContract>,
) -> ContractsEnvelope {
    new_contracts_envelope(service, version, source, contracts)
}

//-----------------------------------------------------------------------------------------------
fn extract_brace_body(text: &str, open_idx: usize) -> Option<(&str, usize)> {
    let bytes = text.as_bytes();
    if open_idx >= bytes.len() || bytes[open_idx] != b'{' {
        return None;
    }
    let mut depth = 0usize;
    for (idx, &b) in bytes.iter().enumerate().skip(open_idx) {
        if b == b'{' {
            depth += 1;
        } else if b == b'}' {
            depth -= 1;
            if depth == 0 {
                return Some((&text[open_idx + 1..idx], idx));
            }
        }
    }
    None
}

fn strip_c_style_comments(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut in_string = false;
    let mut in_line = false;
    let mut in_block = false;
    let mut i = 0;

    while i < bytes.len() {
        let c = bytes[i];
        if in_line {
            if c == b'\n' {
                in_line = false;
                out.push('\n');
            }
            i += 1;
            continue;
        }
        if in_block {
            if c == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                in_block = false;
                i += 2;
                continue;
            }
            if c == b'\n' {
                out.push('\n');
            }
            i += 1;
            continue;
        }
        if in_string {
            if c == b'\\' && i + 1 < bytes.len() {
                let ch_start = i;
                i += 2;
                if let Some(slice) = text.get(ch_start..i) {
                    out.push_str(slice);
                }
                continue;
            }
            let ch = text[i..].chars().next().unwrap();
            out.push(ch);
            if ch == '"' {
                in_string = false;
            }
            i += ch.len_utf8();
            continue;
        }
        if c == b'"' {
            in_string = true;
            out.push('"');
            i += 1;
        } else if c == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            in_line = true;
            i += 2;
        } else if c == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            in_block = true;
            i += 2;
        } else {
            let ch = text[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn strip_hash_comments(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut in_string = false;
    let mut in_comment = false;
    let mut i = 0;

    while i < bytes.len() {
        let c = bytes[i];
        if in_comment {
            if c == b'\n' {
                in_comment = false;
                out.push('\n');
            }
            i += 1;
            continue;
        }
        if in_string {
            if c == b'\\' && i + 1 < bytes.len() {
                let ch_start = i;
                i += 2;
                if let Some(slice) = text.get(ch_start..i) {
                    out.push_str(slice);
                }
                continue;
            }
            let ch = text[i..].chars().next().unwrap();
            out.push(ch);
            if ch == '"' {
                in_string = false;
            }
            i += ch.len_utf8();
            continue;
        }
        if c == b'"' {
            in_string = true;
            out.push('"');
            i += 1;
        } else if c == b'#' {
            in_comment = true;
            i += 1;
        } else {
            let ch = text[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

//-----------------------------------------------------------------------------------------------
/// Parses protobuf service and RPC declarations from raw .proto IDL text.
pub fn extract_proto_operations(proto_text: &str) -> Vec<ContractOperation> {
    let mut ops = Vec::new();
    if proto_text.is_empty() {
        return ops;
    }
    let clean = strip_c_style_comments(proto_text);

    static PKG_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static SVC_HEAD_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static RPC_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();

    let pkg_re = PKG_RE.get_or_init(|| {
        Regex::new(r"(?m)^\s*package\s+([A-Za-z0-9_.]+)\s*;").expect("valid pkg regex")
    });
    let pkg_prefix = pkg_re
        .captures(&clean)
        .and_then(|c| c.get(1))
        .map(|m| format!("{}.", m.as_str()))
        .unwrap_or_default();

    let svc_head_re = SVC_HEAD_RE.get_or_init(|| {
        Regex::new(r"\bservice\s+([A-Za-z0-9_]+)\s*\{").expect("valid svc regex")
    });
    let rpc_re = RPC_RE.get_or_init(|| {
        Regex::new(
            r"rpc\s+([A-Za-z0-9_]+)\s*\(\s*(stream\s+)?([A-Za-z0-9_.]+)\s*\)\s+returns\s*\(\s*(stream\s+)?([A-Za-z0-9_.]+)\s*\)",
        )
        .expect("valid rpc regex")
    });

    let mut pos = 0usize;
    while pos < clean.len() {
        let Some(caps) = svc_head_re.captures(&clean[pos..]) else {
            break;
        };
        let full_match = caps.get(0).unwrap();
        let svc_name = caps.get(1).unwrap().as_str();
        let open_brace = pos + full_match.end() - 1;
        let Some((body, close_idx)) = extract_brace_body(&clean, open_brace) else {
            break;
        };

        for rpc in rpc_re.captures_iter(body) {
            let rpc_name = rpc.get(1).unwrap().as_str();
            let in_stream = rpc.get(2).is_some();
            let in_type = rpc.get(3).unwrap().as_str();
            let out_stream = rpc.get(4).is_some();
            let out_type = rpc.get(5).unwrap().as_str();

            let kind = match (in_stream, out_stream) {
                (true, true) => "BIDI_STREAM",
                (false, true) => "SERVER_STREAM",
                (true, false) => "CLIENT_STREAM",
                (false, false) => "RPC",
            };

            ops.push(ContractOperation {
                name: rpc_name.to_string(),
                kind: kind.to_string(),
                target: format!("{}{}/{}", pkg_prefix, svc_name, rpc_name),
                input: format!("{}{}", if in_stream { "stream " } else { "" }, in_type),
                output: format!("{}{}", if out_stream { "stream " } else { "" }, out_type),
                description: format!("{}.{}", svc_name, rpc_name),
            });
        }

        pos = close_idx + 1;
    }

    ops
}

//-----------------------------------------------------------------------------------------------
fn compact_capnp_lines(block: &str) -> Vec<String> {
    let mut out = Vec::new();
    for raw in block.lines() {
        let mut line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(cidx) = line.find('#') {
            line = line[..cidx].trim();
        }
        let cleaned = line.trim_end_matches(';').trim();
        if !cleaned.is_empty() {
            out.push(cleaned.to_string());
        }
    }
    out
}

//-----------------------------------------------------------------------------------------------
/// Parses enum and struct declarations from raw .capnp IDL text.
pub fn extract_capnp_operations(capnp_text: &str) -> Vec<ContractOperation> {
    let mut ops = Vec::new();
    if capnp_text.is_empty() {
        return ops;
    }
    let clean = strip_hash_comments(capnp_text);

    static CAPNP_ENUM_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static CAPNP_STRUCT_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();

    for (kw, kind, target_pfx, is_output, desc) in [
        ("enum", "ENUM", "enum ", true, "Cap'n Proto enum definition"),
        ("struct", "STRUCT", "struct ", false, "Cap'n Proto wire struct definition"),
    ] {
        let head_re = match kw {
            "enum" => CAPNP_ENUM_RE.get_or_init(|| {
                Regex::new(r"\benum\s+([A-Za-z0-9_]+)\s*\{").expect("valid capnp enum regex")
            }),
            _ => CAPNP_STRUCT_RE.get_or_init(|| {
                Regex::new(r"\bstruct\s+([A-Za-z0-9_]+)\s*\{").expect("valid capnp struct regex")
            }),
        };
        let mut pos = 0usize;
        while pos < clean.len() {
            let Some(caps) = head_re.captures(&clean[pos..]) else {
                break;
            };
            let full_match = caps.get(0).unwrap();
            let name = caps.get(1).unwrap().as_str();
            let open_brace = pos + full_match.end() - 1;
            let Some((body, close_idx)) = extract_brace_body(&clean, open_brace) else {
                break;
            };
            let lines = compact_capnp_lines(body);
            ops.push(ContractOperation {
                name: name.to_string(),
                kind: kind.to_string(),
                target: format!("{}{}", target_pfx, name),
                input: if is_output { String::new() } else { lines.join("; ") },
                output: if is_output { lines.join(", ") } else { String::new() },
                description: desc.to_string(),
            });
            pos = close_idx + 1;
        }
    }

    ops
}
