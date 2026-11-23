use axum::body::Body;
use axum::http::{Request, StatusCode};
use rustmine::metrics::Metrics;
use rustmine::status::{StatusState, status_router};
use std::sync::Arc;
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
    let (_, text) = scrape(&metrics).await;
    assert!(
        text.contains("rustmine_discovery_requests_total 3"),
        "{text}"
    );
}
