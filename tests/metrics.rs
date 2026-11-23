mod support;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use rustmine::metrics::Metrics;
use rustmine::status::{BackendStatus, DropReason, ProviderStatus, StatusState, status_router};
use std::sync::Arc;
use support::{FakeBackend, FakeClient, TestRouter};
use tower::ServiceExt;

async fn scrape(metrics: &Arc<Metrics>) -> (StatusCode, String) {
    let state = StatusState::new("0.0.0.0:7551".parse().unwrap(), Arc::clone(metrics));
    let res = status_router(state)
        .oneshot(Request::get("/metrics").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let body = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

#[tokio::test]
async fn metrics_endpoint_exposes_build_info_as_text() {
    let metrics = Arc::new(Metrics::new());
    let (status, text) = scrape(&metrics).await;
    assert_eq!(status, StatusCode::OK);
    let expected = format!(
        "rustmine_build_info{{version=\"{}\"}} 1",
        env!("CARGO_PKG_VERSION")
    );
    assert!(text.contains(&expected), "{text}");
    assert!(text.starts_with("# HELP"), "not Prometheus text: {text}");
}

#[tokio::test]
async fn counters_render_as_metrics() {
    let metrics = Arc::new(Metrics::new());
    metrics.counters().discovery_requests.inc_by(3);
    metrics.set_health(true, &providers(1), &[backend("a", true, Some(10))]);
    let (_, text) = scrape(&metrics).await;
    assert!(
        text.contains("rustmine_discovery_requests_total 3"),
        "{text}"
    );
    for expected in [
        "rustmine_responses_sent_total",
        "rustmine_signals_forwarded_total",
        "rustmine_backend_reachable",
    ] {
        assert!(text.contains(expected), "missing {expected} in {text}");
    }
}

#[tokio::test]
async fn metrics_endpoint_content_type_is_plain_text() {
    let metrics = Arc::new(Metrics::new());
    let state = StatusState::new("0.0.0.0:7551".parse().unwrap(), metrics);
    let response = status_router(state)
        .oneshot(Request::get("/metrics").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let content_type = response
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .expect("content-type header")
        .to_str()
        .unwrap();
    assert!(content_type.starts_with("text/plain"), "{content_type}");
}

#[test]
fn a_fresh_registry_renders_every_drop_reason_at_zero() {
    let metrics = Metrics::new();
    let text = metrics.render();
    for reason in DropReason::ALL {
        let expected = format!(
            "rustmine_signals_dropped_total{{reason=\"{}\"}} 0",
            reason.as_str()
        );
        assert!(text.contains(&expected), "missing {expected} in {text}");
    }
}

#[tokio::test]
async fn status_and_metrics_endpoints_report_the_same_response_count() {
    let backend = FakeBackend::start(11).await;
    let router = TestRouter::start(&[&backend]).await;
    router.wait_for_network_ids(&[11]).await;

    let client = FakeClient::start().await;
    let pongs = client.request(router.addr).await;
    assert_eq!(pongs.len(), 1, "the backend should answer once");

    let json = router.status_json().await;
    let text = router.metrics_text().await;
    let responses_sent = json["counters"]["responses_sent"].as_u64().unwrap();
    assert!(
        text.contains(&format!("rustmine_responses_sent_total {responses_sent}")),
        "status reports {responses_sent} responses; metrics:\n{text}"
    );
}

#[tokio::test]
async fn every_drop_reason_renders_and_sums_into_status() {
    let metrics = Arc::new(Metrics::new());
    for reason in DropReason::ALL {
        metrics.counters().dropped(reason);
    }
    let (_, text) = scrape(&metrics).await;
    for reason in DropReason::ALL {
        let expected = format!(
            "rustmine_signals_dropped_total{{reason=\"{}\"}} 1",
            reason.as_str()
        );
        assert!(text.contains(&expected), "missing {expected} in {text}");
    }
    assert_eq!(
        metrics.counters().snapshot().signals_dropped,
        DropReason::ALL.len() as u64
    );
}

#[tokio::test]
async fn error_counters_render_with_labels() {
    let metrics = Arc::new(Metrics::new());
    let counters = metrics.counters();
    counters
        .provider_reconcile_errors
        .with_label_values(&["docker"])
        .inc();
    counters
        .connector_start_errors
        .with_label_values(&["static"])
        .inc();
    counters
        .backend_address_conflicts
        .with_label_values(&["docker"])
        .inc();
    counters.network_id_conflicts.inc();
    counters
        .probe_send_errors
        .with_label_values(&["world-a", "docker"])
        .inc();

    let (_, text) = scrape(&metrics).await;
    for expected in [
        "rustmine_provider_reconcile_errors_total{provider=\"docker\"} 1",
        "rustmine_connector_start_errors_total{provider=\"static\"} 1",
        "rustmine_backend_address_conflicts_total{provider=\"docker\"} 1",
        "rustmine_network_id_conflicts_total 1",
        "rustmine_probe_send_errors_total{backend=\"world-a\",provider=\"docker\"} 1",
    ] {
        assert!(text.contains(expected), "missing {expected} in {text}");
    }
}

fn backend(name: &str, reachable: bool, last_seen_ms: Option<u64>) -> BackendStatus {
    BackendStatus {
        name: name.into(),
        provider: "static".into(),
        address: "127.0.0.1:7551".into(),
        network_id: None,
        reachable,
        last_seen_ms,
        advertisement: None,
    }
}

fn providers(count: usize) -> Vec<ProviderStatus> {
    vec![ProviderStatus {
        name: "static".into(),
        ok: true,
        backends: count,
    }]
}

#[test]
fn removed_backends_lose_their_series() {
    let metrics = Metrics::new();
    metrics.set_health(true, &providers(1), &[backend("a", true, Some(10))]);
    metrics.set_health(true, &providers(1), &[backend("b", true, Some(10))]);

    let text = metrics.render();
    assert!(
        text.contains("rustmine_backend_reachable{backend=\"b\",provider=\"static\"} 1"),
        "{text}"
    );
    assert!(!text.contains("backend=\"a\""), "stale series kept: {text}");
}

#[test]
fn a_seen_backend_gets_an_epoch_timestamp() {
    let metrics = Metrics::new();
    metrics.set_health(true, &providers(1), &[backend("a", true, Some(10_000))]);
    let text = metrics.render();
    let prefix = "rustmine_backend_last_seen_timestamp_seconds{backend=\"a\",provider=\"static\"} ";
    let value: f64 = text
        .lines()
        .find_map(|line| line.strip_prefix(prefix))
        .expect("timestamp series present")
        .trim()
        .parse()
        .expect("timestamp parses");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    assert!(
        (now - 10.0 - value).abs() < 1.0,
        "timestamp {value} should be now-10 ({})",
        now - 10.0
    );
}

#[test]
fn a_never_seen_backend_is_unreachable_without_a_timestamp() {
    let metrics = Metrics::new();
    metrics.set_health(false, &providers(1), &[backend("a", false, None)]);

    let text = metrics.render();
    assert!(
        text.contains("rustmine_backend_reachable{backend=\"a\",provider=\"static\"} 0"),
        "{text}"
    );
    assert!(
        !text.contains("rustmine_backend_last_seen_timestamp_seconds"),
        "{text}"
    );
    assert!(text.contains("rustmine_ready 0"), "{text}");
}

#[test]
fn label_values_are_escaped() {
    let metrics = Metrics::new();
    metrics.set_health(true, &providers(1), &[backend("a\"b\\c", true, Some(1))]);
    assert!(
        metrics
            .render()
            .contains("rustmine_backend_reachable{backend=\"a\\\"b\\\\c\",provider=\"static\"} 1"),
        "{}",
        metrics.render()
    );
}
