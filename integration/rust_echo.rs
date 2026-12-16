//! ESSENTIAL PROCESS:
//! Rust ManagedConnection SafeSocket echo probe verifying authoritative libsafesocket
//! wire interoperability, Write/Receive roundtrip, and WireTap SAFESOCKET telemetry.
//! Failure policy: Fail-Fast with non-zero exit status on wire or telemetry mismatch.
//!
//! DATA FLOW:
//! CLI port -> NetworkManager::connect_with_retry -> write -> receive -> close -> Assert WireTap snapshot
//!
//! KEY PARAMETERS:
//! - env::args()[1]: Loopback TCP port of the Go SafeSocket echo server.

use microservice_toolbox::conn_manager::manager::NetworkManager;
use microservice_toolbox::wiretap;
use std::io::Write;
use std::sync::Arc;

//-----------------------------------------------------------------------------------------------

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        let _ = writeln!(std::io::stderr(), "usage: transport_echo <port>");
        std::process::exit(1);
    }
    let port = args[1].clone();

    wiretap::reset();
    wiretap::set_enabled(true);
    wiretap::set_local_service("rust-echo-probe");

    let nm = Arc::new(NetworkManager::new(2, 25, 100, 2000, 1.5, 0.0));
    let mc = match nm.connect_with_retry("127.0.0.1".to_string(), port).await {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(std::io::stderr(), "Rust echo connect failed: {}", e);
            std::process::exit(1);
        }
    };
    if let Err(e) = mc.write(b"hello-from-rust").await {
        let _ = writeln!(std::io::stderr(), "Rust echo write failed: {}", e);
        std::process::exit(1);
    }
    let reply = match mc.receive(4096).await {
        Ok(r) => r,
        Err(e) => {
            let _ = writeln!(std::io::stderr(), "Rust echo receive failed: {}", e);
            std::process::exit(1);
        }
    };
    if reply.as_slice() != b"ECHO:hello-from-rust" {
        let _ = writeln!(
            std::io::stderr(),
            "Rust echo mismatch: {:?}",
            String::from_utf8_lossy(&reply)
        );
        std::process::exit(1);
    }
    let _ = mc.close().await;

    let snap = wiretap::snapshot();
    let ok = snap.iter().any(|e| {
        e.protocol == "SAFESOCKET" && e.total_frames >= 2 && e.active_conns == 0
    });
    if !ok {
        let _ = writeln!(
            std::io::stderr(),
            "Rust WireTap missing closed SAFESOCKET edge: {:?}",
            snap
        );
        std::process::exit(1);
    }
    let _ = writeln!(std::io::stderr(), "Rust: SafeSocket echo & WireTap OK");
}
