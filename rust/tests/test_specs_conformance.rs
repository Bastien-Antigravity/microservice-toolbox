// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Executes the shared polyglot behavioral contract specifications in specs/
// (ownership.yaml and test-vectors/*.json) against the Rust microservice-toolbox SDK.
//
// DATA FLOW:
// specs/ownership.yaml + specs/test-vectors/*.json -> Rust SDK calls -> Conformance assertions
//
// KEY PARAMETERS:
// - CARGO_MANIFEST_DIR/../specs: Repository root specs/ directory.
// -----------------------------------------------------------------------------

use microservice_toolbox::config::load_config;
use microservice_toolbox::lifecycle::{CancelToken, LifecycleManager};
use microservice_toolbox::wiretap::{
    EdgeReport, IngestPayload, configure_from_config, is_enabled, merge_remote_payload, reset,
    sanitize_payload_summary, set_enabled, set_reporter_ttl, set_web_hub_url, shutdown_reporter,
    snapshot,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

static ENV_AND_WIRETAP_LOCK: Mutex<()> = Mutex::new(());

fn specs_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("rust crate parent")
        .join("specs")
}

#[test]
fn test_specs_ownership_map_valid() {
    let raw = std::fs::read_to_string(specs_dir().join("ownership.yaml")).expect("read ownership.yaml");
    let doc: serde_yml::Value = serde_yml::from_str(&raw).expect("parse ownership.yaml");
    assert_eq!(doc["schema_version"].as_i64(), Some(1));
    assert_eq!(doc["architecture"].as_str(), Some("standards-first-thin-adapter"));
    let resp = doc["responsibilities"].as_mapping().expect("responsibilities map");
    for key in [
        "tcp_framing_tls_handshake",
        "reliable_udp_delivery",
        "connection_retry_policy",
        "config_resolution_live_sync",
        "lifecycle_shutdown",
        "wiretap_telemetry",
    ] {
        let entry = resp
            .get(serde_yml::Value::String(key.to_string()))
            .unwrap_or_else(|| panic!("missing ownership entry {}", key));
        assert!(!entry["owner"].as_str().unwrap_or("").is_empty());
        assert!(!entry["toolbox_role"].as_str().unwrap_or("").is_empty());
        assert!(entry["layer"].as_i64().unwrap_or(0) >= 2);
        assert!(entry["forbidden_duplication"].as_sequence().map(|s| !s.is_empty()).unwrap_or(false));
    }
}

