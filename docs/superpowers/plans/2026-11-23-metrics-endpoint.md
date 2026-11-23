# Prometheus Metrics Endpoint Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Serve Prometheus text metrics on the existing status listener, reusing the router's counters and health snapshot plus new error counters, with Linux process metrics.

**Architecture:** A new `src/metrics.rs` owns a `prometheus::Registry` and the shared `Counters`. `Counters` swaps its `AtomicU64` fields for `IntCounter`/`IntCounterVec` handles registered in that registry, so `/metrics` is a straight encode and `/status` keeps its JSON shape by reading the same handles. `refresh_status` writes the health gauges it already computes.

**Tech Stack:** Rust 2024, `prometheus` 0.14 (`default-features = false, features = ["process"]`), `axum` 0.8, `tower` for router tests.

**Spec:** `docs/superpowers/specs/2026-11-23-metrics-design.md`

## Global Constraints

- Prometheus dependency is exactly `prometheus = { version = "0.14", default-features = false, features = ["process"] }` — no protobuf, no OpenSSL anywhere.
- `status_listen` stays the only listener; no new configuration keys; `/metrics` is loopback-bound like `/status`.
- `/status` keeps its current JSON shape, including `counters.signals_dropped` as an unlabeled total.
- No player names, XUIDs, or SDP contents in metrics or labels.
- `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` clean before every commit (`just fmt`, `just clippy`).
- Every task ends with a signed commit on `main`.

## Review Focus

1. Scrape before any provider has reconciled: `/metrics` must return 200 with `rustmine_build_info` and `rustmine_ready 0` — never 500, never hang.
2. A backend that has never answered: `rustmine_backend_reachable{...} 0` present, no `rustmine_backend_last_seen_timestamp_seconds` series — an alert on a never-seen world must fire, not silently have no series.
3. A backend name containing `"`, `\`, or a newline: labels are escaped and the exposition stays parseable.
4. A backend removed from its provider: its `rustmine_backend_*` series disappear rather than freezing at the last value.
5. A scrape racing `refresh_status`: no panic from a poisoned lock or duplicate registration.

## File Structure

- Create `src/metrics.rs` — registry, `Metrics`, gauge writing, encoding.
- Modify `src/status.rs` — `StatusState` holds `Arc<Metrics>`; `/metrics` route; `Counters` internals.
- Modify `src/lib.rs` — `pub mod metrics;`.
- Modify `src/app.rs` — build `Metrics`, error counters, `set_health` call.
- Modify `src/router/discovery.rs`, `src/backend/connector.rs`, `src/backend/registry.rs` — increment sites.
- Modify `Cargo.toml` — the one dependency.
- Create `tests/metrics.rs`, `tests/support/mod.rs` (helper), `tests/status.rs`, `tests/healthcheck.rs`, `tests/backend.rs`, `tests/connector.rs` — updated call sites and new tests.
- Modify `README.md`, `docs/superpowers/specs/2026-11-22-rustmine-design.md` — docs.

---

### Task 1: Serve `/metrics` with build and process metrics

**Files:**
- Create: `src/metrics.rs`, `tests/metrics.rs`
- Modify: `Cargo.toml`, `src/lib.rs`, `src/status.rs:112-160`, `src/status.rs:196-220`, `src/app.rs:60-100`, `tests/status.rs:10-18`, `tests/healthcheck.rs:11-17`, `tests/support/mod.rs:294`

**Interfaces:**
- Produces:
  - `rustmine::metrics::Metrics`
  - `Metrics::new() -> Metrics`
  - `Metrics::with_counters(counters: Arc<Counters>) -> Metrics`
  - `Metrics::counters(&self) -> Arc<Counters>`
  - `Metrics::render(&self) -> String`
  - `StatusState::new(listen: SocketAddr, metrics: Arc<Metrics>) -> StatusState`
  - `StatusState::metrics(&self) -> Arc<Metrics>`
  - `StatusState::counters(&self) -> Arc<Counters>`
- Consumes: `rustmine::status::{Counters, StatusState, status_router}`.

- [ ] **Step 1: Write the failing test**

Create `tests/metrics.rs`:

```rust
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
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test --test metrics`
Expected: compile error, `unresolved import rustmine::metrics`.

- [ ] **Step 3: Add the dependency and the module**

Add to `Cargo.toml` under `[dependencies]`, alphabetically after `humantime-serde`:

```toml
prometheus = { version = "0.14", default-features = false, features = ["process"] }
```

Add `pub mod metrics;` to `src/lib.rs` after `pub mod logging;`.

Create `src/metrics.rs`. `Metrics::new()` delegates to `with_counters(Arc::new(Counters::default()))`. `with_counters` builds `prometheus::Registry::new()`, registers a `prometheus::IntGaugeVec` named `rustmine_build_info` with label `version`, sets it to 1 for `env!("CARGO_PKG_VERSION")`, and under `#[cfg(target_os = "linux")]` registers `prometheus::process_collector::ProcessCollector::for_self()`. Registration failures are programming errors: `.expect(...)`. `render()` encodes `self.registry.gather()` with `prometheus::TextEncoder::new()` into a `Vec<u8>` and converts to `String`. Add `impl Default for Metrics` delegating to `new()`.

