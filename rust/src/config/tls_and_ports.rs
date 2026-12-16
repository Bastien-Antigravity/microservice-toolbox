//! ESSENTIAL PROCESS:
//! Defines LocalTLSConfig X.509 mTLS configuration parsing and startup unique-port
//! collision validation helpers extracted from AppConfig in config/loader.rs.
//!
//! DATA FLOW:
//! 1. Input: YAML `local:` mappings and `AppConfig` capability endpoints.
//! 2. Logic: Extracts trimmed TLS paths, verifies client mTLS flags, and checks unique IP:Port pairs.
//! 3. Output: `LocalTLSConfig` structs and `Result<(), String>` port validation results.
//!
//! KEY PARAMETERS:
//! - cert_file / key_file / ca_file: Service-private X.509 PEM paths.
//! - verify_client: Optional override controlling mTLS peer certificate verification.

use serde::{Deserialize, Serialize};
use serde_yml::Value;
use std::collections::HashMap;

use crate::config::loader::AppConfig;

//-----------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalTLSConfig {
    pub cert_file: String,
    pub key_file: String,
    pub ca_file: String,
    pub verify_client: Option<bool>,
}

//-----------------------------------------------------------------------------------------------

impl LocalTLSConfig {
    /// Returns true when mTLS client verification is active.
    /// Defaults to true whenever `ca_file` is configured and `verify_client` is not explicitly `false`.
    pub fn should_verify_client(&self) -> bool {
        self.verify_client
            .unwrap_or_else(|| !self.ca_file.trim().is_empty())
    }

    /// Returns true when all fields are unset/empty.
    pub fn is_empty(&self) -> bool {
        self.cert_file.is_empty()
            && self.key_file.is_empty()
            && self.ca_file.is_empty()
            && self.verify_client.is_none()
    }
}

//-----------------------------------------------------------------------------------------------

pub(crate) fn extract_local_tls_config(raw: Option<&Value>) -> LocalTLSConfig {
    let Some(Value::Mapping(map)) = raw else {
        return LocalTLSConfig::default();
    };

    let extract_trimmed = |field: &str| -> String {
        map.get(field)
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    };

    let verify_client = match map.get("verify_client") {
        Some(Value::Bool(b)) => Some(*b),
        Some(Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        },
        _ => None,
    };

    LocalTLSConfig {
        cert_file: extract_trimmed("cert_file"),
        key_file: extract_trimmed("key_file"),
        ca_file: extract_trimmed("ca_file"),
        verify_client,
    }
}

//-----------------------------------------------------------------------------------------------

pub(crate) fn validate_unique_ports_impl(app_config: &AppConfig) -> Result<(), String> {
    let caps = match app_config.get_value("capabilities") {
        Some(Value::Mapping(m)) => m,
        _ => return Ok(()),
    };

    let normalize_ip = |ip: &str| -> String {
        let ip = ip.trim().trim_matches(&['[', ']'][..]).to_lowercase();
        if ip == "localhost" {
            "127.0.0.1".to_string()
        } else {
            ip
        }
    };

    let is_wildcard_ip = |ip: &str| -> bool { ip == "0.0.0.0" || ip == "::" };

    let mut seen = HashMap::new();

    let mut check_and_add = |ip: &str, port: i64, desc: &str| -> Result<(), String> {
        let nip = normalize_ip(ip);
        for (seen_key, seen_desc) in &seen {
            let (seen_ip, seen_port): &(String, i64) = seen_key;
            if *seen_port == port
                && (nip == *seen_ip || is_wildcard_ip(&nip) || is_wildcard_ip(seen_ip))
            {
                return Err(format!(
                    "duplicate endpoint detected: {}:{} for {} conflicts with {}:{} for {}",
                    ip, port, desc, seen_ip, seen_port, seen_desc
                ));
            }
        }
        seen.insert((nip, port), desc.to_string());
        Ok(())
    };

    let parse_valid_port = |port_str: &str, desc: &str| -> Result<i64, String> {
        let trimmed = port_str.trim();
        let p = trimmed.parse::<i64>().map_err(|_| {
            format!("invalid port '{}' for {}: must be an integer in 1..65535", trimmed, desc)
        })?;
        if !(1..=65535).contains(&p) {
            return Err(format!(
                "invalid port '{}' for {}: out of TCP/UDP range 1..65535",
                trimmed, desc
            ));
        }
        Ok(p)
    };

    let mut check_addr = |addr: &str, desc: &str| -> Result<(), String> {
        if let Some((host, port_str)) = addr.rsplit_once(':') {
            let p = parse_valid_port(port_str, desc)?;
            return check_and_add(host, p, desc);
        }
        Ok(())
    };

    for (cap_key, cap_val) in caps {
        let Some(cap_name) = cap_key.as_str() else {
            continue;
        };
        if let Some(cap_map) = cap_val.as_mapping() {
            for (raw_key, label) in [("port", "TCP"), ("grpc_port", "gRPC"), ("rest_port", "REST")] {
                if let Some(raw_val) = cap_map.get(Value::String(raw_key.to_string())) {
                    let raw_str = match raw_val {
                        Value::String(s) => s.trim().to_string(),
                        Value::Number(n) => n.to_string(),
                        Value::Null => String::new(),
                        other => format!("{:?}", other),
                    };
                    if !raw_str.is_empty() {
                        let _ = parse_valid_port(&raw_str, &format!("{} ({})", cap_name, label))?;
                    }
                }
            }
        }
        if let Ok(addr) = app_config.get_listen_addr(cap_name) {
            check_addr(&addr, &format!("{} (TCP)", cap_name))?;
        }
        if let Ok(addr) = app_config.get_grpc_listen_addr(cap_name) {
            check_addr(&addr, &format!("{} (gRPC)", cap_name))?;
        }
        if let Ok(addr) = app_config.get_rest_addr(cap_name) {
            check_addr(&addr, &format!("{} (REST)", cap_name))?;
        }
    }
    Ok(())
}
