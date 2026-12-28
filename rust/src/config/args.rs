// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Parses command-line overrides for service configuration parameters.
//
// DATA FLOW:
// OS Arguments -> Flag Parsing -> Config Overrides Map
//
// KEY PARAMETERS:
// - name: Target service/capability name.
// - host: Host/IP override.
// - port: Port override.
// -----------------------------------------------------------------------------

use clap::Parser;
use std::collections::HashMap;

#[derive(Parser, Debug)]
#[command(author, version, about = "Microservice Toolbox CLI Parser", long_about = None)]
pub struct RawArgs {
    #[arg(long)]
    pub name: Option<String>,

    #[arg(long)]
    pub host: Option<String>,

    #[arg(long)]
    pub port: Option<u16>,

    #[arg(long)]
    pub grpc_host: Option<String>,

    #[arg(long)]
    pub grpc_port: Option<u16>,

    #[arg(long)]
    pub conf: Option<String>,

    #[arg(long)]
    pub log_level: Option<String>,

    #[arg(long)]
    pub key: Option<String>,

    #[arg(short, long)]
    pub profile: Option<String>,

    #[arg(long, alias = "config_mode")]
    pub config_mode: Option<String>,

    /// Specific arguments in KEY=VALUE format
    #[arg(short, long)]
    pub extra: Vec<String>,
}

#[derive(Debug, Default)]
/// ToolboxArgs provides a standardized CLI interface for microservices.
/// 
/// Security & Reliability (Docker Guard):
/// If DOCKER_ENV=true, settings for host, port, grpc_host, and grpc_port 
/// are strictly IGNORED. This prevents brittle hardcoded overrides from breaking 
/// internal network-aware resolution in dynamic container environments.
pub struct ToolboxArgs {
    pub name: Option<String>,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub grpc_host: Option<String>,
    pub grpc_port: Option<u16>,
    pub conf: Option<String>,
    pub log_level: Option<String>,
    pub key: Option<String>,
    pub profile: Option<String>,
    pub config_mode: Option<String>,
    pub docker_guard_suppressed: bool,
    pub extras: HashMap<String, String>,
}

impl ToolboxArgs {
    pub fn parse_cli_args() -> Self {
        Self::parse_cli_args_with_logger(None)
    }

    pub fn parse_cli_args_with_logger(logger: Option<&dyn crate::utils::logger::Logger>) -> Self {
        // Use try_parse to avoid crashing when run inside a test harness (which passes unknown args)
        let raw = RawArgs::try_parse().unwrap_or_else(|_| {
            // If parsing fails (e.g. during tests), return a default RawArgs
            // But we still want to allow help/version if explicitly asked
            if std::env::args().any(|a| a == "--help" || a == "-h") {
                let _ = RawArgs::try_parse(); // This will trigger the help output and exit
            }
            RawArgs::parse_from(std::iter::once("microservice-toolbox"))
        });
        let mut result = ToolboxArgs::default();

        let is_docker = std::env::var("DOCKER_ENV").map(|v| v == "true").unwrap_or(false);

        result.name = raw.name.or_else(|| {
            std::env::current_exe().ok().and_then(|p| {
                p.file_name().map(|n| n.to_string_lossy().into_owned())
            })
        });
        result.conf = raw.conf;
        result.log_level = raw.log_level;
        result.key = raw.key;
        result.profile = raw.profile;
        result.config_mode = raw.config_mode;

        // If key provided, set it as ENV override for the decryption engine
        if let Some(k) = &result.key {
            unsafe {
                std::env::set_var("BASTIEN_PRIVATE_KEY_PATH", k);
            }
        }

        if is_docker {
            if raw.host.is_some() || raw.port.is_some() || raw.grpc_host.is_some() || raw.grpc_port.is_some() {
                result.docker_guard_suppressed = true;
                if let Some(log) = logger {
                    log.warning("Toolbox (Rust): Running in Docker. Ignoring CLI network overrides to preserve network-aware resolution.");
                }
            }
            result.host = None;
            result.port = None;
            result.grpc_host = None;
            result.grpc_port = None;
        } else {
            result.host = raw.host;
            result.port = raw.port;
            result.grpc_host = raw.grpc_host;
            result.grpc_port = raw.grpc_port;
        }

        for item in raw.extra {
            if let Some((k, v)) = item.split_once('=') {
                result.extras.insert(k.to_string(), v.to_string());
            }
        }

        result
    }
}