- [ ] **Step 4: Wire `StatusState` to `Metrics` and add the route**

In `src/status.rs`: replace the `counters: Arc<Counters>` field of `StatusState` with `metrics: Arc<Metrics>`; `new` takes `Arc<Metrics>`; add `metrics()` and `counters()` accessors (the latter returns `self.metrics.counters()`); `status()` uses `state.counters().snapshot()`. Add to `status_router`:

```rust
.route("/metrics", get(metrics))
```

with the handler:

```rust
async fn metrics(State(state): State<StatusState>) -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/plain; version=0.0.4; charset=utf-8")],
        state.metrics().render(),
    )
}
```

Update the three construction sites: `src/app.rs` builds `let metrics = Arc::new(Metrics::new());` then `let counters = metrics.counters();` (use `counters` where `Counters::default()` was) and `StatusState::new(config.listen, Arc::clone(&metrics))`; `tests/status.rs` and `tests/healthcheck.rs` and `tests/support/mod.rs::status_json` construct `Arc::new(Metrics::new())` (support: `Metrics::with_counters(Arc::clone(&self.counters))`).

- [ ] **Step 5: Run the tests**

Run: `cargo test --test metrics --test status --test healthcheck`
Expected: PASS, including the existing 4 status tests and the healthcheck test.

- [ ] **Step 6: Format, lint, commit**

```bash
just fmt && just clippy
git add Cargo.toml Cargo.lock src/lib.rs src/metrics.rs src/status.rs src/app.rs tests/metrics.rs tests/status.rs tests/healthcheck.rs tests/support/mod.rs
git commit -m "feat(metrics): serve /metrics with build and process metrics"
```

---

### Task 2: Turn the counters into registry metrics

**Files:**
- Modify: `src/status.rs:12-50`, `src/metrics.rs`, `src/router/discovery.rs:84-101`, `src/backend/connector.rs:227-341`, `tests/metrics.rs`

**Interfaces:**
- Produces: `Counters` fields `discovery_requests`, `responses_sent`, `signals_forwarded`, `signals_dropped` of type `prometheus::IntCounter`; `Counters::new()`; `Counters::default()` preserved; `Counters::snapshot()` unchanged in signature.
- Consumes: `Metrics::with_counters` from Task 1.

- [ ] **Step 1: Write the failing test**

Append to `tests/metrics.rs`:

```rust
#[tokio::test]
async fn counters_render_as_metrics() {
    let metrics = Arc::new(Metrics::new());
    metrics.counters().discovery_requests.inc_by(3);
    let (_, text) = scrape(&metrics).await;
    assert!(text.contains("rustmine_discovery_requests_total 3"), "{text}");
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test --test metrics counters_render_as_metrics`
Expected: FAIL, `method inc_by not found` or `rustmine_discovery_requests_total` absent.

