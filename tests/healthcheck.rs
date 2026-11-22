use rustmine::healthcheck::check;
use rustmine::status::{Counters, StatusState, spawn_status_server};
use std::sync::Arc;
use std::time::Duration;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn healthcheck_sees_a_live_server_and_fails_on_a_dead_one() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);

    let state = StatusState::new(
        "0.0.0.0:7551".parse().unwrap(),
        Arc::new(Counters::default()),
    );
    let server = spawn_status_server(addr, state).unwrap();

    let mut live = false;
    for _ in 0..100 {
        if check(&format!("http://{addr}/healthz")).is_ok() {
            live = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    server.abort();

    assert!(live, "healthcheck did not see the live status server");
    assert!(
        check("http://127.0.0.1:1/healthz").is_err(),
        "healthcheck must fail when nothing is listening"
    );
}