#[test]
fn test_specs_config_modes_and_status() {
    let _guard = ENV_AND_WIRETAP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let raw = std::fs::read_to_string(specs_dir().join("test-vectors").join("config_modes.json"))
        .expect("read config_modes.json");
    let vec: serde_json::Value = serde_json::from_str(&raw).expect("parse config_modes.json");

    let tmp_dir = std::env::temp_dir().join(format!("toolbox_spec_cfg_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp_dir);
    let cfg_path = tmp_dir.join("config.yaml");
    std::fs::write(
        &cfg_path,
        "common:\n  name: spec-rs-svc\ncapabilities:\n  config_server:\n    ip: '127.0.0.1'\n    port: '1'\n  spec_rs_svc:\n    ip: '127.0.0.1'\n    port: '19913'\n",
    )
    .expect("write temp config");

    unsafe {
        std::env::set_var("CONFIG_PATH", cfg_path.to_str().unwrap());
    }

    for tc in vec["mode_cases"].as_array().expect("mode_cases array") {
        let mode = tc["config_mode"].as_str().unwrap();
        let profile = tc["profile"].as_str().unwrap();
        let expect_error = tc["expect_error"].as_bool().unwrap();
        unsafe {
            std::env::set_var("CONFIG_MODE", mode);
        }
        let res = load_config(profile);
        if expect_error {
            assert!(res.is_err(), "expected error for case {}", tc["name"]);
        } else {
            let ac = res.unwrap_or_else(|e| panic!("case {} failed: {}", tc["name"], e));
            let st = ac.status();
            assert!(st.ready);
            assert_eq!(st.mode.as_str(), tc["expected_mode"].as_str().unwrap());
            assert_eq!(st.remote_sync.as_str(), tc["expected_remote_sync"].as_str().unwrap());
        }
    }

    unsafe {
        std::env::remove_var("CONFIG_MODE");
        std::env::remove_var("CONFIG_PATH");
    }
    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn test_specs_wiretap_multi_instance_and_bounds() {
    let _guard = ENV_AND_WIRETAP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let raw = std::fs::read_to_string(specs_dir().join("test-vectors").join("wiretap_aggregation.json"))
        .expect("read wiretap_aggregation.json");
    let vec: serde_json::Value = serde_json::from_str(&raw).expect("parse wiretap_aggregation.json");

    reset();
    set_enabled(true);
    set_reporter_ttl(Duration::from_secs(15));

    let mc = &vec["multi_instance_case"];
    let svc_id = mc["service_id"].as_str().unwrap();
    let target = mc["target"].as_str().unwrap();
    let protocol = mc["protocol"].as_str().unwrap();
    let framing = mc["framing"].as_str().unwrap();

    for inst in mc["instances"].as_array().unwrap() {
        merge_remote_payload(IngestPayload {
            reporter: svc_id.to_string(),
            service_id: Some(svc_id.to_string()),
            instance_id: Some(inst["instance_id"].as_str().unwrap().to_string()),
            seq: None,
            timestamp: "2026-12-17T00:00:00Z".to_string(),
            enabled: true,
            edges: vec![EdgeReport {
                source: svc_id.to_string(),
                target: target.to_string(),
                protocol: protocol.to_string(),
                framing: framing.to_string(),
                active_conns: inst["active_conns"].as_i64().unwrap(),
                total_frames: inst["total_frames"].as_u64().unwrap(),
                total_bytes: inst["total_bytes"].as_u64().unwrap(),
                total_errors: inst["total_errors"].as_u64().unwrap(),
                last_seen: "2026-12-17T00:00:00Z".to_string(),
                is_external: false,
                channels: vec![],
            }],
        });
    }

    let snap = snapshot();
    assert_eq!(snap.len(), 1);
    assert_eq!(snap[0].active_conns, mc["expected_initial"]["active_conns"].as_i64().unwrap());
    assert_eq!(snap[0].total_frames, mc["expected_initial"]["total_frames"].as_u64().unwrap());
    assert_eq!(snap[0].total_bytes, mc["expected_initial"]["total_bytes"].as_u64().unwrap());
    assert_eq!(snap[0].total_errors, mc["expected_initial"]["total_errors"].as_u64().unwrap());

    let ru = &mc["restart_update"];
    merge_remote_payload(IngestPayload {
        reporter: svc_id.to_string(),
        service_id: Some(svc_id.to_string()),
        instance_id: Some(ru["instance_id"].as_str().unwrap().to_string()),
        seq: None,
        timestamp: "2026-12-17T00:00:05Z".to_string(),
        enabled: true,
        edges: vec![EdgeReport {
            source: svc_id.to_string(),
            target: target.to_string(),
            protocol: protocol.to_string(),
            framing: framing.to_string(),
            active_conns: ru["active_conns"].as_i64().unwrap(),
            total_frames: ru["total_frames"].as_u64().unwrap(),
            total_bytes: ru["total_bytes"].as_u64().unwrap(),
            total_errors: ru["total_errors"].as_u64().unwrap(),
            last_seen: "2026-12-17T00:00:05Z".to_string(),
            is_external: false,
            channels: vec![],
        }],
    });
    let snap2 = snapshot();
    assert_eq!(snap2[0].active_conns, mc["expected_after_restart"]["active_conns"].as_i64().unwrap());
    assert_eq!(snap2[0].total_frames, mc["expected_after_restart"]["total_frames"].as_u64().unwrap());

    reset();
    let cap = &vec["max_reporters_case"];
    for i in 0..cap["insert_count"].as_u64().unwrap() {
        merge_remote_payload(IngestPayload {
            reporter: "worker_pool".to_string(),
            service_id: Some("worker_pool".to_string()),
            instance_id: Some(format!("worker_pool@host:{}:nonce", i)),
            seq: None,
            timestamp: "2026-12-17T00:00:00Z".to_string(),
            enabled: true,
            edges: vec![EdgeReport {
                source: format!("src_{}", i),
                target: "db".to_string(),
                protocol: "TCP".to_string(),
                framing: "raw".to_string(),
                active_conns: 1,
                total_frames: 1,
                total_bytes: 10,
                total_errors: 0,
                last_seen: "2026-12-17T00:00:00Z".to_string(),
                is_external: false,
                channels: vec![],
            }],
        });
    }
    assert!(snapshot().len() <= cap["expected_max_retained"].as_u64().unwrap() as usize);

    // Out-of-order seq protection & JSON quoted key redaction
    reset();
    let json_san = sanitize_payload_summary(r#"{"password":"topsecret","api_key":"sk_999","user":"alice"}"#);
    assert!(!json_san.contains("topsecret"));
    assert!(!json_san.contains("sk_999"));
    assert!(json_san.contains(r#""user":"alice""#));

    merge_remote_payload(IngestPayload {
        reporter: "worker_ord".to_string(),
        service_id: Some("worker_ord".to_string()),
        instance_id: Some("worker_ord@host:1:aaa".to_string()),
        seq: Some(10),
        timestamp: "2026-12-30T12:00:10Z".to_string(),
        enabled: true,
        edges: vec![EdgeReport {
            source: "worker_ord".to_string(),
            target: "db".to_string(),
            protocol: "TCP".to_string(),
            framing: "raw".to_string(),
            active_conns: 2,
            total_frames: 100,
            total_bytes: 500,
            total_errors: 0,
            last_seen: "2026-12-30T12:00:10Z".to_string(),
            is_external: false,
            channels: vec![],
        }],
    });
    merge_remote_payload(IngestPayload {
        reporter: "worker_ord".to_string(),
        service_id: Some("worker_ord".to_string()),
        instance_id: Some("worker_ord@host:1:aaa".to_string()),
        seq: Some(5),
        timestamp: "2026-12-30T12:00:05Z".to_string(),
        enabled: true,
        edges: vec![EdgeReport {
            source: "worker_ord".to_string(),
            target: "db".to_string(),
            protocol: "TCP".to_string(),
            framing: "raw".to_string(),
            active_conns: 99,
            total_frames: 1,
            total_bytes: 1,
            total_errors: 0,
            last_seen: "2026-12-30T12:00:05Z".to_string(),
            is_external: false,
            channels: vec![],
        }],
    });
    let ord_snap = snapshot();
    assert_eq!(ord_snap.len(), 1);
    assert_eq!(ord_snap[0].total_frames, 100);
    assert_eq!(ord_snap[0].active_conns, 2);

    // Bounded startup discovery window auto-closes when wiretap_enabled=false
    shutdown_reporter();
    set_web_hub_url("");
    let cfg_val: serde_yml::Value = serde_yml::from_str(
        "common:\n  name: demo_svc\nlocal:\n  wiretap_enabled: 'false'\n  wiretap_startup_window_ms: '80'\n",
    )
    .unwrap();
    let ac = microservice_toolbox::config::loader::AppConfig::from_value(cfg_val);
    configure_from_config("web_interface", &ac);
    assert!(!is_enabled());

    configure_from_config("demo_svc", &ac);
    assert!(is_enabled());
    let deadline = std::time::Instant::now() + Duration::from_secs(1);
    while std::time::Instant::now() < deadline && is_enabled() {
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(!is_enabled(), "WireTap startup discovery window should auto-close");
    shutdown_reporter();
    set_enabled(false);
    reset();
}

#[tokio::test]
async fn test_specs_lifecycle_shutdown_contract() {
    let raw = std::fs::read_to_string(specs_dir().join("test-vectors").join("lifecycle_shutdown.json"))
        .expect("read lifecycle_shutdown.json");
    let vec: serde_json::Value = serde_json::from_str(&raw).expect("parse lifecycle_shutdown.json");

    let lm = LifecycleManager::new(None);
    let order = Arc::new(Mutex::new(Vec::<String>::new()));
    for item in vec["lifo_order_case"]["register_order"].as_array().unwrap() {
        let name = item.as_str().unwrap().to_string();
        let name_key = name.clone();
        let ord = order.clone();
        assert!(lm.register_with_cancel(&name_key, move |_tok| {
            let n = name.clone();
            let o = ord.clone();
            async move {
                o.lock().unwrap().push(n);
                Ok(())
            }
        }));
    }
    lm.execute_cleanups().await;
    lm.execute_cleanups().await;
    let expected: Vec<String> = vec["lifo_order_case"]["expected_execution_order"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(*order.lock().unwrap(), expected);
    assert!(!lm.register_with_cancel("late", |_tok| async { Ok(()) }));

    let tc = &vec["cooperative_timeout_case"];
    let lm_to = LifecycleManager::new(None)
        .with_hook_timeout(Duration::from_millis(tc["hook_timeout_ms"].as_u64().unwrap()));
    let cancel_seen = Arc::new(AtomicBool::new(false));
    let next_ran = Arc::new(AtomicBool::new(false));

    let nr = next_ran.clone();
    lm_to.register_background("subsequent", move || {
        let flag = nr.clone();
        async move {
            flag.store(true, Ordering::SeqCst);
            Ok(())
        }
    });

    let cs = cancel_seen.clone();
    let sleep_ms = tc["blocking_hook_sleep_ms"].as_u64().unwrap();
    lm_to.register_with_cancel("blocking", move |tok: CancelToken| {
        let flag = cs.clone();
        async move {
            // Spawn cooperative child observing cancel token even after outer future timeout
            let child_tok = tok.clone();
            let child_flag = flag.clone();
            tokio::spawn(async move {
                child_tok.cancelled().await;
                child_flag.store(true, Ordering::SeqCst);
            });
            tokio::time::sleep(Duration::from_millis(sleep_ms)).await;
            Ok(())
        }
    });

    lm_to.execute_cleanups().await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(cancel_seen.load(Ordering::SeqCst), tc["expect_cancel_signaled"].as_bool().unwrap());
    assert_eq!(next_ran.load(Ordering::SeqCst), tc["expect_subsequent_hook_executed"].as_bool().unwrap());

    // Concurrent execute_cleanups waits for completion & isolates panicking hooks
    let lm_conc = Arc::new(LifecycleManager::new(None).with_hook_timeout(Duration::from_millis(500)));
    let slow_started = Arc::new(tokio::sync::Notify::new());
    let slow_done = Arc::new(AtomicBool::new(false));
    let survivor_ran = Arc::new(AtomicBool::new(false));

    let sr = survivor_ran.clone();
    lm_conc.register_background("survivor", move || {
        let f = sr.clone();
        async move {
            f.store(true, Ordering::SeqCst);
            Ok(())
        }
    });
    lm_conc.register_background("panicker", || async move {
        panic!("simulated async hook panic");
    });
    let ss = slow_started.clone();
    let sd = slow_done.clone();
    lm_conc.register_background("slow_first", move || {
        let s_notify = ss.clone();
        let d_flag = sd.clone();
        async move {
            s_notify.notify_one();
            tokio::time::sleep(Duration::from_millis(60)).await;
            d_flag.store(true, Ordering::SeqCst);
            Ok(())
        }
    });

    let lm_a = lm_conc.clone();
    let h1 = tokio::spawn(async move {
        lm_a.execute_cleanups().await;
    });
    slow_started.notified().await;
    lm_conc.execute_cleanups().await;
    assert!(slow_done.load(Ordering::SeqCst), "concurrent execute_cleanups must wait until cleanup completes");
    assert!(survivor_ran.load(Ordering::SeqCst), "panicking hook must not abort remaining LIFO hooks");
    let _ = h1.await;
}

#[cfg(feature = "transport")]
#[tokio::test]
async fn test_specs_transport_retry_and_delivery_outcomes() {
    let _guard = ENV_AND_WIRETAP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    use microservice_toolbox::conn_manager::connection::{
        Endpoint, ManagedConnection, TransportConn, TransportFuture, TransportWriteError,
    };
    use microservice_toolbox::conn_manager::errors::Error;
    use microservice_toolbox::conn_manager::manager::NetworkManager;
    use std::sync::atomic::AtomicUsize;

    struct PartialFailTransport {
        writes: AtomicUsize,
        closed: AtomicBool,
    }

    impl TransportConn for PartialFailTransport {
        fn write_frame<'a>(
            &'a self,
            _data: &'a [u8],
        ) -> TransportFuture<'a, Result<usize, TransportWriteError>> {
            Box::pin(async move {
                self.writes.fetch_add(1, Ordering::SeqCst);
                Err(TransportWriteError {
                    bytes_written: 4,
                    delivery_unknown: true,
                    error: Error::DeliveryUnknown("simulated mid-frame reset".to_string()),
                })
            })
        }

        fn read_frame<'a>(&'a self, _max_length: usize) -> TransportFuture<'a, Result<Vec<u8>, Error>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn close_conn(&self) {
            self.closed.store(true, Ordering::SeqCst);
        }

        fn transport_kind(&self) -> &'static str {
            "SAFESOCKET"
        }
    }

    let raw = std::fs::read_to_string(specs_dir().join("test-vectors").join("transport_retry.json"))
        .expect("read transport_retry.json");
    let vec: serde_json::Value = serde_json::from_str(&raw).expect("parse transport_retry.json");

    let bc = &vec["backoff_ceiling_case"];
    let nm_bo = NetworkManager::new(
        -1,
        bc["base_delay_ms"].as_u64().unwrap(),
        bc["max_delay_ms"].as_u64().unwrap(),
        2000,
        bc["multiplier"].as_f64().unwrap(),
        bc["jitter"].as_f64().unwrap(),
    );
    for attempt in 0..=bc["max_probe_attempt"].as_u64().unwrap() as isize {
        assert!(nm_bo.get_next_delay(attempt) <= nm_bo.max_delay);
    }

    // DELIVERY_UNKNOWN forbids automatic replay
    let transport = Arc::new(PartialFailTransport {
        writes: AtomicUsize::new(0),
        closed: AtomicBool::new(false),
    });
    let dial_count = Arc::new(AtomicUsize::new(0));
    let tr_clone = transport.clone();
    let dc_clone = dial_count.clone();
    let nm = NetworkManager::new(3, 1, 2, 1000, 2.0, 0.0).with_dialer(Arc::new(
        move |_ep: &Endpoint| {
            dc_clone.fetch_add(1, Ordering::SeqCst);
            Ok(tr_clone.clone() as Arc<dyn TransportConn>)
        },
    ));
    let nm_arc = Arc::new(nm);
    let mc = ManagedConnection::new("127.0.0.1".to_string(), "1".to_string(), nm_arc);
    mc.reconnect().await.expect("initial mock dial");

    let err = mc.write(b"non-idempotent-order").await.expect_err("must fail with DeliveryUnknown");
    assert!(matches!(err, Error::DeliveryUnknown(_)), "expected DeliveryUnknown, got {:?}", err);
    assert_eq!(transport.writes.load(Ordering::SeqCst), 1);
    assert_eq!(dial_count.load(Ordering::SeqCst), 1);
    assert!(transport.closed.load(Ordering::SeqCst));

    // Retry-write partial failure MUST ALSO return Error::DeliveryUnknown and invalidate socket
    struct ZeroFailTransport {
        closed: AtomicBool,
    }
    impl TransportConn for ZeroFailTransport {
        fn write_frame<'a>(
            &'a self,
            _data: &'a [u8],
        ) -> TransportFuture<'a, Result<usize, TransportWriteError>> {
            Box::pin(async move {
                Err(TransportWriteError {
                    bytes_written: 0,
                    delivery_unknown: false,
                    error: Error::WriteFailed("initial 0-byte disconnect".to_string()),
                })
            })
        }
        fn read_frame<'a>(&'a self, _max_length: usize) -> TransportFuture<'a, Result<Vec<u8>, Error>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn close_conn(&self) {
            self.closed.store(true, Ordering::SeqCst);
        }
        fn transport_kind(&self) -> &'static str {
            "SAFESOCKET"
        }
    }

    let zf = Arc::new(ZeroFailTransport { closed: AtomicBool::new(false) });
    let pf2 = Arc::new(PartialFailTransport {
        writes: AtomicUsize::new(0),
        closed: AtomicBool::new(false),
    });
    let seq_dial = Arc::new(AtomicUsize::new(0));
    let zf_c = zf.clone();
    let pf2_c = pf2.clone();
    let sd_c = seq_dial.clone();
    let nm_retry = Arc::new(NetworkManager::new(3, 1, 2, 1000, 1.0, 0.0).with_dialer(Arc::new(
        move |_ep: &Endpoint| {
            if sd_c.fetch_add(1, Ordering::SeqCst) == 0 {
                Ok(zf_c.clone() as Arc<dyn TransportConn>)
            } else {
                Ok(pf2_c.clone() as Arc<dyn TransportConn>)
            }
        },
    )));
    let mc_retry = ManagedConnection::new("127.0.0.1".to_string(), "1".to_string(), nm_retry);
    mc_retry.reconnect().await.expect("initial mock dial");
    let retry_err = mc_retry
        .write(b"retry-partial")
        .await
        .expect_err("retry partial write must return DeliveryUnknown");
    assert!(matches!(retry_err, Error::DeliveryUnknown(_)), "expected DeliveryUnknown, got {:?}", retry_err);
    assert!(zf.closed.load(Ordering::SeqCst));
    assert!(pf2.closed.load(Ordering::SeqCst));
    assert!(!mc_retry.is_connected());

    // retry_attempt_cases vector parity
    struct OkTransport;
    impl TransportConn for OkTransport {
        fn write_frame<'a>(&'a self, d: &'a [u8]) -> TransportFuture<'a, Result<usize, TransportWriteError>> {
            let len = d.len();
            Box::pin(async move { Ok(len) })
        }
        fn read_frame<'a>(&'a self, _max_length: usize) -> TransportFuture<'a, Result<Vec<u8>, Error>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn close_conn(&self) {}
        fn transport_kind(&self) -> &'static str {
            "SAFESOCKET"
        }
    }

    for tc in vec["retry_attempt_cases"].as_array().unwrap() {
        let max_attempts = tc["max_attempts"].as_i64().unwrap() as isize;
        let fail_count = tc["fail_count"].as_u64().unwrap() as usize;
        let expected_attempts = tc["expected_attempts"].as_u64().unwrap() as usize;
        let expect_success = tc["expect_success"].as_bool().unwrap();
        let attempts = Arc::new(AtomicUsize::new(0));
        let att_c = attempts.clone();
        let nm_tc = Arc::new(NetworkManager::new(max_attempts, 1, 2, 1000, 1.0, 0.0).with_dialer(
            Arc::new(move |_ep: &Endpoint| {
                let n = att_c.fetch_add(1, Ordering::SeqCst) + 1;
                if n <= fail_count {
                    Err(Error::NoConnection("simulated dial refusal".to_string()))
                } else {
                    Ok(Arc::new(OkTransport) as Arc<dyn TransportConn>)
                }
            }),
        ));
        let res = nm_tc.connect_with_retry("127.0.0.1".to_string(), "1".to_string()).await;
        assert_eq!(res.is_ok(), expect_success, "case {}", tc["name"]);
        assert_eq!(attempts.load(Ordering::SeqCst), expected_attempts, "case {}", tc["name"]);
    }
}