- [ ] **Step 3: Replace the atomics**

In `src/status.rs`, `Counters` becomes:

```rust
pub struct Counters {
    pub discovery_requests: IntCounter,
    pub responses_sent: IntCounter,
    pub signals_forwarded: IntCounter,
    pub signals_dropped: IntCounter,
}
```

`Counters::new()` builds each with `IntCounter::new("rustmine_<name>_total", "<one-line help>").expect(...)`; implement `Default` as `Self::new()`. `snapshot()` reads with `.get()`. Keep `CounterSnapshot` unchanged.

In `Metrics::with_counters`, register each of the four with `registry.register(Box::new(counter.clone())).expect("register counter")`.

- [ ] **Step 4: Update every increment site**

Replace `counters.<field>.fetch_add(1, Ordering::Relaxed)` with `counters.<field>.inc()` in `src/router/discovery.rs` (4 sites) and `src/backend/connector.rs` (7 sites), and drop the now-unused `std::sync::atomic::Ordering` imports (clippy fails on them; `connector.rs` keeps `Ordering` for `probe_send_failed`).

- [ ] **Step 5: Run the tests**

Run: `cargo test --test metrics --test status --test connector --test discovery`
Expected: PASS; `/status` still reports `counters.discovery_requests` as a number.

- [ ] **Step 6: Format, lint, commit**

```bash
just fmt && just clippy
git add src/status.rs src/metrics.rs src/router/discovery.rs src/backend/connector.rs tests/metrics.rs
git commit -m "feat(metrics): back the counters with registry metrics"
```

---

### Task 3: Split drops by reason

**Files:**
- Modify: `src/status.rs`, `src/metrics.rs`, `src/router/discovery.rs:84-101,171`, `src/backend/connector.rs:227-304,334`, `tests/metrics.rs`, `tests/connector.rs`

**Interfaces:**
- Produces:
  - `pub enum DropReason { RateLimited, UnknownNetworkId, UnknownClient, UnexpectedSource, UnexpectedResponse, Unparseable, SendFailed }`
  - `DropReason::ALL: [DropReason; 7]`
  - `DropReason::as_str(self) -> &'static str` → `"rate_limited"`, `"unknown_network_id"`, `"unknown_client"`, `"unexpected_source"`, `"unexpected_response"`, `"unparseable"`, `"send_failed"`
  - `Counters::dropped(&self, reason: DropReason)`
- Consumes: `Counters` from Task 2.

- [ ] **Step 1: Write the failing test**

Append to `tests/metrics.rs`:

```rust
use rustmine::status::DropReason;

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
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test --test metrics every_drop_reason`
Expected: compile error, no `DropReason`.

- [ ] **Step 3: Replace the counter with a labeled vec**

In `src/status.rs`: add the `DropReason` enum with `ALL` and `as_str`; change `signals_dropped: IntCounter` to a private `dropped: IntCounterVec` built with `IntCounterVec::new(Opts::new("rustmine_signals_dropped_total", "Signaling datagrams dropped."), &["reason"])`; add `pub fn dropped(&self, reason: DropReason)` doing `self.dropped.with_label_values(&[reason.as_str()]).inc()`; `snapshot()` computes `signals_dropped` by summing `DropReason::ALL`. Register the vec in `Metrics::with_counters`.

- [ ] **Step 4: Give every drop site its reason**

| Site | Call |
|---|---|
| `discovery.rs:84` rate limiter | `counters.dropped(DropReason::RateLimited)` |
| `discovery.rs:97` response on 7551 | `counters.dropped(DropReason::UnexpectedResponse)` |
| `discovery.rs:100` client datagram unparseable | `counters.dropped(DropReason::Unparseable)` |
| `discovery.rs:171` unknown recipient | `counters.dropped(DropReason::UnknownNetworkId)` |
| `connector.rs:227` pong from a stranger | `counters.dropped(DropReason::UnexpectedSource)` |
| `connector.rs:292` client unknown to the table | `counters.dropped(DropReason::UnknownClient)` |
| `connector.rs:304` backend datagram unparseable | `counters.dropped(DropReason::Unparseable)` |
| `connector.rs:271`, `:280`, `:334` forward `send_to` | add `else { counters.dropped(DropReason::SendFailed) }` to each `is_ok()` |

