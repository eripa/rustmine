# Backend Lifecycle Logs Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Emit one `info!` line per backend lifecycle edge, keyed by a structured `(event, reason)` pair, from `refresh_status`.

**Architecture:** A pure `backend_changes(previous, current) -> Vec<BackendChange>` in `src/status.rs` diffs two `BackendStatus` lists on `(name, provider)`. `refresh_status` snapshots the previous status before overwriting it, logs each change at `info`, then writes as today.

**Tech Stack:** Rust 2024, `tracing`, existing axum status path. No new dependencies.

**Spec:** `docs/superpowers/specs/2026-11-23-backend-lifecycle-logs-design.md`

## Global Constraints

- These lines are `info`; the `RUSTMINE_LOG` filter and `log_format` config stay unchanged.
- `/status` and `/metrics` shapes are unchanged.
- No player names, XUIDs, or SDP in log fields; fields are `backend`, `provider`, `address`, `network_id`, `event`, `reason`.
- Event strings exactly `"added"` / `"removed"`; reason strings exactly `"discovered"`, `"reachable"`, `"unreachable"`, `"gone"`.
- `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` clean before every commit; `just fmt` only checks, run `cargo fmt` to format.
- Every task ends with a signed commit on the branch.

## Review Focus

1. Startup: one `added`/`discovered` per configured world, never a second line for a world that answered before the first refresh.
2. Steady state: two identical refresh inputs yield an empty change list — no per-tick spam.
3. A backend present-but-unreachable that then leaves its provider logs `gone`, not `unreachable` followed by `gone`.
4. Same display name under two providers produces two distinct entries, not one collision.
5. A backend name with spaces, quotes or non-ASCII must not panic the log call or the diff.

## File Structure

- Modify `src/status.rs` — `LifecycleEvent`, `ChangeReason`, `BackendChange`, `backend_changes`.
- Modify `src/app.rs` — read the previous snapshot in `refresh_status`, log each change.
- Create `tests/lifecycle.rs`.
- Modify `README.md` — the log vocabulary.

---

### Task 1: Diff backend lifecycle and log each edge

**Files:**
- Modify: `src/status.rs` (after `BackendStatus`, around the struct at `src/status.rs:84-105`)
- Modify: `src/app.rs::refresh_status` (`src/app.rs:345-378`)
- Test: `tests/lifecycle.rs`

**Interfaces:**
- Produces:
  - `pub enum LifecycleEvent { Added, Removed }` with `pub fn as_str(&self) -> &'static str`
  - `pub enum ChangeReason { Discovered, Reachable, Unreachable, Gone }` with `as_str(&self) -> &'static str`
  - `pub struct BackendChange { pub event: LifecycleEvent, pub reason: ChangeReason, pub backend: String, pub provider: String, pub address: String, pub network_id: Option<String> }`
  - `pub fn backend_changes(previous: &[BackendStatus], current: &[BackendStatus]) -> Vec<BackendChange>`
- Consumes: `rustmine::status::BackendStatus` (`name`, `provider`, `address`, `network_id: Option<String>`, `reachable`, `last_seen_ms`, `advertisement`).

- [ ] **Step 1: Write the failing tests**

Create `tests/lifecycle.rs`:

```rust
use rustmine::status::{BackendStatus, ChangeReason, LifecycleEvent, backend_changes};

fn backend(name: &str, reachable: bool) -> BackendStatus {
    BackendStatus {
        name: name.into(),
        provider: "static".into(),
        address: "127.0.0.1:7551".into(),
        network_id: Some("42".into()),
        reachable,
        last_seen_ms: None,
        advertisement: None,
    }
}

#[test]
fn a_first_snapshot_discovers_every_world() {
    let changes = backend_changes(&[], &[backend("a", true), backend("b", false)]);
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0].backend, "a");
    assert_eq!(changes[0].event, LifecycleEvent::Added);
    assert_eq!(changes[0].reason, ChangeReason::Discovered);
    assert_eq!(changes[1].backend, "b");
    assert_eq!(changes[1].reason, ChangeReason::Discovered);
}

#[test]
fn an_unchanged_snapshot_produces_nothing() {
    let snapshot = [backend("a", true), backend("b", false)];
    assert!(backend_changes(&snapshot, &snapshot).is_empty());
}

#[test]
fn a_world_going_quiet_is_removed_as_unreachable() {
    let changes = backend_changes(&[backend("a", true)], &[backend("a", false)]);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].event, LifecycleEvent::Removed);
    assert_eq!(changes[0].reason, ChangeReason::Unreachable);
}

#[test]
fn a_world_answering_again_is_added_as_reachable() {
    let changes = backend_changes(&[backend("a", false)], &[backend("a", true)]);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].event, LifecycleEvent::Added);
    assert_eq!(changes[0].reason, ChangeReason::Reachable);
}

#[test]
fn a_world_leaving_its_provider_is_gone() {
    let changes = backend_changes(&[backend("a", true), backend("b", true)], &[backend("b", true)]);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].backend, "a");
    assert_eq!(changes[0].event, LifecycleEvent::Removed);
    assert_eq!(changes[0].reason, ChangeReason::Gone);
}

#[test]
fn an_unreachable_world_leaving_is_gone_not_unreachable() {
    let changes = backend_changes(&[backend("a", false)], &[]);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].reason, ChangeReason::Gone);
}

#[test]
fn the_same_name_under_two_providers_stays_distinct() {
    let mut docker = backend("world", true);
    docker.provider = "docker".into();
    let changes = backend_changes(&[], &[docker, backend("world", true)]);
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0].provider, "docker");
    assert_eq!(changes[1].provider, "static");
}

#[test]
fn odd_names_do_not_confuse_the_diff() {
    let odd = backend("wörld \"one\"\\two", true);
    let changes = backend_changes(&[], &[odd.clone()]);
    assert_eq!(changes[0].backend, "wörld \"one\"\\two");
    assert!(backend_changes(&[odd.clone()], &[odd]).is_empty());
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --test lifecycle`
Expected: compile error, no `backend_changes`.

