//! Status snapshot, counters, and the local HTTP status server.

use crate::metrics::Metrics;
use anyhow::Context;
use axum::Json;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Router, serve};
use prometheus::{IntCounter, IntCounterVec, Opts};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::{Arc, RwLock};

/// Why a signaling datagram was dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DropReason {
    /// The source exceeded its discovery rate limit.
    RateLimited,
    /// No backend owns the datagram's recipient network ID.
    UnknownNetworkId,
    /// A backend addressed a client the connector does not know.
    UnknownClient,
    /// A discovery response arrived from somewhere other than the backend.
    UnexpectedSource,
    /// A discovery response arrived on the client-facing listener.
    UnexpectedResponse,
    /// A datagram did not parse.
    Unparseable,
    /// A datagram could not be forwarded to its backend: the socket send or
    /// the connector channel failed.
    SendFailed,
    /// A client datagram came from a source outside the LAN while `lan_only`
    /// was set.
    NonLanSource,
}

impl DropReason {
    /// Every reason, for registration and totals.
    pub const ALL: [DropReason; 8] = [
        DropReason::RateLimited,
        DropReason::UnknownNetworkId,
        DropReason::UnknownClient,
        DropReason::UnexpectedSource,
        DropReason::UnexpectedResponse,
        DropReason::Unparseable,
        DropReason::SendFailed,
        DropReason::NonLanSource,
    ];

    /// The stable `reason` label value.
    pub fn as_str(self) -> &'static str {
        match self {
            DropReason::RateLimited => "rate_limited",
            DropReason::UnknownNetworkId => "unknown_network_id",
            DropReason::UnknownClient => "unknown_client",
            DropReason::UnexpectedSource => "unexpected_source",
            DropReason::UnexpectedResponse => "unexpected_response",
            DropReason::Unparseable => "unparseable",
            DropReason::SendFailed => "send_failed",
            DropReason::NonLanSource => "non_lan_source",
        }
    }
}

/// Process-wide event counters, registered in the metrics registry.
#[derive(Debug)]
pub struct Counters {
    /// Valid discovery requests received.
    pub discovery_requests: IntCounter,
    /// Cached discovery responses sent to clients.
    pub responses_sent: IntCounter,
    /// Signaling datagrams forwarded.
    pub signals_forwarded: IntCounter,
    /// Signaling datagrams dropped, by reason.
    dropped: IntCounterVec,
    /// Provider reconciles that failed, by provider.
    pub provider_reconcile_errors: IntCounterVec,
    /// Reconciles that could not start a connector, by provider.
    pub connector_start_errors: IntCounterVec,
    /// Reconciles that dropped a backend because another backend owns its address.
    pub backend_address_conflicts: IntCounterVec,
    /// Discovery responses that reported a network ID another backend already claimed.
    pub network_id_conflicts: IntCounter,
    /// Client ids reused from a different address (possible spoofing).
    pub client_id_conflicts: IntCounter,
    /// Probe sends that failed, by backend and provider.
    pub probe_send_errors: IntCounterVec,
}

impl Counters {
    /// Create the counters; the metrics registry registers them.
    pub fn new() -> Self {
        let counters = Self {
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
            dropped: IntCounterVec::new(
                Opts::new(
                    "rustmine_signals_dropped_total",
                    "Signaling datagrams dropped, by reason.",
                ),
                &["reason"],
            )
            .expect("valid rustmine_signals_dropped_total descriptor"),
            provider_reconcile_errors: IntCounterVec::new(
                Opts::new(
                    "rustmine_provider_reconcile_errors_total",
                    "Provider reconciles that failed, by provider.",
                ),
                &["provider"],
            )
            .expect("valid rustmine_provider_reconcile_errors_total descriptor"),
            connector_start_errors: IntCounterVec::new(
                Opts::new(
                    "rustmine_connector_start_errors_total",
                    "Reconciles that could not start a connector.",
                ),
                &["provider"],
            )
            .expect("valid rustmine_connector_start_errors_total descriptor"),
            backend_address_conflicts: IntCounterVec::new(
                Opts::new(
                    "rustmine_backend_address_conflicts_total",
                    "Reconciles that dropped a backend because another backend owns its address.",
                ),
                &["provider"],
            )
            .expect("valid rustmine_backend_address_conflicts_total descriptor"),
            network_id_conflicts: IntCounter::new(
                "rustmine_network_id_conflicts_total",
                "Discovery responses that reported a network ID another backend already claimed.",
            )
            .expect("valid rustmine_network_id_conflicts_total descriptor"),
            client_id_conflicts: IntCounter::new(
                "rustmine_client_id_conflicts_total",
                "Client ids reused from a different address.",
            )
            .expect("valid rustmine_client_id_conflicts_total descriptor"),
            probe_send_errors: IntCounterVec::new(
                Opts::new(
                    "rustmine_probe_send_errors_total",
                    "Probe sends that failed, by backend and provider.",
                ),
                &["backend", "provider"],
            )
            .expect("valid rustmine_probe_send_errors_total descriptor"),
        };

        // Create every reason series up front so a scrape shows zeros instead of
        // mutating the metric set on read.
        for reason in DropReason::ALL {
            counters.dropped.with_label_values(&[reason.as_str()]);
        }

        counters
    }

