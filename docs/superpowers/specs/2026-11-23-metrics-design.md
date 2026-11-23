# Prometheus metrics endpoint — design

**Status:** approved 2026-11-23
**Date:** 2026-11-23
**Supersedes:** design decision 7 of `2026-11-22-rustmine-design.md` ("No Prometheus in v1"); the endpoint it deferred is this one.

## Intent

Operators need to alert on two things the router already knows but only prints:
worlds that stop being reachable, and the failure paths that today exist only as
`tracing` warnings. They also want the process-level runtime numbers a Go
service gets for free. One scrape target, no sidecar.

## Goals

- `GET /metrics` on the existing `status_listen` port, Prometheus text exposition.
- Traffic counters (discovery, responses, forwarded, dropped by reason).
- Per-backend reachability and freshness; per-provider readiness and backend count.
- New error counters for the failure paths that currently only log.
- Process metrics (`process_cpu_seconds_total`, `process_resident_memory_bytes`,
  `process_open_fds`, `process_start_time_seconds`, …) on Linux.

## Non-goals

- No jemalloc / allocator metrics, no tokio task gauge (no stable source).
- No tracing→metrics bridge; errors are counted at their throw site.
- No second listener or `metrics_listen` config key; no auth.
- `/status` JSON keeps its current shape. `/metrics` is additive.

## Anti-goals

- Per-client or per-network-ID labels — unbounded cardinality.
- Player names, XUIDs, or SDP contents in any label (spec §8.6 already forbids this).
- A metric whose only consumer would be a dashboard nobody asked for.

## Constraints

- `status_listen` defaults to loopback; metrics inherit that. Exposing them means
  moving the bind address, exactly as for `/status` today.
- Distroless image, no OpenSSL, `cargo fmt` + `clippy --all-targets -D warnings`.
- Existing 59 tests stay green; new behaviour lands test-first per repo convention.

## Approaches considered

1. **Registry at source** *(chosen)* — `Counters`' fields become `IntCounter`
   handles; a `Metrics` struct owns the registry, the labeled counters and the
   gauges; `refresh_status` writes gauges (it already computes every value);
   the handler encodes the registry.
2. **Registry per scrape** — keep the atomics, build a throwaway registry per
   request. No hot-path edits, but labeled error counters need hand-managed
   `HashMap<String, AtomicU64>` storage, so the labelled part gets reinvented.
3. **Hand-rolled text** — render megabytes by hand and read `/proc` ourselves.
   No dependency, but escaping, naming and process metrics all become our code.

Chosen: 1. The counters are already one struct of atomics, so the change is a
rename of the increment calls; it is the only option where `signals_dropped{reason}`
and per-provider error counters need no bespoke storage; and it is what the 2026-11-22
spec anticipated ("a registry can be added later").

## Design

### Dependency