- [ ] **Step 3: Implement the diff in `src/status.rs`**

Add the two enums (deriving `Debug, Clone, Copy, PartialEq, Eq`), `BackendChange` (deriving `Debug, Clone, PartialEq`), and:

```rust
pub fn backend_changes(previous: &[BackendStatus], current: &[BackendStatus]) -> Vec<BackendChange> {
    let before: HashMap<(&str, &str), &BackendStatus> = previous
        .iter()
        .map(|backend| ((backend.name.as_str(), backend.provider.as_str()), backend))
        .collect();

    let mut changes = Vec::new();

    for now in current {
        match before.get(&(now.name.as_str(), now.provider.as_str())) {
            None => changes.push(change(LifecycleEvent::Added, ChangeReason::Discovered, now)),
            Some(before) if !before.reachable && now.reachable => {
                changes.push(change(LifecycleEvent::Added, ChangeReason::Reachable, now));
            }
            Some(before) if before.reachable && !now.reachable => {
                changes.push(change(LifecycleEvent::Removed, ChangeReason::Unreachable, now));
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
```

`as_str` returns the literal strings from Global Constraints. Import `HashMap`/`HashSet` in `src/status.rs`.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --test lifecycle`
Expected: PASS, 8 tests.

- [ ] **Step 5: Log the changes from `refresh_status`**

In `src/app.rs::refresh_status`, before `collect_backends`, capture `let previous = shared.status.snapshot();`. After `let backends = collect_backends(...).await;`, add:

```rust
for change in backend_changes(&previous.backends, &backends) {
    let message = match change.event {
        LifecycleEvent::Added => "backend added",
        LifecycleEvent::Removed => "backend removed",
    };
    tracing::info!(
        backend = %change.backend,
        provider = %change.provider,
        address = %change.address,
        network_id = change.network_id.as_deref().unwrap_or(""),
        event = change.event.as_str(),
        reason = change.reason.as_str(),
        "{message}"
    );
}
```

Import `backend_changes` and `LifecycleEvent` from `crate::status`.

- [ ] **Step 6: Run the full suite, format, lint, commit**

```bash
cargo test
cargo fmt && just fmt && just clippy
git add src/status.rs src/app.rs tests/lifecycle.rs
git commit -m "feat(logs): emit backend lifecycle events at info"
```

---

### Task 2: Document the log vocabulary

**Files:**
- Modify: `README.md` (the observability/status section that already lists `/metrics`)

- [ ] **Step 1: Add the vocabulary**

Add a short `### Logs` subsection after the `/metrics` material: default filter `info` (`RUSTMINE_LOG` overrides it, `log_format` picks JSON or pretty); one `info` line per lifecycle edge with fields `backend`, `provider`, `address`, `network_id`, `event`, `reason`; the table of four `(event, reason)` pairs; a note that a steady world logs nothing, that per-datagram detail is `debug`, and that a world whose network ID changes after a restart reads as `removed`/`unreachable` then `added`/`reachable`.

- [ ] **Step 2: Verify and commit**

```bash
cargo test && cargo fmt --check && just clippy
git add README.md
git commit -m "docs: describe the backend lifecycle log events"
```

---

## Self-Review

- **Spec coverage:** all four events, the field set, the `refresh_status` call site, the pure function and its tests, and the docs.
- **Type consistency:** `backend_changes`, `LifecycleEvent`, `ChangeReason`, `BackendChange` are used with the same names and shapes in the tests, the implementation and the call site.
- **Deliberate gap:** no test asserts the log line itself (capturing a tracing subscriber is disproportionate here); the diff logic is fully tested and the call site is four lines. The final review should judge whether that seam is acceptable.