- [ ] **Step 5: Add the send-failure test**

Append to `tests/connector.rs` (import `ConnectorCommand` at the top):

```rust
#[tokio::test]
async fn a_forward_to_an_unroutable_backend_counts_send_failed() {
    let counters = Arc::new(Counters::default());
    let handle = spawn_connector(
        BackendSpec {
            provider: "static".into(),
            id: "gone".into(),
            name: "gone".into(),
            address: "255.255.255.255:7551".into(),
        },
        ConnectorConfig {
            probe_interval: Duration::from_millis(20),
            unreachable_after: Duration::from_secs(2),
            advertise_address: Some("127.0.0.1".parse().unwrap()),
        },
        Arc::new(ClientTable::new(Duration::from_secs(60), 16)),
        Arc::new(RwLock::new(HashMap::new())),
        counters.clone(),
    )
    .unwrap();

    for _ in 0..2 {
        handle
            .tx
            .send(ConnectorCommand::Forward {
                datagram: vec![0u8; 48],
                client_addr: "127.0.0.1:9".parse().unwrap(),
            })
            .await
            .unwrap();
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(counters.snapshot().signals_dropped, 2);
}
```

The socket never sets `SO_BROADCAST`, so `send_to` to the broadcast address fails with `EACCES` on Linux and macOS — that is the failure under test.

- [ ] **Step 6: Run the tests**

Run: `cargo test --test metrics --test connector --test discovery --test status`
Expected: PASS; `tests/connector.rs:200` still asserts an unexpected-source drop totals 1.

- [ ] **Step 7: Format, lint, commit**

```bash
just fmt && just clippy
git add src/status.rs src/metrics.rs src/router/discovery.rs src/backend/connector.rs tests/metrics.rs tests/connector.rs
git commit -m "feat(metrics): label dropped datagrams by reason"
```

---

### Task 4: Count the failure paths that only log today

**Files:**
- Modify: `src/status.rs`, `src/metrics.rs`, `src/backend/registry.rs:20-95`, `src/backend/connector.rs` (`Actor`, `claim_network_id`), `src/app.rs:185-200,255-275,315-335`, `tests/backend.rs:15-33`, `tests/connector.rs`, `tests/metrics.rs`

**Interfaces:**
- Produces:
  - `Counters`: `provider_reconcile_errors: IntCounterVec` (`["provider"]`), `connector_start_errors: IntCounterVec` (`["provider"]`), `backend_address_conflicts: IntCounterVec` (`["provider"]`), `network_id_conflicts: IntCounter`, `probe_send_errors: IntCounterVec` (`["backend", "provider"]`)
  - `Registry::reconcile(&mut self, provider: &str, specs: Vec<BackendSpec>, counters: &Counters) -> ReconcileOutcome`
  - `fn claim_network_id(index: &mut HashMap<u64, String>, id: u64, key: &str, counters: &Counters) -> bool`
- Consumes: `Counters` from Task 3.

- [ ] **Step 1: Write the failing tests**

Append to `tests/metrics.rs`:

```rust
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
```

In `tests/backend.rs`, change `registry_dedupes_identical_addresses_deterministically` to build a `Counters`, pass `&counters` to its three `reconcile` calls, and assert:

```rust
assert_eq!(
    counters.backend_address_conflicts.with_label_values(&["b"]).get(),
    1
);
```

In `src/backend/connector.rs`'s `a_network_id_is_claimed_by_one_connector_only` unit test, pass a `Counters` and assert `counters.network_id_conflicts.get() == 1` after the rejected claim.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --test metrics error_counters --test backend`
Expected: compile error, unknown fields.

