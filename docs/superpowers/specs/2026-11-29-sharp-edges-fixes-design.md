# Sharp Edges Fixes — Design

**Date:** 2026-11-29
**Source:** Sharp-edges analysis of `rustmine` 0.2.0 (`src/`, `nix/module.nix`)
**Scope:** Findings 1–11 from that analysis. Finding 12 (duplicate static names,
unknown network fallback, healthcheck substring, `RUSTMINE_LOG`) is out of
scope for this PR.

## Threat model

1. **LAN attacker** — can send UDP datagrams, knows the hard-coded NetherNet LAN
   key, and can spoof source addresses.
2. **Operator** — makes configuration mistakes (typos, copy-pasted examples).
3. **Embedder** — links the crate and calls its public modules.

## Decisions

| # | Finding | Decision |
|---|---|---|
| 1a | UDP 7551 answers any source, `openFirewall` opens it globally | **Dropped 2026-11-29:** the human partner chose the application-level filter as the enforcement point. `openFirewall` keeps its current behaviour; the NixOS module is not changed by this PR. |
| 1b | No app-level source restriction | New `lan_only: bool` (default `true`). The discovery listener drops datagrams whose source is not RFC 1918, loopback or link-local, counting `non_lan_source`. Connector sockets are not filtered (clients cannot discover them off-LAN), but they gain rate limiting in item 8. |
| 2 | `status_listen` can silently expose unauthenticated endpoints | `Config::warnings()` returns operator warnings; `run` logs them at `warn`, `check` prints them to stderr. Warn when `status_listen` is not loopback and when `lan_only` is false. |
| 3 | `advertise_address` accepts IPv6/non-local values | `Config::validate` rejects non-IPv4. `App::build` bind-probes the address and fails startup when it is not assigned to this host. `check` validates family only: a bind is a side effect and depends on the host's current addresses. |
| 4 | IPv4-only router resolves backends to any family | `resolve` parses/collects, keeps only IPv4, and errors when none is available. `Config::validate` rejects IPv6 literals in static addresses after the existing self-reference check, so `[::1]:7551` still reports "points at the router". |
| 5 | Timing knobs have no bounds | Hard minimums and maximums: `probe_interval` 10 ms–5 min, `docker.interval` 100 ms–5 min, `client_ttl` 1 s–1 h, `unreachable_after` ≤ 10 min (and ≥ `probe_interval`). Values chosen so existing tests (20 ms probe) stay valid. |
| 6 | Docker port 0 accepted; invalid port label silently falls back | `docker.port == 0` is a startup error. An invalid or zero `rustmine.port` label logs a warning and skips the container (fail-closed) instead of substituting the default. |
| 7 | Bare `labels` entry matches `key=false` | `Config::validate` requires `key=value` with a non-empty key. Empty values remain valid. This is a breaking config change; README documents the migration. |
| 8 | Connector sockets bypass the rate limiter | Extract the token bucket into `router/rate_limit.rs`; the connector rate-limits datagrams whose source is not `backend_addr` at 20/s with burst 40, counting `rate_limited`. |
| 9 | Discovery loop awaits a per-connector send | Use `try_send`; count `send_failed` on `Full`/`Closed`. A full channel now drops that one reply instead of stalling every client. |
| 10 | Client IDs are self-asserted; silent overwrite; O(n) eviction | `ClientTable::insert` returns whether an existing ID moved to a new address; the connector counts `client_id_conflicts` and logs at debug. Overwrite is kept (clients roam), but eviction uses a lazy FIFO with sequence numbers (amortised O(1)) instead of a full scan. |
| 11 | Public crypto error distinguishes padding/MAC; no size cap | Public `open` returns one opaque `InvalidDatagram`; the detailed variants become a module-private `OpenError` for unit tests. `open` rejects inputs larger than `MAX_OPEN_DATAGRAM` (65,507) before allocating. |

## Breaking changes

- `lan_only` defaults to `true`: deployments that accept discovery from public
  addresses must set `lan_only: false`.
- `docker.labels` entries must be `key=value`; bare keys are rejected at startup.
- `docker.port: 0` is rejected.
- `net::crypto::open` now returns `InvalidDatagram` (crate is `publish = false`,
  so no downstream semver contract).

## Test strategy

Rust: unit tests beside each helper, integration tests in `tests/` for the
listener, connector, Docker provider and config schema. Each commit runs its own
test target and the full suite before commit.

No Nix test: the NixOS firewall change was dropped. The Nix module is unchanged,
so `nix flake check --no-build` is not part of this PR's gate.

## Out of scope

- Finding 12 (duplicate static names, unknown Docker network fallback,
  healthcheck substring, `RUSTMINE_LOG`).
- Applying `lan_only` to connector sockets.
- Configurable rate limits.
- Any change to the NetherNet wire format or key derivation.
