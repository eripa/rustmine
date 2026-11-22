mod support;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use rustmine::status::{Counters, StatusState, status_router};
use std::sync::Arc;
use support::{FakeBackend, FakeClient, TestRouter};
use tower::ServiceExt;

fn state(ready: bool) -> StatusState {
    let state = StatusState::new(
        "0.0.0.0:7551".parse().unwrap(),
        Arc::new(Counters::default()),
    );
    state.set_ready(ready);
    state
}

#[tokio::test]
async fn healthz_returns_200() {
    let res = status_router(state(false))
        .oneshot(Request::get("/healthz").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
}

#[tokio::test]
async fn readyz_reflects_provider_state() {
    let res = status_router(state(false))
        .oneshot(Request::get("/readyz").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);

    let res = status_router(state(true))
        .oneshot(Request::get("/readyz").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
}

#[tokio::test]
async fn status_json_has_version_listen_and_counters() {
    let res = status_router(state(true))
        .oneshot(Request::get("/status").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["listen"], "0.0.0.0:7551");
    assert!(json["counters"]["discovery_requests"].is_number());
    assert!(json["backends"].is_array());
}

#[tokio::test]
async fn status_lists_backends_and_counters_after_discovery() {
    let b1 = FakeBackend::start(1).await;
    let router = TestRouter::start(&[&b1]).await;
    router.wait_for_network_ids(&[1]).await;

    let client = FakeClient::start().await;
    assert_eq!(client.request(router.addr).await.len(), 1);

    let json = router.status_json().await;
    assert_eq!(json["backends"].as_array().unwrap().len(), 1);
    assert!(json["counters"]["responses_sent"].as_u64().unwrap() >= 1);
}