- [ ] **Step 3: Add the counters and register them**

Add the five fields to `Counters::new()` and `Metrics::with_counters`. Spellings come from the metric table in the spec; help strings are one line each.

- [ ] **Step 4: Increment at each failure site**

- `Registry::reconcile` gains the `counters` parameter; on an address that `used.insert` rejects, before the existing `tracing::warn!`, call `counters.backend_address_conflicts.with_label_values(&[provider]).inc()`. Update both callers in `src/app.rs` (`reconcile_once`, and `list_backends` which creates a local `let counters = Counters::new();`) and the tests in `tests/backend.rs`.
- `claim_network_id` gains `counters` and increments `network_id_conflicts` next to its warning; the `Actor` passes `&self.counters`.
- `Actor` gains `backend: String` and `provider: String` fields set from `spec.name` and `spec.provider` in `spawn_connector`; in the probe-send `Err` arm increment `probe_send_errors.with_label_values(&[&self.backend, &self.provider])` on every failure (the existing `probe_send_failed` flag still gates only the log line).
- In `src/app.rs`, the `Err` arm of `reconcile_once`'s `provider.reconcile()` increments `provider_reconcile_errors.with_label_values(&[name])`; the `spawn_connector` `Err` arm in `apply_outcome` increments `connector_start_errors.with_label_values(&[&spec.provider])`.

- [ ] **Step 5: Run the tests**

Run: `cargo test`
Expected: PASS, whole suite.

- [ ] **Step 6: Format, lint, commit**

```bash
just fmt && just clippy
git add src/status.rs src/metrics.rs src/backend/registry.rs src/backend/connector.rs src/app.rs tests/backend.rs tests/connector.rs tests/metrics.rs
git commit -m "feat(metrics): count provider, connector and routing failures"
```

---

### Task 5: Publish the health snapshot as gauges

**Files:**
- Modify: `src/metrics.rs`, `src/status.rs` (re-export nothing new), `src/app.rs::refresh_status`, `tests/metrics.rs`, `tests/support/mod.rs`

**Interfaces:**
- Produces:
  - `Metrics::set_health(&self, ready: bool, providers: &[ProviderStatus], backends: &[BackendStatus])`
  - `TestRouter::metrics_text(&self) -> String` (test helper)
- Consumes: `rustmine::status::{BackendStatus, ProviderStatus}`.

- [ ] **Step 1: Write the failing tests**

Append to `tests/metrics.rs`:

```rust
use rustmine::status::{BackendStatus, ProviderStatus};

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
    metrics.set_health(true, &providers(0), &[]);
    let mut odd = backend("a\"b", true, Some(1));
    odd.name = "a\"b\\c".into();
    metrics.set_health(true, &providers(1), &[odd]);
    assert!(
        metrics
            .render()
            .contains("rustmine_backend_reachable{backend=\"a\\\"b\\\\c\",provider=\"static\"} 1"),
        "{}",
        metrics.render()
    );
}
```

Append to `tests/discovery.rs` (the router-level proof that labels match reality):

```rust
#[tokio::test]
async fn metrics_report_a_reachable_backend_after_discovery() {
    let backend = FakeBackend::start(7).await;
    let router = TestRouter::start(&[&backend]).await;
    router.wait_for_network_ids(&[7]).await;

    let text = router.metrics_text().await;
    assert!(
        text.contains("rustmine_backend_reachable{backend=\"world-7\",provider=\"static\"} 1"),
        "{text}"
    );
    assert!(text.contains("rustmine_provider_ready{provider=\"static\"} 1"), "{text}");
    assert!(text.contains("rustmine_ready 1"), "{text}");
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --test metrics --test discovery`
Expected: compile error, no `set_health`/`metrics_text`.

- [ ] **Step 3: Implement `set_health`**

