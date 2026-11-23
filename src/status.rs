//! Status snapshot, counters, and the local HTTP status server.

use crate::metrics::Metrics;
use anyhow::Context;
use axum::Json;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Router, serve};
use prometheus::IntCounter;
use serde::Serialize;
use std::net::SocketAddr;
use std::sync::{Arc, RwLock};

/// Process-wide event counters, registered in the metrics registry.
#[derive(Debug)]
pub struct Counters {
    /// Valid discovery requests received.
    pub discovery_requests: IntCounter,
    /// Cached discovery responses sent to clients.
    pub responses_sent: IntCounter,
    /// Signaling datagrams forwarded.
    pub signals_forwarded: IntCounter,
    /// Signaling datagrams dropped (unknown client, wrong backend, rate limit).
    pub signals_dropped: IntCounter,
}

impl Counters {
    /// Create the counters; the metrics registry registers them.
    pub fn new() -> Self {
        Self {
            discovery_requests: IntCounter::new(
                "rustmine_discovery_requests_total",
                "Valid discovery requests received.",
            )
            .expect("valid rustmine_discovery_requests_total descriptor"),
            responses_sent: IntCounter::new(
                "rustmine_responses_sent_total",
                "Cached discovery responses sent to clients.",
            )
            .expect("valid rustmine_responses_sent_total descriptor"),
            signals_forwarded: IntCounter::new(
                "rustmine_signals_forwarded_total",
                "Signaling datagrams forwarded.",
            )
            .expect("valid rustmine_signals_forwarded_total descriptor"),
            signals_dropped: IntCounter::new(
                "rustmine_signals_dropped_total",
                "Signaling datagrams dropped.",
            )
            .expect("valid rustmine_signals_dropped_total descriptor"),
        }
    }

    /// Read every counter once.
    pub fn snapshot(&self) -> CounterSnapshot {
        CounterSnapshot {
            discovery_requests: self.discovery_requests.get(),
            responses_sent: self.responses_sent.get(),
            signals_forwarded: self.signals_forwarded.get(),
            signals_dropped: self.signals_dropped.get(),
        }
    }
}

impl Default for Counters {
    fn default() -> Self {
        Self::new()
    }
}

/// Immutable counter values.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct CounterSnapshot {
    /// Valid discovery requests received.
    pub discovery_requests: u64,
    /// Cached discovery responses sent to clients.
    pub responses_sent: u64,
    /// Signaling datagrams forwarded.
    pub signals_forwarded: u64,
    /// Signaling datagrams dropped.
    pub signals_dropped: u64,
}

/// One configured provider's reconciliation state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProviderStatus {
    /// Provider name (`docker`, `static`, `kubernetes`).
    pub name: String,
    /// Whether the provider has reconciled at least once.
    pub ok: bool,
    /// Backends the provider last reported.
    pub backends: usize,
}

/// One backend's advertised state.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BackendStatus {
    /// Display name.
    pub name: String,
    /// Owning provider.
    pub provider: String,
    /// `host:port` of the backend's LAN listener.
    pub address: String,
    /// NetherNet network ID, once known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network_id: Option<String>,
    /// Whether the backend is currently advertised.
    pub reachable: bool,
    /// Milliseconds since the last valid response.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_seen_ms: Option<u64>,
    /// Best-effort advertisement fields.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub advertisement: Option<serde_json::Value>,
}

/// Everything `/status` reports except counters.
#[derive(Debug, Clone, Serialize)]
pub struct StatusSnapshot {
    /// Crate version.
    pub version: String,
    /// Client-facing listener.
    pub listen: String,
    /// Readiness, served by `/readyz` and omitted from `/status`.
    #[serde(skip)]
    pub ready: bool,
    /// Provider reconciliation state.
    pub providers: Vec<ProviderStatus>,
    /// Backend state.
    pub backends: Vec<BackendStatus>,
}

impl StatusSnapshot {
    /// A fresh, not-ready snapshot for `listen`.
    pub fn new(listen: SocketAddr) -> Self {
        Self {
            version: env!("CARGO_PKG_VERSION").to_string(),
            listen: listen.to_string(),
            ready: false,
            providers: Vec::new(),
            backends: Vec::new(),
        }
    }
}

/// Shared status state handed to the HTTP handlers and the router.
#[derive(Clone)]
pub struct StatusState {
    inner: Arc<RwLock<StatusSnapshot>>,
    metrics: Arc<Metrics>,
}

impl StatusState {
    /// Create a snapshot for `listen` sharing `metrics`.
    pub fn new(listen: SocketAddr, metrics: Arc<Metrics>) -> Self {
        Self {
            inner: Arc::new(RwLock::new(StatusSnapshot::new(listen))),
            metrics,
        }
    }

    /// Set `/readyz` state.
    pub fn set_ready(&self, ready: bool) {
        self.write().ready = ready;
    }

    /// Replace the provider list.
    pub fn set_providers(&self, providers: Vec<ProviderStatus>) {
        self.write().providers = providers;
    }

    /// Replace the backend list.
    pub fn set_backends(&self, backends: Vec<BackendStatus>) {
        self.write().backends = backends;
    }

    /// Clone the current snapshot.
    pub fn snapshot(&self) -> StatusSnapshot {
        self.read().clone()
    }

    /// The metrics registry shared with this state.
    pub fn metrics(&self) -> Arc<Metrics> {
        Arc::clone(&self.metrics)
    }

    /// The counters shared with this state.
    pub fn counters(&self) -> Arc<Counters> {
        self.metrics.counters()
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, StatusSnapshot> {
        self.inner.read().expect("status lock poisoned")
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, StatusSnapshot> {
        self.inner.write().expect("status lock poisoned")
    }
}

#[derive(Debug, Clone, Serialize)]
struct StatusResponse {
    version: String,
    listen: String,
    providers: Vec<ProviderStatus>,
    backends: Vec<BackendStatus>,
    counters: CounterSnapshot,
}

/// Build the status router.
pub fn status_router(state: StatusState) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .route("/status", get(status))
        .route("/metrics", get(metrics))
        .with_state(state)
}

/// Bind the status listener and serve it in a background task.
pub fn spawn_status_server(
    addr: SocketAddr,
    state: StatusState,
) -> anyhow::Result<tokio::task::JoinHandle<()>> {
    let listener = std::net::TcpListener::bind(addr)
        .with_context(|| format!("binding status listener {addr}"))?;
    listener.set_nonblocking(true)?;
    let listener = tokio::net::TcpListener::from_std(listener)?;

    Ok(tokio::spawn(async move {
        if let Err(error) = serve(listener, status_router(state)).await {
            tracing::error!(%error, "status server stopped");
        }
    }))
}

async fn healthz() -> StatusCode {
    StatusCode::OK
}

async fn readyz(State(state): State<StatusState>) -> StatusCode {
    if state.read().ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    }
}

async fn metrics(State(state): State<StatusState>) -> impl IntoResponse {
    (
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        state.metrics().render(),
    )
}

async fn status(State(state): State<StatusState>) -> Json<StatusResponse> {
    let snapshot = state.snapshot();
    Json(StatusResponse {
        version: snapshot.version,
        listen: snapshot.listen,
        providers: snapshot.providers,
        backends: snapshot.backends,
        counters: state.counters().snapshot(),
    })
}
