// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Core microservice-toolbox module: test_lifecycle.rs.
//
// DATA FLOW:
// Callers -> test_lifecycle.rs -> Processed Output
//
// KEY PARAMETERS:
// - Standard module parameters.
// -----------------------------------------------------------------------------

use microservice_toolbox::lifecycle::new_manager;
use std::sync::Arc;
use tokio::sync::Mutex;

#[tokio::test]
async fn test_lifecycle_lifo_order() {
    let manager = new_manager(None);
    let order = Arc::new(Mutex::new(Vec::new()));

    let order_clone1 = order.clone();
    manager.register("cleanup1", move || {
        let oc = order_clone1.clone();
        async move {
            oc.lock().await.push(1);
            Ok(())
        }
    }).await;

    let order_clone2 = order.clone();
    manager.register("cleanup2", move || {
        let oc = order_clone2.clone();
        async move {
            oc.lock().await.push(2);
            Ok(())
        }
    }).await;

    // Simulate shutdown by manually calling the public cleanup executor
    manager.execute_cleanups().await;

    let final_order = order.lock().await;
    // LIFO: cleanup2 (2) then cleanup1 (1)
    assert_eq!(*final_order, vec![2, 1]);
}

#[tokio::test]
async fn test_lifecycle_pre_wait_request_shutdown_is_not_lost() {
    use std::time::Duration;

    let manager = new_manager(None);
    let ran = Arc::new(Mutex::new(false));
    let ran_clone = ran.clone();

    manager
        .register("pre_wait_hook", move || {
            let r = ran_clone.clone();
            async move {
                *r.lock().await = true;
                Ok(())
            }
        })
        .await;

    // Issue shutdown BEFORE wait() begins
    manager.request_shutdown();

    tokio::time::timeout(Duration::from_millis(500), manager.wait())
        .await
        .expect("wait() must observe pre-wait request_shutdown immediately");
    assert!(*ran.lock().await);
}

#[tokio::test]
async fn test_lifecycle_hook_timeout_continues_lifo() {
    use std::time::Duration;

    let manager = new_manager(None).with_hook_timeout(Duration::from_millis(40));
    let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));

    let o1 = order.clone();
    manager
        .register("first_surviving", move || {
            let o = o1.clone();
            async move {
                o.lock().await.push("first_surviving");
                Ok(())
            }
        })
        .await;

    let o2 = order.clone();
    manager
        .register("second_hung", move || {
            let o = o2.clone();
            async move {
                o.lock().await.push("second_hung_started");
                tokio::time::sleep(Duration::from_secs(5)).await;
                Ok(())
            }
        })
        .await;

    let o3 = order.clone();
    manager
        .register("third_fast", move || {
            let o = o3.clone();
            async move {
                o.lock().await.push("third_fast");
                Ok(())
            }
        })
        .await;

    let start = std::time::Instant::now();
    manager.execute_cleanups().await;
    assert!(start.elapsed() < Duration::from_millis(500));
    assert_eq!(
        *order.lock().await,
        vec!["third_fast", "second_hung_started", "first_surviving"]
    );
}
