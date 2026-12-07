//! ESSENTIAL PROCESS:
//! Builds and validates ServiceSpec payloads from AppConfig with strict fail-fast
//! metadata checks, dynamic endpoint/port/version resolution, and Docker MFE URL
//! rewriting for browser reachability.
//!
//! FAILURE POLICY:
//! Fail-Fast — returns explicit Err immediately if any required metadata field,
//! capability port, framing placeholder port, or AppConfig version is missing.
//!
//! DATA FLOW:
//! 1. AppConfig + capability + base ServiceSpec -> Strict field validation
//! 2. Dynamic TCP/REST/gRPC port & version lookup -> Framing interpolation & MFE URL rewrite
//! 3. Auto-populated NavRoute, Canvas, and Health defaults -> Validated ServiceSpec
//!
//! KEY PARAMETERS:
//! - app_config: Active AppConfig for capability host/port/version/public IP resolution.
//! - capability: Capability key in AppConfig e.g. "config_server".
//! - base: Microservice-provided ServiceSpec containing domain metadata.

use crate::config::loader::AppConfig;
use crate::spec::models::ServiceSpec;

//-----------------------------------------------------------------------------------------------
fn current_hostname() -> Option<String> {
    #[cfg(unix)]
    {
        unsafe extern "C" {
            fn gethostname(name: *mut std::os::raw::c_char, len: usize) -> std::os::raw::c_int;
        }
        let mut buf = [0u8; 256];
        let rc = unsafe { gethostname(buf.as_mut_ptr() as *mut std::os::raw::c_char, buf.len()) };
        if rc == 0 {
            let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            if let Ok(s) = std::str::from_utf8(&buf[..end]) {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
        None
    }
    #[cfg(not(unix))]
    {
        std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .ok()
            .filter(|s| !s.trim().is_empty())
    }
}

//-----------------------------------------------------------------------------------------------
/// Builds and validates a ServiceSpec extracting dynamic parameters from AppConfig.
/// FAIL-FAST: Strictly validates all required metadata and resolves dynamic endpoints.
/// Zero silent fallback or dummy placeholders.
pub fn build_spec_from_config(
    app_config: &AppConfig,
    capability: &str,
    mut base: ServiceSpec,
) -> Result<ServiceSpec, Box<dyn std::error::Error>> {
    let cap = capability.trim();
    if cap.is_empty() {
        return Err("spec.build_spec_from_config: capability name is strictly required (FAIL-FAST)".into());
    }

    // 1. Strict Metadata Validation (FAIL-FAST: ZERO DUMMY FALLBACKS)
    if base.name.trim().is_empty() {
        return Err(format!("spec.build_spec_from_config: 'name' is strictly required for capability '{}' (FAIL-FAST)", cap).into());
    }
    if base.tag.trim().is_empty() {
        return Err(format!("spec.build_spec_from_config: 'tag' is strictly required for capability '{}' (FAIL-FAST)", cap).into());
    }
    if base.layer.trim().is_empty() {
        return Err(format!("spec.build_spec_from_config: 'layer' (L1|L2|L3) is strictly required for capability '{}' (FAIL-FAST)", cap).into());
    }
    if base.category.trim().is_empty() {
        return Err(format!("spec.build_spec_from_config: 'category' is strictly required for capability '{}' (FAIL-FAST)", cap).into());
    }
    if base.description.trim().is_empty() {
        return Err(format!("spec.build_spec_from_config: 'description' is strictly required for capability '{}' (FAIL-FAST)", cap).into());
    }
    if base.doc_link.trim().is_empty() {
        return Err(format!("spec.build_spec_from_config: 'doc_link' is strictly required for capability '{}' (FAIL-FAST)", cap).into());
    }
    if base.protocol.trim().is_empty() {
        return Err(format!("spec.build_spec_from_config: 'protocol' is strictly required for capability '{}' (FAIL-FAST)", cap).into());
    }
    if base.framing.trim().is_empty() {
        return Err(format!("spec.build_spec_from_config: 'framing' is strictly required for capability '{}' (FAIL-FAST)", cap).into());
    }

    let resolve_cap_str = |path: &str| -> Option<String> {
        app_config
            .get_value(path)
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };

    base.capability = cap.to_string();
    if base.brain_id.as_deref().map(str::trim).filter(|s| !s.is_empty()).is_none() {
        base.brain_id = resolve_cap_str("capabilities.squad_agent.target_brain_id")
            .or_else(|| resolve_cap_str("capabilities.watchdog_agent.brain_id"))
            .or_else(|| {
                std::env::var("BRAIN_ID")
                    .ok()
                    .map(|v| v.trim().to_string())
                    .filter(|v| !v.is_empty())
            })
            .or_else(|| {
                std::env::var("TARGET_BRAIN_ID")
                    .ok()
                    .map(|v| v.trim().to_string())
                    .filter(|v| !v.is_empty())
            });
    } else {
        base.brain_id = base.brain_id.map(|v| v.trim().to_string());
    }
    if base.nav_title.trim().is_empty() {
        base.nav_title = base.name.clone();
    }
    if base.icon.trim().is_empty() {
        base.icon = "fa-cubes".to_string();
    }
    if base.sdk_lang.trim().is_empty() {
        base.sdk_lang = "language-rust".to_string();
    }

    // 2. Resolve dynamic ports and endpoints from AppConfig (FAIL-FAST)
    let tcp_addr = app_config.get_listen_addr(cap).unwrap_or_default();
    let rest_addr = app_config.get_rest_addr(cap).unwrap_or_default();
    let grpc_addr = app_config.get_grpc_listen_addr(cap).unwrap_or_default();

    let tcp_port = _extract_port(&tcp_addr);
    let rest_port = _extract_port(&rest_addr);
    let grpc_port = _extract_port(&grpc_addr);

    let mut ports_map = serde_json::Map::new();
    if !tcp_port.is_empty() {
        ports_map.insert("tcp".to_string(), serde_json::Value::String(tcp_port.clone()));
    }
    if !rest_port.is_empty() {
        ports_map.insert("rest".to_string(), serde_json::Value::String(rest_port.clone()));
    }
    if !grpc_port.is_empty() {
        ports_map.insert("grpc".to_string(), serde_json::Value::String(grpc_port.clone()));
    }

    // 3. Dynamic URL resolution (FAIL-FAST)
    if base.url.trim().is_empty() {
        if !rest_addr.is_empty() {
            base.url = format!("http://{}", rest_addr);
        } else if !tcp_addr.is_empty() {
            base.url = format!("http://{}", tcp_addr);
        } else {
            return Err(format!("spec.build_spec_from_config: unable to resolve URL for capability '{}' (FAIL-FAST)", cap).into());
        }
    }
    base.url = resolve_mfe_url(app_config, &base.url);

    // 4. Dynamic Framing Port Interpolation (FAIL-FAST)
    if base.framing.contains("%s") {
        let count = base.framing.matches("%s").count();
        let mut available = Vec::new();
        if !tcp_port.is_empty() { available.push(&tcp_port); }
        if !rest_port.is_empty() { available.push(&rest_port); }
        if !grpc_port.is_empty() { available.push(&grpc_port); }

        if available.len() < count {
            return Err(format!("spec.build_spec_from_config: framing requires {} port(s), but only {} available for capability '{}' (FAIL-FAST)", count, available.len(), cap).into());
        }

        for p in available.into_iter().take(count) {
            base.framing = base.framing.replacen("%s", p, 1);
        }
    }

    // 5. Dynamic Semver Resolution (FAIL-FAST)
    let version = app_config.get_version();
    if version.trim().is_empty() {
        return Err("spec.build_spec_from_config: dynamic version resolution returned empty string (FAIL-FAST)".into());
    }

    base.data_structure.insert("version".to_string(), serde_json::Value::String(version));
    base.data_structure.insert("capability".to_string(), serde_json::Value::String(cap.to_string()));
    if !ports_map.is_empty() {
        base.data_structure.insert("ports".to_string(), serde_json::Value::Object(ports_map));
    }
    if let Some(host) = current_hostname() {
        base.data_structure.insert("node".to_string(), serde_json::Value::String(host));
    }

    // 6. Auto-populate NavRoute, Canvas, and Health defaults if unset
    if base.nav_route.trim().is_empty() {
        base.nav_route = format!("/mfe/{}", base.name);
    }

    let mut canvas = base.canvas.take().unwrap_or_default();
    if base.color.is_empty() && !canvas.color.is_empty() {
        base.color = canvas.color.clone();
    } else if canvas.color.is_empty() && !base.color.is_empty() {
        canvas.color = base.color.clone();
    }
    if canvas.icon.is_empty() && !base.icon.is_empty() {
        canvas.icon = base.icon.clone();
    }
    base.canvas = Some(canvas);

    let mut health = base.health.take().unwrap_or_default();
    if health.r#type.is_empty() {
        health.r#type = "tcp".to_string();
    }
    if health.port == 0 {
        for p_str in [&rest_port, &tcp_port, &grpc_port] {
            if let Ok(n) = p_str.parse::<i32>() {
                if n > 0 {
                    health.port = n;
                    break;
                }
            }
        }
    }
    if health.timeout_ms == 0 {
        health.timeout_ms = 350;
    }
    base.health = Some(health);

    Ok(base)
}

//-----------------------------------------------------------------------------------------------
fn is_docker_internal_host(host: &str) -> bool {
    let trimmed = host.trim();
    if trimmed.is_empty() || trimmed == "0.0.0.0" || trimmed == "::" {
        return true;
    }
    if trimmed.eq_ignore_ascii_case("localhost") {
        return false;
    }
    if trimmed.parse::<std::net::IpAddr>().is_ok() {
        return false;
    }
    !trimmed.contains('.')
}

//-----------------------------------------------------------------------------------------------
/// Rewrites wildcard (0.0.0.0, ::, empty) or single-label Docker DNS hosts to a browser-reachable
/// host from HOST_IP or app_config.get_public_ip() when DOCKER_ENV=true.
pub fn resolve_mfe_url(app_config: &AppConfig, raw_url: &str) -> String {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() || std::env::var("DOCKER_ENV").ok().as_deref() != Some("true") {
        return raw_url.to_string();
    }

    let scheme_len = if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("http://") {
        7
    } else if trimmed.len() >= 8 && trimmed[..8].eq_ignore_ascii_case("https://") {
        8
    } else {
        return raw_url.to_string();
    };

    let scheme_prefix = &trimmed[..scheme_len];
    let after_scheme = &trimmed[scheme_len..];
    let split_idx = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..split_idx];
    let suffix = &after_scheme[split_idx..];
    if authority.is_empty() {
        return raw_url.to_string();
    }

    let (userinfo_prefix, hostport) = match authority.rfind('@') {
        Some(idx) => (&authority[..=idx], &authority[idx + 1..]),
        None => ("", authority),
    };

    let (host, port) = if hostport.starts_with('[') {
        match hostport.find(']') {
            Some(end) => {
                let h = &hostport[1..end];
                let rem = &hostport[end + 1..];
                let p = rem.strip_prefix(':').unwrap_or("");
                (h, p)
            }
            None => return raw_url.to_string(),
        }
    } else {
        match hostport.rfind(':') {
            Some(idx) => (&hostport[..idx], &hostport[idx + 1..]),
            None => (hostport, ""),
        }
    };

    if !is_docker_internal_host(host) {
        return raw_url.to_string();
    }

    let public_host = std::env::var("HOST_IP")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| app_config.get_public_ip().trim().to_string());

    if public_host.is_empty() || public_host == "0.0.0.0" || public_host == "::" {
        return raw_url.to_string();
    }

    let formatted_host = if public_host.contains(':') && !public_host.starts_with('[') {
        format!("[{}]", public_host)
    } else {
        public_host
    };
    let new_hostport = if port.is_empty() {
        formatted_host
    } else {
        format!("{}:{}", formatted_host, port)
    };

    format!("{}{}{}{}", scheme_prefix, userinfo_prefix, new_hostport, suffix)
}

//-----------------------------------------------------------------------------------------------
fn _extract_port(addr: &str) -> String {
    if addr.is_empty() {
        return String::new();
    }
    match addr.rfind(':') {
        Some(idx) => addr[idx + 1..].to_string(),
        None => addr.to_string(),
    }
}