`prometheus = { version = "0.14", default-features = false, features = ["process"] }`
— no protobuf. The `process` collector is Linux-only; on macOS (the user's lab)
it registers nothing and the process metrics are simply absent.

### New module `src/metrics.rs`

```rust
pub struct Metrics {
    registry: prometheus::Registry,
    counters: Arc<Counters>,          // discovery/responses/forwarded/dropped{reason}
    // error counters and gauges, all registry-owned
}

impl Metrics {
    pub fn new() -> Self;             // counters + error counters + gauges + process collector
    pub fn with_counters(counters: Arc<Counters>) -> Self;  // wraps counters a caller already holds
    pub fn counters(&self) -> Arc<Counters>;
    pub fn render(&self) -> String;   // TextEncoder → text/plain; version=0.0.4
    pub fn set_health(&self, ready: bool, providers: &[ProviderStatus], backends: &[BackendStatus]);
}
```

`Counters` keeps its name and `snapshot()` API but stores `IntCounter`s
(`IntCounter::new(...)` unregistered, so `Counters::default()` still works in
tests). `StatusState` holds `Arc<Metrics>` instead of `Arc<Counters>`; a
`StatusState::new(listen, metrics)` replaces today's two-argument form.
`status_router` gains `.route("/metrics", get(metrics))`; the handler returns
`metrics.render()` with the encoder's content type.

### Metric set

| Metric | Type | Labels |
|---|---|---|
| `rustmine_discovery_requests_total` | counter | — |
| `rustmine_responses_sent_total` | counter | — |
| `rustmine_signals_forwarded_total` | counter | — |
| `rustmine_signals_dropped_total` | counter | `reason` |
| `rustmine_provider_reconcile_errors_total` | counter | `provider` |
| `rustmine_connector_start_errors_total` | counter | `provider` |
| `rustmine_backend_address_conflicts_total` | counter | `provider` |
| `rustmine_network_id_conflicts_total` | counter | — |
| `rustmine_probe_send_errors_total` | counter | `backend`, `provider` |
| `rustmine_backend_reachable` | gauge 0/1 | `backend`, `provider` |
| `rustmine_backend_last_seen_timestamp_seconds` | gauge | `backend`, `provider` |
| `rustmine_provider_ready` | gauge 0/1 | `provider` |
| `rustmine_provider_backends` | gauge | `provider` |
| `rustmine_ready` | gauge 0/1 | — |
| `rustmine_build_info` | gauge, always 1 | `version` |
| `process_*` | from crate | — (Linux only) |

`signals_dropped{reason}` values: `rate_limited` (discovery rate limiter),
`unknown_network_id` (7551 signal with no owning connector), `unknown_client`
(backend signal to a client the table forgot), `unexpected_source` (pong from an
address other than the probed backend), `unexpected_response` (pong on 7551),
`unparseable` (either direction), `send_failed` (a forward `send_to` error that
today is silently discarded).

`/status` keeps `signals_dropped` as the sum over reasons.

### Where each value is written

- Discovery: `router/discovery.rs` increment sites switch to
  `counters.dropped(reason)`; `discovery_requests` unchanged.
- Connector: `backend/connector.rs` sites as above; the actor gains the spec's
  `name`/`provider` so probe-send errors can be labelled. `claim_network_id`
  takes the counters and bumps `network_id_conflicts_total` where it warns.
  The three `send_to(...).is_ok()` forwarding paths gain an `else` that counts
  `send_failed`.
- Providers: `app.rs` `reconcile_once` bumps `provider_reconcile_errors_total{provider}`
  on the existing `Err` arm; `apply_outcome`'s `spawn_connector` error arm bumps
  `connector_start_errors_total{provider}`. `Registry::reconcile` takes `&Counters`
  and bumps `backend_address_conflicts_total{provider}` where it warns.
- Health: `refresh_status` calls `metrics.set_health(ready, &providers, &backends)`
  after the existing computation. It keeps the previous key set and calls
  `remove_label_values` for backends/providers that disappeared, so a removed
  world's series goes away rather than sticking at its last value.

### What the alerts look like

```promql
max_over_time(rustmine_backend_reachable[5m]) == 0          # a world is unhealthy
rustmine_provider_ready == 0                                # we are blind to a provider
rate(rustmine_provider_reconcile_errors_total[5m]) > 0      # provider queries failing
sum by (reason) (rate(rustmine_signals_dropped_total[5m])) > 0
```

A world removed from its provider loses its series entirely — that is a
deliberate configuration change, not an outage, so it gets no alert by default.

### Tests

- `src/metrics.rs` unit tests: counters render with the expected names; a label
  value with quotes/newlines is escaped; `build_info` present.
- `tests/metrics.rs`: `TestRouter` → `GET /metrics` returns 200; after one
  discovery round it contains `rustmine_backend_reachable{provider="static",backend="…"} 1`
  and `rustmine_provider_ready{provider="static"} 1`; `/status` counters still match.
- Gauge cleanup: `set_health` twice with different backend sets leaves no stale series.
- Drop reasons: incrementing each reason through the counters yields distinct
  series and a `/status` total equal to the sum.

### Docs

README gains a `/metrics` subsection with the endpoint, the metric list and the
example alerts; the 2026-11-22 spec's decision 7 gains a one-line pointer to this doc.

## Left to the builder

- Exact help strings and label ordering.
- Whether `rustmine_responses_sent_total` should be named `…_discovery_responses_total`
  (kept as-is here to match `/status`).
- Test scaffolding details for exercising `send_failed` (simplest: a unit test on
  the counters plus the existing unreachable-address integration path).