Add to `Metrics`: `backend_reachable: IntGaugeVec` (`["backend", "provider"]`), `backend_last_seen: GaugeVec` (`["backend", "provider"]`), `provider_ready: IntGaugeVec` (`["provider"]`), `provider_backends: IntGaugeVec` (`["provider"]`), `ready: IntGauge`, and a `Mutex<Published>` where `Published { backends: HashSet<(String, String)>, providers: HashSet<String> }` remembers what is currently exposed.

`set_health` sets each gauge, computes the timestamp as `SystemTime::now().duration_since(UNIX_EPOCH).as_secs_f64() - last_seen_ms as f64 / 1000.0` (skip the series when `last_seen_ms` is `None`), then calls `remove_label_values(...).ok()` for every key and provider that was published last time and is absent now, and replaces the remembered set. Lock the mutex for the whole update so a concurrent scrape cannot see a half-removed set.

- [ ] **Step 4: Call it from `refresh_status`**

In `src/app.rs::refresh_status`, after the existing `set_providers`/`set_backends`/`set_ready` calls, add:

```rust
shared
    .status
    .metrics()
    .set_health(ready, &providers, &backends);
```

`providers` and `backends` are moved by the setters today: pass `&providers`/`&backends` to the setters too (or clone before) so both see the same values.

- [ ] **Step 5: Add the test helper**

In `tests/support/mod.rs`, add `metrics_text()` next to `status_json()`: build `Metrics::with_counters(Arc::clone(&self.counters))`, `StatusState::new(self.addr, metrics.clone())`, collect backends with `rustmine::app::collect_backends` as `status_json` does, build `vec![ProviderStatus { name: "static".into(), ok: true, backends: backends.len() }]`, call `metrics.set_health(true, &providers, &backends)`, then `oneshot` a `GET /metrics` and return the body as `String`.

- [ ] **Step 6: Run the tests**

Run: `cargo test`
Expected: PASS, whole suite.

- [ ] **Step 7: Format, lint, commit**

```bash
just fmt && just clippy
git add src/metrics.rs src/app.rs tests/metrics.rs tests/discovery.rs tests/support/mod.rs
git commit -m "feat(metrics): publish backend and provider health as gauges"
```

---

### Task 6: Document the endpoint

**Files:**
- Modify: `README.md` (status/health section), `docs/superpowers/specs/2026-11-22-rustmine-design.md:718-720`

- [ ] **Step 1: README**

Add a `### Metrics` subsection to the observability part of the README covering: `GET /metrics` on `status_listen`, that it is loopback-bound like `/status`, the metric table (names, labels, meaning), that `process_*` appears on Linux only, and the alert examples from the spec:

```promql
max_over_time(rustmine_backend_reachable[5m]) == 0
rustmine_provider_ready == 0
rate(rustmine_provider_reconcile_errors_total[5m]) > 0
sum by (reason) (rate(rustmine_signals_dropped_total[5m])) > 0
```

- [ ] **Step 2: Spec pointer**

In decision 7 of the 2026-11-22 design ("No Prometheus in v1"), append: `Implemented in 2026-11-23-metrics-design.md.`

- [ ] **Step 3: Verify and commit**

Run: `just test && just fmt && just clippy`
Expected: PASS.

```bash
git add README.md docs/superpowers/specs/2026-11-22-rustmine-design.md
git commit -m "docs: document the /metrics endpoint"
```

---

## Self-Review

- **Spec coverage:** endpoint and encoding (Task 1), existing counters (Task 2), drop reasons (Task 3), all five new error counters and both conflict counters (Task 4), health gauges with removal (Task 5), process metrics (Task 1), docs (Task 6). No spec requirement is left without a task.
- **Type consistency:** `Metrics::with_counters`, `StatusState::new(listen, metrics)`, `Counters::dropped(DropReason)`, `Registry::reconcile(.., &Counters)`, `claim_network_id(.., &Counters)`, `Metrics::set_health(ready, &providers, &backends)` are used with the same names and argument orders wherever they appear.
- **Known blind spot:** `probe_send_errors` has no end-to-end test — the probe-send `Err` arm needs an unroutable backend and is verified by review plus the rendering test. If a cheap injection point appears while implementing, add one.
