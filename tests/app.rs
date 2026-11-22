mod support;

use rustmine::app::App;
use rustmine::config::Config;
use std::time::Duration;
use support::FakeBackend;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_reports_a_static_backend_as_reachable_without_docker() {
    // Answer probes late so the snapshot taken right after reconciling is stale;
    // only a periodic refresh can then report reachability.
    let backend = FakeBackend::start_after(77, Duration::from_millis(300)).await;

    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let status_port = probe.local_addr().unwrap().port();
    drop(probe);

    let yaml = format!(
        "listen: \"127.0.0.1:0\"\n\
         status_listen: \"127.0.0.1:{status_port}\"\n\
         probe_interval: 20ms\n\
         unreachable_after: 200ms\n\
         static:\n  - name: world-a\n    address: \"{}\"\n",
        backend.addr()
    );
    let app = App::build(Config::from_yaml(&yaml).unwrap()).unwrap();

    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let running = tokio::spawn(async move {
        app.run(async {
            let _ = stopped.await;
        })
        .await
    });

    let mut reachable = false;
    for _ in 0..150 {
        if let Some(json) = get_json(status_port, "/status").await
            && json["backends"][0]["reachable"] == true
        {
            reachable = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let _ = stop.send(());
    running.await.unwrap().unwrap();

    assert!(
        reachable,
        "a static backend that answers probes must eventually show as reachable"
    );
}

async fn get_json(port: u16, path: &str) -> Option<serde_json::Value> {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .ok()?;
    let request = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.ok()?;

    let mut response = String::new();
    stream.read_to_string(&mut response).await.ok()?;
    let body = response.split_once("\r\n\r\n")?.1;
    serde_json::from_str(body).ok()
}