#[tokio::test]
async fn test_dropin_custom_logger_zero_mixed_concerns_and_caller_locations() {
    use microservice_toolbox::config::loader::AppConfig;
    use microservice_toolbox::lifecycle::LifecycleManager;
    use microservice_toolbox::utils::logger::Logger;
    use microservice_toolbox::wiretap;
    use std::panic::Location;
    use std::sync::{Arc, Mutex};

    struct CapturingDropInLogger {
        entries: Mutex<Vec<(&'static str, String, String, u32)>>,
    }

    impl CapturingDropInLogger {
        fn new() -> Self {
            Self {
                entries: Mutex::new(Vec::new()),
            }
        }

        #[track_caller]
        fn record(&self, level: &'static str, msg: &str) {
            let loc = Location::caller();
            self.entries.lock().unwrap().push((
                level,
                msg.to_string(),
                loc.file().to_string(),
                loc.line(),
            ));
        }
    }

    impl Logger for CapturingDropInLogger {
        #[track_caller] fn debug(&self, msg: &str) { self.record("DEBUG", msg); }
        #[track_caller] fn stream(&self, msg: &str) { self.record("STREAM", msg); }
        #[track_caller] fn info(&self, msg: &str) { self.record("INFO", msg); }
        #[track_caller] fn logon(&self, msg: &str) { self.record("LOGON", msg); }
        #[track_caller] fn logout(&self, msg: &str) { self.record("LOGOUT", msg); }
        #[track_caller] fn trade(&self, msg: &str) { self.record("TRADE", msg); }
        #[track_caller] fn schedule(&self, msg: &str) { self.record("SCHEDULE", msg); }
        #[track_caller] fn report(&self, msg: &str) { self.record("REPORT", msg); }
        #[track_caller] fn warning(&self, msg: &str) { self.record("WARNING", msg); }
        #[track_caller] fn error(&self, msg: &str) { self.record("ERROR", msg); }
        #[track_caller] fn critical(&self, msg: &str) { self.record("CRITICAL", msg); }
    }

    let _guard = ENV_AND_WIRETAP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let custom = Arc::new(CapturingDropInLogger::new());
    let custom_dyn: Arc<dyn Logger> = custom.clone();

    let yaml = r#"
common:
  name: rs-dropin-svc
capabilities:
  rs_dropin_svc:
    ip: "127.0.0.1"
    port: "19453"
local:
  wiretap_enabled: "false"
  wiretap_startup_window_ms: "invalid-ms"
"#;
    let mut ac = AppConfig::from_value(serde_yml::from_str(yaml).unwrap());
    ac.set_logger(custom_dyn.clone());

    wiretap::reset();
    wiretap::shutdown_reporter();
    wiretap::set_web_hub_url("");
    wiretap::configure_from_config("rs-dropin-svc", &ac);

    let ac_arc = Arc::new(Mutex::new(ac));
    #[cfg(feature = "transport")]
    {
        use microservice_toolbox::conn_manager::NetworkManager;
        let nm = NetworkManager::new_with_config(ac_arc.clone(), Some(custom_dyn.clone()));
        drop(nm);
    }

    let lm = LifecycleManager::new(Some(custom_dyn.clone()));
    lm.register("rs-dropin-hook", || async { Ok(()) }).await;
    lm.execute_cleanups().await;

    wiretap::shutdown_reporter();
    wiretap::set_enabled(false);
    wiretap::reset();
    drop(ac_arc);

    // Caller-owned logger must still be alive & uncorrupted after all modules drop
    custom_dyn.info("post-teardown-rs-logger-alive");

    let entries = custom.entries.lock().unwrap();
    assert!(!entries.is_empty());
    for (lvl, msg, file, line) in entries.iter() {
        assert!(!file.is_empty(), "empty caller file for {}: {}", lvl, msg);
        assert!(*line > 0, "zero caller line for {}: {}", lvl, msg);
        assert!(!file.ends_with("utils/logger.rs"), "shim frame leaked for {}: {}", lvl, msg);
    }
    assert!(entries.iter().any(|(l, m, _, _)| *l == "WARNING" && m.contains("wiretap_startup_window_ms")));
    assert!(entries.iter().any(|(l, m, _, _)| *l == "INFO" && m.contains("rs-dropin-hook")));
    assert!(entries.iter().any(|(l, m, _, _)| *l == "INFO" && m.contains("post-teardown-rs-logger-alive")));
}

#[tokio::test]
async fn test_lifecycle_cleanup_done_guard_on_leader_cancel() {
    use microservice_toolbox::lifecycle::LifecycleManager;
    use std::sync::Arc;
    use std::time::Duration;

    let lm = Arc::new(LifecycleManager::new(None));
    lm.register("never-ending-hook", || async {
        std::future::pending::<()>().await;
        Ok(())
    })
    .await;

    // Cancel/drop the leader future mid-cleanup; CleanupDoneGuard must wake waiters instead of deadlocking
    let leader_lm = lm.clone();
    let timed = tokio::time::timeout(Duration::from_millis(25), leader_lm.execute_cleanups()).await;
    assert!(timed.is_err(), "expected leader execute_cleanups to time out before cancellation");

    let follower = tokio::time::timeout(Duration::from_millis(200), lm.execute_cleanups()).await;
    assert!(follower.is_ok(), "subsequent execute_cleanups deadlocked after leader future drop");
}

#[cfg(feature = "unilog")]
#[test]
fn test_unilogger_live_init_and_injected_into_load_config() {
    let _guard = ENV_AND_WIRETAP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp_dir = std::env::temp_dir().join(format!("toolbox_unilog_cfg_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp_dir);
    let cfg_path = tmp_dir.join("standalone.yaml");
    std::fs::write(
        &cfg_path,
        "common:\n  name: rust-unilog-spec\ncapabilities:\n  rust_unilog_spec:\n    ip: '127.0.0.1'\n    port: '19914'\n",
    )
    .expect("write temp standalone.yaml");

    unsafe {
        std::env::set_var("CONFIG_PATH", cfg_path.to_str().unwrap());
    }
    let ul = unilog_rs::UniLog::new(
        "rust-unilog-spec",
        "standalone",
        "minimal",
        unilog_rs::LogLevel::Info,
        false,
        0,
    )
    .expect("initialize live UniLog via ABI v2");
    let logger: std::sync::Arc<dyn microservice_toolbox::logger::Logger> =
        std::sync::Arc::new(microservice_toolbox::logger::UniLogger::new(ul));
    let ac = microservice_toolbox::config::loader::load_config_with_logger("standalone", Some(logger.clone()))
        .expect("load_config_with_logger with injected UniLogger");
    logger.debug("suppressed-debug-fast-exit");
    logger.info("active-info-via-unilogger");
    assert_eq!(ac.get_listen_addr("rust_unilog_spec").unwrap(), "127.0.0.1:19914");

    unsafe {
        std::env::remove_var("CONFIG_PATH");
    }
    let _ = std::fs::remove_dir_all(&tmp_dir);
}