    /// Count one dropped datagram.
    pub fn dropped(&self, reason: DropReason) {
        self.dropped.with_label_values(&[reason.as_str()]).inc();
    }

    /// Read one reason's drop count, zero when the series does not exist.
    pub fn dropped_count(&self, reason: DropReason) -> u64 {
        self.dropped
            .get_metric_with_label_values(&[reason.as_str()])
            .map(|counter| counter.get())
            .unwrap_or(0)
    }

    /// The drop counter vec, for registration.
    pub(crate) fn dropped_vec(&self) -> &IntCounterVec {
        &self.dropped
    }

    /// Read every counter once.
    pub fn snapshot(&self) -> CounterSnapshot {
        let signals_dropped = DropReason::ALL
            .iter()
            .map(|reason| self.dropped_count(*reason))
            .sum();
        CounterSnapshot {
            discovery_requests: self.discovery_requests.get(),
            responses_sent: self.responses_sent.get(),
            signals_forwarded: self.signals_forwarded.get(),
            signals_dropped,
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

/// The direction of a backend lifecycle change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleEvent {
    /// The backend became available.
    Added,
    /// The backend became unavailable.
    Removed,
}

impl LifecycleEvent {
    /// The stable `event` field value.
    pub fn as_str(&self) -> &'static str {
        match self {
            LifecycleEvent::Added => "added",
            LifecycleEvent::Removed => "removed",
        }
    }
}

/// Why a backend lifecycle change happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeReason {
    /// The backend appeared in the snapshot for the first time.
    Discovered,
    /// The backend answered again after going quiet, having answered before.
    ///
    /// Its first answer is not an event: a backend is unadvertised until its
    /// first probe answer arrives, so only a *return* counts.
    Reachable,
    /// The backend stopped answering.
    Unreachable,
    /// The backend left its provider.
    Gone,
}

impl ChangeReason {
    /// The stable `reason` field value.
    pub fn as_str(&self) -> &'static str {
        match self {
            ChangeReason::Discovered => "discovered",
            ChangeReason::Reachable => "reachable",
            ChangeReason::Unreachable => "unreachable",
            ChangeReason::Gone => "gone",
        }
    }
}

/// One backend lifecycle edge between two snapshots.
#[derive(Debug, Clone, PartialEq)]
pub struct BackendChange {
    /// Direction of the change.
    pub event: LifecycleEvent,
    /// Why it changed.
    pub reason: ChangeReason,
    /// Display name.
    pub backend: String,
    /// Owning provider.
    pub provider: String,
    /// `host:port` of the backend's LAN listener.
    pub address: String,
    /// NetherNet network ID, when known.
    pub network_id: Option<String>,
}

/// Diff two snapshots into the lifecycle edges between them.
///
/// Backends are identified by `(name, provider)`, so the same name under two
/// providers stays distinct. The result is ordered by backend, then provider.
pub fn backend_changes(
    previous: &[BackendStatus],
    current: &[BackendStatus],
) -> Vec<BackendChange> {
    let before: HashMap<(&str, &str), &BackendStatus> = previous
        .iter()
        .map(|backend| ((backend.name.as_str(), backend.provider.as_str()), backend))
        .collect();

    let mut changes = Vec::new();

    for now in current {
        match before.get(&(now.name.as_str(), now.provider.as_str())) {
            None => changes.push(change(LifecycleEvent::Added, ChangeReason::Discovered, now)),
            // A backend is unadvertised until its first probe answer, so only a
            // return after an earlier answer is an `added` edge; a first answer
            // produces nothing.
            Some(before) if !before.reachable && now.reachable && before.last_seen_ms.is_some() => {
                changes.push(change(LifecycleEvent::Added, ChangeReason::Reachable, now));
            }
            Some(before) if before.reachable && !now.reachable => {
                // Describe the entry being removed: an address may already have
                // changed on a re-spawned connector.
                changes.push(change(
                    LifecycleEvent::Removed,
                    ChangeReason::Unreachable,
                    before,
                ));
            }
            Some(_) => {}
        }
    }

    let still_there: HashSet<(&str, &str)> = current
        .iter()
        .map(|backend| (backend.name.as_str(), backend.provider.as_str()))
        .collect();

    for gone in previous {
        if !still_there.contains(&(gone.name.as_str(), gone.provider.as_str())) {
            changes.push(change(LifecycleEvent::Removed, ChangeReason::Gone, gone));
        }
    }

    changes.sort_by(|left, right| {
        left.backend
            .cmp(&right.backend)
            .then_with(|| left.provider.cmp(&right.provider))
    });

    changes
}

fn change(event: LifecycleEvent, reason: ChangeReason, backend: &BackendStatus) -> BackendChange {
    BackendChange {
        event,
        reason,
        backend: backend.name.clone(),
        provider: backend.provider.clone(),
        address: backend.address.clone(),
        network_id: backend.network_id.clone(),
    }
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
