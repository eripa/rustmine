# Backend lifecycle logs — design

**Status:** approved 2026-11-23
**Date:** 2026-11-23

## Intent

Operators want `info`-level, high-signal lines about worlds appearing and disappearing
("found server X", "server X not responding, removing"). Today the router emits no
`tracing::info!` at all: lifecycle changes are silent, and the only runtime output at the
default level is warnings about failures.

## Goals

- One `info!` line per lifecycle edge, keyed by a structured `(event, reason)` pair so a
  consumer can group by either.
- Edge-triggered: a steady world logs nothing.
- Emitted from `refresh_status`, the single place a change becomes visible to clients.

## Non-goals

- Per-datagram logging (already `debug!`).
- An `updated` event for an address or network-ID change (a restarted world reads as
  `removed`/`unreachable` then `added`/`reachable`).
- Provider-level transitions ("docker stopped answering") — the
  `rustmine_provider_ready` metric and the existing reconcile warning cover that.
- New configuration keys.

## Anti-goals

- Logging per reconcile tick or per probe (spam that hides the signal).
- Putting player names, XUIDs, or SDP in log fields.

## Constraints

- `RUSTMINE_LOG` filter and `log_format` stay as they are; these lines are `info`.
- `/status` and `/metrics` shapes unchanged.
- `cargo fmt --check` and `clippy --all-targets -D warnings` clean; TDD per task.

## Approaches considered

1. **Diff in `refresh_status`** *(chosen, user's choice)* — the new backend list is already
   computed there; the previous list is available from the status snapshot before it is
   overwritten. No new state, one call site, and the exact list clients see.
2. **Log in `apply_outcome`** — the reconcile outcome knows `added`/`removed`/`updated`, but
   it does not know reachability, so "not responding" would be missing and the log would
   describe intent rather than what clients see.
3. **Log in the connector actor** — closest to the event, but per-backend sockets mean a
   second place that must agree with the snapshot, and no view of a backend vanishing from
   its provider.

## Design

`src/status.rs` gains:

```rust
pub enum LifecycleEvent { Added, Removed }        // as_str() -> "added" | "removed"
pub enum ChangeReason { Discovered, Reachable, Unreachable, Gone }
                                                   // as_str() -> the snake_case name

pub struct BackendChange {
    pub event: LifecycleEvent,
    pub reason: ChangeReason,
    pub backend: String,
    pub provider: String,
    pub address: String,
    pub network_id: Option<String>,
}

pub fn backend_changes(previous: &[BackendStatus], current: &[BackendStatus]) -> Vec<BackendChange>
```

Backends are matched on `(name, provider)`. Rules, in order, per current backend:

| previous state | current state | event | reason |
|---|---|---|---|
| absent | present | `added` | `discovered` |
| `reachable=false` | `reachable=true` | `added` | `reachable` |
| `reachable=true` | `reachable=false` | `removed` | `unreachable` |
| present | absent | `removed` | `gone` |

`refresh_status` reads `shared.status.snapshot()` before writing (it already clones a
snapshot for `/status`), calls `backend_changes(&previous.backends, &backends)`, and logs
each: `info!(backend, provider, address, network_id, event, reason, "backend added" |
"backend removed")`. Because the first snapshot is empty, every configured world logs one
`added`/`discovered` at startup.

`backend_changes` is pure and sorts its output by backend name, so tests assert exact
vectors without capturing a tracing subscriber.

## Tests

`tests/lifecycle.rs`: startup discovery; steady state logs nothing (empty vector);
reachable→unreachable; unreachable→reachable; present→absent; unreachable→absent
(`gone`, not `unreachable`); two changes in one tick sorted by name.

## What's left to the builder

- `Action::as_str` vs `Display` for the enums; literal text of the two messages.
- Whether the `network_id` field is omitted when unknown or rendered empty (JSON flattens
  fields; the plan picks `""` for a stable field set).
- README wording for the new log vocabulary.
