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
    EdgeReport, IngestPayload, merge_remote_payload, reset, set_enabled, set_reporter_ttl, snapshot,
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
        std::env::remove_var("BASTIEN_ALLOW_NATIVE_CONFIG_FALLBACK");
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
}

#[cfg(feature = "transport")]
#[tokio::test]
async fn test_specs_transport_retry_and_delivery_outcomes() {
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
}
