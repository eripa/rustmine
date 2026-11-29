# Sharp Edges Fixes Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Close findings 1–11 from the sharp-edges review in eleven commits on one branch, shipped as one pull request.

**Architecture:** Each commit is a self-contained hardening change: an application-level LAN source filter, startup warnings, four config-schema validations, IPv4-only backend resolution, a shared token bucket for connector sockets, non-blocking discovery sends, client-id conflict accounting with O(1) eviction, and an opaque crypto error with a size cap. Each commit carries its own regression tests and README updates. The NixOS firewall task is dropped (see Task 1).

**Tech Stack:** Rust 1.88 (edition 2024), Tokio, axum, prometheus, serde_yaml_ng, Nix flakes, NixOS modules, just.

**Spec:** `docs/superpowers/specs/2026-11-29-sharp-edges-fixes-design.md`

## Global Constraints

- Branch `security/sharp-edges` off `main` at `42d724b`; `main` stays untouched.
- **Do not stage** the pre-existing dirty `.devcontainer/devcontainer-lock.json`.
- Commit messages: lowercase conventional prefixes (`fix(nix):`, `fix(config):`, …), one commit per task.
- No new crate dependencies. Use `std`/Tokio only (`VecDeque`, `mpsc::try_send`, existing `prometheus`).
- MSRV stays 1.88. `#![forbid(unsafe_code)]` and `deny(missing_docs)` stay in force; every new public item gets a doc comment.
- Defaults that change behaviour must be documented in `README.md` in the same commit.
- Per commit: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and the task's test target pass. Before the PR: `just check` and `nix flake check --no-build`.
- Nix may be unavailable in the dev container; if so, run the eval commands in the task and record in the PR that `nix flake check` was not executed locally.

## Review Focus

- A discovery request from a public source with `lan_only: true` produces no reply and increments `non_lan_source`; loopback must still work (existing integration tests run from `127.0.0.1`).
- `advertise_address` naming an unassigned IPv4 must fail `rustmine run` before any connector starts, while `rustmine check` still accepts it (documented split).
- A Docker container labelled `rustmine.port=0` or `rustmine.port=junk` must not be advertised (no `ip:0`, no silent fallback to 7551).
- A client id reused from a different address must increment `rustmine_client_id_conflicts_total` while still accepting the new address, so roaming clients keep working.
- A connector whose command channel is full must cost one dropped reply, not a stalled listener; other connectors must keep answering within the same 300 ms window.

---

### Task 1: Scope the NixOS firewall to LAN sources — **DROPPED**

> **Decision 2026-11-29:** the human partner dropped this task. The application
> `lan_only` filter (Task 2) is the enforcement point; `openFirewall` keeps its
> current behaviour. Do not execute the steps below; they are kept for the
> record.

**Files:**
- Modify: `nix/module.nix` (options block and `config` block)
- Modify: `flake.nix` (add a `checks` output)
- Modify: `docs/nixos-example.nix` (comment near `openFirewall`)
- Test: `flake.nix` checks (Nix eval)

**Interfaces:**
- Consumes: nothing.
- Produces: `services.rustmine.allowedSourceCIDRs` — `listOf str`, default `["10.0.0.0/8" "172.16.0.0/12" "192.168.0.0/16" "169.254.0.0/16" "127.0.0.0/8"]`.

- [ ] **Step 1: Add the option and the two backend rules**

In `nix/module.nix`, after `openFirewall`, add:

```nix
    allowedSourceCIDRs = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [
        "10.0.0.0/8"
        "172.16.0.0/12"
        "192.168.0.0/16"
        "169.254.0.0/16"
        "127.0.0.0/8"
      ];
      description = ''
        Sources allowed to reach UDP 7551 when openFirewall is enabled. Public
        sources are excluded by default: discovery fans out one reply per world,
        so an internet-reachable listener is a reflector. Add CIDRs here for
        overlay networks, or set openFirewall = false and manage rules yourself.
      '';
    };
```

Replace `networking.firewall.allowedUDPPorts = lib.mkIf cfg.openFirewall [ 7551 ];` with:

```nix
    # Docker is enabled below in the example, and networking.nftables.enable
    # defaults to false, so the iptables backend is the default path.
    networking.firewall.extraCommands =
      lib.mkIf (cfg.openFirewall && !config.networking.nftables.enable)
        (lib.concatMapStringsSep "\n"
          (cidr: "iptables -A nixos-fw -p udp --dport 7551 -s ${cidr} -j nixos-fw-accept")
          cfg.allowedSourceCIDRs);

    networking.firewall.extraInputRules =
      lib.mkIf (cfg.openFirewall && config.networking.nftables.enable)
        "ip saddr { ${lib.concatStringsSep ", " cfg.allowedSourceCIDRs} } udp dport 7551 counter accept";
```

- [ ] **Step 2: Add the eval regression check**

In `flake.nix`, add a `checks` output after `devShells`:

```nix
      checks = forSystems linuxSystems (pkgs: {
        rustmine-module-firewall =
          let
            system = pkgs.stdenv.hostPlatform.system;
            base = {
              services.rustmine = {
                enable = true;
                package = pkgs.hello;
                openFirewall = true;
              };
            };
            evaluate = extra: (lib.nixosSystem {
              inherit system;
              modules = [ ./nix/module.nix base extra ];
            }).config;
            iptables = evaluate { };
            nftables = evaluate { networking.nftables.enable = true; };
          in
          assert lib.assertMsg
            (lib.hasInfix "-s 10.0.0.0/8" iptables.networking.firewall.extraCommands)
            "openFirewall must scope UDP 7551 to RFC 1918 (iptables)";
          assert lib.assertMsg
            (lib.hasInfix "10.0.0.0/8" nftables.networking.firewall.extraInputRules)
            "openFirewall must scope UDP 7551 to RFC 1918 (nftables)";
          assert lib.assertMsg
            (!(builtins.elem 7551 iptables.networking.firewall.allowedUDPPorts))
            "openFirewall must not open UDP 7551 to every source";
          pkgs.runCommand "rustmine-module-firewall-check" { } "touch $out";
      });
```

- [ ] **Step 3: Verify the check fails before the implementation**

Temporarily revert the `module.nix` change in the working tree (keep the check), then run:

```bash
nix flake check --no-build 2>&1 | tail -20
```

Expected: the assertion `openFirewall must scope UDP 7551 …` fails. Restore the implementation.

- [ ] **Step 4: Verify the check passes**

```bash
nix flake check --no-build
```

Expected: exit 0, including `rustmine-module-firewall` for both Linux systems. If `nix` is unavailable, run `nix-instantiate --eval --strict -E 'import ./flake.nix'` only if the flake can be evaluated, and note the limitation in the PR.

- [ ] **Step 5: Update the example comment**

In `docs/nixos-example.nix`, replace the `openFirewall` comment with:

```nix
    # Opens UDP 7551 to allowedSourceCIDRs (RFC 1918, loopback and link-local
    # by default). Gameplay ports are published by Docker, which installs its
    # own firewall rules.
```

- [ ] **Step 6: Commit**

```bash
git add nix/module.nix flake.nix docs/nixos-example.nix
git commit -m "fix(nix): scope openFirewall UDP 7551 to LAN sources"
```

---

### Task 2: Add an application-level LAN source filter

**Files:**
- Modify: `src/config.rs` (field, default, `Default`, `validate` untouched)
- Modify: `src/router/discovery.rs` (config field, predicate, drop path, unit tests)
- Modify: `src/status.rs` (`DropReason::NonLanSource`, `ALL` length 8)
- Modify: `src/app.rs` (pass the setting)
- Modify: `tests/support/mod.rs` (`lan_only: true`)
- Modify: `README.md` (config table, `reason` list)
- Test: `tests/config.rs`, `src/router/discovery.rs` unit test

**Interfaces:**
- Consumes: nothing.
- Produces: `Config::lan_only: bool` (default `true`); `DiscoveryConfig::lan_only: bool`; `pub(crate) fn is_lan_source(ip: IpAddr) -> bool`; `DropReason::NonLanSource` with label `non_lan_source`.

- [ ] **Step 1: Write the failing tests**

In `tests/config.rs`:

```rust
#[test]
fn config_defaults_to_lan_only() {
    let cfg = Config::from_yaml("{}").unwrap();
    assert!(cfg.lan_only);
    assert!(!Config::from_yaml("lan_only: false\n").unwrap().lan_only);
}
```

In `src/router/discovery.rs` tests:

```rust
#[test]
fn lan_source_predicate_accepts_private_and_rejects_public() {
    assert!(is_lan_source("192.168.1.10".parse().unwrap()));
    assert!(is_lan_source("10.0.0.1".parse().unwrap()));
    assert!(is_lan_source("172.16.0.1".parse().unwrap()));
    assert!(is_lan_source("169.254.1.1".parse().unwrap()));
    assert!(is_lan_source("127.0.0.1".parse().unwrap()));
    assert!(!is_lan_source("8.8.8.8".parse().unwrap()));
    assert!(!is_lan_source("203.0.113.5".parse().unwrap()));
    assert_eq!(DropReason::NonLanSource.as_str(), "non_lan_source");
}
```

- [ ] **Step 2: Run them to verify they fail**

```bash
cargo test --test config config_defaults_to_lan_only
cargo test --lib lan_source_predicate
```

Expected: compile errors (`lan_only` and `is_lan_source` do not exist).

- [ ] **Step 3: Implement the config field and predicate**

In `src/config.rs`, add `pub lan_only: bool` with `#[serde(default = "default_lan_only")]`, plus:

```rust
fn default_lan_only() -> bool {
    true
}
```

and set `lan_only: true` in `Config::default()`.

In `src/router/discovery.rs`:

```rust
use std::net::IpAddr;

/// Whether `ip` is a LAN-local source: RFC 1918, loopback, or link-local.
pub(crate) fn is_lan_source(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_private() || ip.is_loopback() || ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
    }
}
```

Add `pub lan_only: bool` to `DiscoveryConfig`, and in `serve`, immediately after `recv_from`:

```rust
                let Ok((len, src)) = received else { break };
                if cfg.lan_only && !is_lan_source(src.ip()) {
                    counters.dropped(DropReason::NonLanSource);
                    continue;
                }
```

In `src/status.rs`, add the variant, extend `ALL` to eight entries, and map it to `"non_lan_source"`.

In `src/app.rs`, pass `lan_only: config.lan_only` into `DiscoveryConfig`; in `tests/support/mod.rs`, set `lan_only: true`.

- [ ] **Step 4: Run the tests**

```bash
cargo test --test config
cargo test --test discovery
cargo test --lib lan_source_predicate
```

Expected: PASS. The existing discovery tests send from `127.0.0.1`, so loopback must keep working.

- [ ] **Step 5: Update the docs**

`README.md`: add `lan_only` (`true`) to the configuration table with "Reject discovery from sources outside RFC 1918, loopback and link-local."; add `non_lan_source` to the `reason` list. Add one sentence under Observability: setting `lan_only: false` accepts requests from any source and logs a warning at startup.

- [ ] **Step 6: Commit**

```bash
git add src/config.rs src/router/discovery.rs src/status.rs src/app.rs tests/support/mod.rs tests/config.rs README.md
git commit -m "fix(discovery): reject non-LAN discovery sources by default"
```

---

### Task 3: Warn when the status endpoint is exposed

**Files:**
- Modify: `src/config.rs` (`warnings`)
- Modify: `src/main.rs` (`run` and `Command::Check`)
- Test: `tests/config.rs`

**Interfaces:**
- Consumes: `Config::lan_only` from Task 2.
- Produces: `pub fn Config::warnings(&self) -> Vec<String>`.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn warnings_are_empty_for_the_secure_defaults() {
    assert!(Config::from_yaml("{}").unwrap().warnings().is_empty());
}

#[test]
fn a_non_loopback_status_listener_warns() {
    let cfg = Config::from_yaml("status_listen: 0.0.0.0:9101\n").unwrap();
    let warnings = cfg.warnings();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("status_listen"), "{warnings:?}");
}

#[test]
fn disabling_lan_only_warns() {
    let warnings = Config::from_yaml("lan_only: false\n").unwrap().warnings();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("lan_only"), "{warnings:?}");
}
```

- [ ] **Step 2: Run to verify failure**

```bash
cargo test --test config warnings
```

Expected: compile error (`warnings` does not exist).

- [ ] **Step 3: Implement**

```rust
/// Operator warnings that do not make the configuration invalid.
pub fn warnings(&self) -> Vec<String> {
    let mut warnings = Vec::new();
    if !self.status_listen.ip().is_loopback() {
        warnings.push(format!(
            "status_listen {} is not loopback; /status and /metrics have no authentication",
            self.status_listen
        ));
    }
    if !self.lan_only {
        warnings.push(
            "lan_only is false; discovery accepts requests from any source".to_string(),
        );
    }
    warnings
}
```

In `src/main.rs`, `Command::Check` prints each warning to stderr before `configuration OK`; `run` passes each warning to `tracing::warn!` after `init_logging`.

- [ ] **Step 4: Run the tests**

```bash
cargo test --test config
```

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/config.rs src/main.rs tests/config.rs
git commit -m "fix(config): warn when the status endpoint is exposed"
```

---

### Task 4: Validate `advertise_address` at startup

**Files:**
- Modify: `src/config.rs` (family check + locality probe)
- Modify: `src/app.rs` (`App::build`)
- Test: `tests/config.rs`

**Interfaces:**
- Consumes: nothing.
- Produces: `pub fn Config::check_local_advertise_address(&self) -> anyhow::Result<()>`.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn advertise_address_must_be_ipv4() {
    let err = Config::from_yaml("advertise_address: \"::1\"\n").unwrap_err();
    assert!(err.to_string().contains("IPv4"), "{err}");
}

#[test]
fn a_loopback_advertise_address_is_local() {
    let cfg = Config::from_yaml("advertise_address: 127.0.0.1\n").unwrap();
    cfg.check_local_advertise_address().unwrap();
}

#[test]
fn an_unassigned_advertise_address_is_rejected() {
    let cfg = Config::from_yaml("advertise_address: 198.51.100.7\n").unwrap();
    assert!(cfg.check_local_advertise_address().is_err());
}
```

- [ ] **Step 2: Run to verify failure**

```bash
cargo test --test config advertise_address
```

Expected: FAIL — IPv6 is accepted and `check_local_advertise_address` does not exist.

- [ ] **Step 3: Implement**

In `validate`, add before the timing checks:

```rust
        if let Some(address) = self.advertise_address
            && !address.is_ipv4()
        {
            bail!(
                "advertise_address must be IPv4, got {address} (NetherNet LAN discovery is IPv4 only)"
            );
        }
```

Add:

```rust
    /// Fail when `advertise_address` is not assigned to this host.
    ///
    /// `validate` is side-effect free and checks only the family. This probe
    /// runs at startup, before connectors bind per-backend sockets.
    pub fn check_local_advertise_address(&self) -> anyhow::Result<()> {
        let Some(address) = self.advertise_address else {
            return Ok(());
        };
        std::net::UdpSocket::bind(SocketAddr::new(address, 0)).with_context(|| {
            format!("advertise_address {address} is not assigned to this host")
        })?;
        Ok(())
    }
```

Call `config.check_local_advertise_address()?;` as the first statement of `App::build`.

- [ ] **Step 4: Run the tests**

```bash
cargo test --test config
cargo test --test app
```

Expected: PASS.

- [ ] **Step 5: Update the README**

In the configuration table, extend the `advertise_address` row: "unset | Source IPv4 for per-backend sockets (multi-homed hosts). Must be an address assigned to this host; `run` fails otherwise."

- [ ] **Step 6: Commit**

```bash
git add src/config.rs src/app.rs tests/config.rs README.md
git commit -m "fix(config): validate advertise_address at startup"
```

---

### Task 5: Keep backend resolution IPv4-only

**Files:**
- Modify: `src/backend/connector.rs` (`resolve`)
- Modify: `src/config.rs` (reject IPv6 literal statics)
- Test: `tests/connector.rs`, `tests/config.rs`

**Interfaces:**
- Consumes: nothing.
- Produces: `resolve` keeps its signature and now returns an error for an IPv6-only target.

- [ ] **Step 1: Write the failing tests**

In the tests module of `src/backend/connector.rs` (beside the existing `a_hostname_is_resolved_without_blocking`):

```rust
#[tokio::test]
async fn resolve_is_ipv4_only() {
    assert!(resolve("[::1]:7551").await.is_err());
    let addr = resolve("localhost:7551").await.expect("localhost resolves");
    assert!(addr.is_ipv4(), "expected an IPv4 address, got {addr}");
}
```

In `tests/config.rs`:

```rust
#[test]
fn config_rejects_an_ipv6_static_backend() {
    let err =
        Config::from_yaml("static:\n  - name: v6\n    address: \"[fd00::5]:7551\"\n").unwrap_err();
    assert!(err.to_string().contains("IPv6"), "{err}");
}
```

Keep `config_rejects_bracketed_ipv6_loopback_static_entry` passing: `[::1]:7551` must still report "points at the router", so the family check runs after the self-reference check.

- [ ] **Step 2: Run to verify failure**

```bash
cargo test --lib resolve_is_ipv4_only
cargo test --test config config_rejects_an_ipv6_static_backend
```

Expected: FAIL — the v6 literal resolves and the config accepts it.

- [ ] **Step 3: Implement**

```rust
async fn resolve(address: &str) -> anyhow::Result<SocketAddr> {
    if let Ok(addr) = address.parse::<SocketAddr>() {
        if !addr.ip().is_ipv4() {
            anyhow::bail!("backend address {address} is not IPv4; the router is IPv4-only");
        }
        return Ok(addr);
    }

    let addrs: Vec<SocketAddr> = tokio::net::lookup_host(address).await?.collect();
    addrs.into_iter().find(SocketAddr::is_ipv4).ok_or_else(|| {
        anyhow::anyhow!("backend address {address} has no IPv4 address; the router is IPv4-only")
    })
}
```

In `Config::validate`'s static loop, after `static_backend_points_at_router`:

```rust
            if static_backend_is_ipv6(backend) {
                bail!(
                    "static backend '{}' address '{}' is IPv6; the router is IPv4-only",
                    backend.name,
                    backend.address
                );
            }
```

with:

```rust
fn static_backend_is_ipv6(backend: &StaticBackend) -> bool {
    let Ok((host, _)) = static_backend_target(backend) else {
        return false;
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.parse::<std::net::Ipv6Addr>().is_ok()
}
```

- [ ] **Step 4: Run the tests**

```bash
cargo test --test config
cargo test --test connector
```

Expected: PASS, including the existing bracketed-loopback test.

- [ ] **Step 5: Commit**

```bash
git add src/backend/connector.rs src/config.rs tests/connector.rs tests/config.rs
git commit -m "fix(backend): keep backend resolution IPv4-only"
```

---

### Task 6: Bound probe and lifetime durations

**Files:**
- Modify: `src/config.rs` (constants + validation)
- Test: `tests/config.rs`

**Interfaces:**
- Consumes: nothing.
- Produces: hard bounds described in the spec; no signature changes.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn config_rejects_a_tiny_probe_interval() {
    let err = Config::from_yaml("probe_interval: 1ms\n").unwrap_err();
    assert!(err.to_string().contains("probe_interval"), "{err}");
}

#[test]
fn config_rejects_a_stale_unreachable_after() {
    let err = Config::from_yaml("unreachable_after: 11m\n").unwrap_err();
    assert!(err.to_string().contains("unreachable_after"), "{err}");
}

#[test]
fn config_rejects_a_client_ttl_above_one_hour() {
    let err = Config::from_yaml("client_ttl: 2h\n").unwrap_err();
    assert!(err.to_string().contains("client_ttl"), "{err}");
}

#[test]
fn config_rejects_a_tiny_docker_interval() {
    let err = Config::from_yaml("docker:\n  interval: 10ms\n").unwrap_err();
    assert!(err.to_string().contains("docker.interval"), "{err}");
}
```

- [ ] **Step 2: Run to verify failure**

```bash
cargo test --test config
```

Expected: the four new tests FAIL.

- [ ] **Step 3: Implement**

```rust
const MIN_PROBE_INTERVAL: Duration = Duration::from_millis(10);
const MAX_PROBE_INTERVAL: Duration = Duration::from_secs(300);
const MIN_DOCKER_INTERVAL: Duration = Duration::from_millis(100);
const MAX_DOCKER_INTERVAL: Duration = Duration::from_secs(300);
const MIN_CLIENT_TTL: Duration = Duration::from_secs(1);
const MAX_CLIENT_TTL: Duration = Duration::from_secs(3600);
const MAX_UNREACHABLE_AFTER: Duration = Duration::from_secs(600);
```

Replace the zero checks with range checks that name the bound, for example:

```rust
        if !(MIN_PROBE_INTERVAL..=MAX_PROBE_INTERVAL).contains(&self.probe_interval) {
            bail!(
                "probe_interval must be between {MIN_PROBE_INTERVAL:?} and {MAX_PROBE_INTERVAL:?}, got {:?}",
                self.probe_interval
            );
        }
```

Apply the same shape to `docker.interval`, `client_ttl`, and `unreachable_after` (`..=MAX_UNREACHABLE_AFTER` after the existing `>= probe_interval` check).

- [ ] **Step 4: Run the tests**

```bash
cargo test --test config
cargo test --test app
```

Expected: PASS. `tests/app.rs` uses a 20 ms probe interval, above the 10 ms minimum.

- [ ] **Step 5: Update the README**

Extend the configuration table rows with the accepted ranges.

- [ ] **Step 6: Commit**

```bash
git add src/config.rs tests/config.rs README.md
git commit -m "fix(config): bound probe and lifetime durations"
```

---

### Task 7: Reject port zero and invalid Docker port labels

**Files:**
- Modify: `src/config.rs` (`docker.port` validation)
- Modify: `src/backend/docker.rs` (`label_port`, skip invalid)
- Test: `tests/config.rs`, `tests/docker_provider.rs`

**Interfaces:**
- Consumes: nothing.
- Produces: `fn label_port(labels: &HashMap<String, String>, cfg: &DockerConfig) -> Option<u16>` (private).

- [ ] **Step 1: Write the failing tests**

`tests/config.rs`:

```rust
#[test]
fn config_rejects_docker_port_zero() {
    let err = Config::from_yaml("docker:\n  port: 0\n").unwrap_err();
    assert!(err.to_string().contains("docker.port"), "{err}");
}
```

`tests/docker_provider.rs`:

```rust
#[test]
fn mapping_skips_a_container_with_an_invalid_port_label() {
    let cfg = DockerConfig::default();
    for label in ["junk", "0"] {
        let info = inspect(&format!(
            r#"{{"Id":"abc","Name":"/world-a","State":{{"Status":"running"}},
          "Config":{{"Labels":{{"rustmine.enable":"true","rustmine.port":"{label}"}}}},
          "NetworkSettings":{{"Networks":{{"bridge":{{"IPAddress":"172.17.0.2"}}}}}}}}"#
        ));
        assert!(
            spec_from_inspect(&info, &cfg).is_none(),
            "label {label} must skip the container"
        );
    }
}
```

- [ ] **Step 2: Run to verify failure**

```bash
cargo test --test config config_rejects_docker_port_zero
cargo test --test docker_provider mapping_skips_a_container_with_an_invalid_port_label
```

Expected: FAIL.

- [ ] **Step 3: Implement**

In `Config::validate`, beside the docker interval check:

```rust
        if self.docker.port == 0 {
            bail!("docker.port must be greater than zero");
        }
```

In `src/backend/docker.rs`:

```rust
fn label_port(labels: &HashMap<String, String>, cfg: &DockerConfig) -> Option<u16> {
    match labels.get(&cfg.port_label) {
        None => Some(cfg.port),
        Some(raw) => raw.parse::<u16>().ok().filter(|port| *port != 0),
    }
}
```

Replace the existing `port` expression with:

```rust
    let Some(port) = label_port(labels, cfg) else {
        tracing::warn!(
            container = ?info.name,
            label = %cfg.port_label,
            "invalid or zero port label; skipping container"
        );
        return None;
    };
```

- [ ] **Step 4: Run the tests**

```bash
cargo test --test config
cargo test --test docker_provider
```

Expected: PASS; the existing `mapping_accepts_manymine_alias_and_port_label` still sees `7552`.

- [ ] **Step 5: Commit**

```bash
git add src/config.rs src/backend/docker.rs tests/config.rs tests/docker_provider.rs
git commit -m "fix(docker): reject port zero and invalid port labels"
```

---

### Task 8: Require `key=value` Docker labels

**Files:**
- Modify: `src/config.rs` (`validate`)
- Modify: `README.md` (labels note)
- Test: `tests/config.rs`

**Interfaces:**
- Consumes: nothing.
- Produces: startup errors for bare or empty-key labels.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn config_rejects_a_bare_docker_label() {
    let err = Config::from_yaml("docker:\n  labels:\n    - rustmine.enable\n").unwrap_err();
    assert!(err.to_string().contains("key=value"), "{err}");
}

#[test]
fn config_rejects_a_docker_label_with_an_empty_key() {
    let err = Config::from_yaml("docker:\n  labels:\n    - \"=true\"\n").unwrap_err();
    assert!(err.to_string().contains("key=value"), "{err}");
}

#[test]
fn config_accepts_an_empty_docker_label_value() {
    Config::from_yaml("docker:\n  labels:\n    - \"rustmine.enable=\"\n").unwrap();
}
```

- [ ] **Step 2: Run to verify failure**

```bash
cargo test --test config config_rejects_a_bare_docker_label
```

Expected: FAIL.

- [ ] **Step 3: Implement**

In `validate`, before the static loop:

```rust
        for label in &self.docker.labels {
            let Some((key, _)) = label.split_once('=') else {
                bail!("docker.labels entry '{label}' must be key=value");
            };
            if key.is_empty() {
                bail!("docker.labels entry '{label}' has an empty key; expected key=value");
            }
        }
```

- [ ] **Step 4: Run the tests**

```bash
cargo test --test config
```

Expected: PASS. The default labels are already `key=value`.

- [ ] **Step 5: Update the README**

In the `docker` settings paragraph, add: "Each `labels` entry must be `key=value`; bare keys are rejected at startup."

- [ ] **Step 6: Commit**

```bash
git add src/config.rs tests/config.rs README.md
git commit -m "fix(config): require key=value docker labels"
```

---

### Task 9: Rate-limit client datagrams on connector sockets

**Files:**
- Create: `src/router/rate_limit.rs` (moved from `discovery.rs`)
- Modify: `src/router/mod.rs` (`pub(crate) mod rate_limit;`)
- Modify: `src/router/discovery.rs` (import, remove local limiter)
- Modify: `src/backend/connector.rs` (per-source limiter for non-backend sources)
- Test: `tests/connector.rs`, moved unit tests in `rate_limit.rs`

**Interfaces:**
- Consumes: nothing.
- Produces: `pub(crate) struct RateLimiter` with `new(rate: u32, burst: u32) -> Self`, `allow(&mut self, ip: IpAddr, now: Instant) -> bool`, `allow_cost(&mut self, ip: IpAddr, cost: f64, now: Instant) -> bool`.

- [ ] **Step 1: Write the failing test**

In `tests/connector.rs`:

```rust
#[tokio::test]
async fn connector_rate_limits_client_signals_per_source() {
    let backend = FakeBackend::start(1).await;
    let counters = Arc::new(Counters::default());
    let handle = spawn_connector(
        BackendSpec {
            provider: "static".into(),
            id: "dev".into(),
            name: "dev".into(),
            address: backend.addr().to_string(),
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
    .await
    .unwrap();

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if handle.state().read().await.network_id == Some(1) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    let client = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let signal = rustmine::nethernet::message::Signal {
        kind: rustmine::nethernet::message::SignalKind::ConnectRequest,
        connection_id: 1,
        payload: "v=0".to_string(),
    };
    let datagram = rustmine::nethernet::codec::encode_message(0xabc, 1, &signal).unwrap();
    for _ in 0..100 {
        client.send_to(&datagram, handle.addr).await.unwrap();
    }
    tokio::time::sleep(Duration::from_millis(200)).await;

    assert!(
        counters.dropped_count(DropReason::RateLimited) > 0,
        "flooding a connector socket must hit the token bucket"
    );
    assert!(
        counters.signals_forwarded.get() <= 45,
        "burst 40 plus 200 ms refill must keep forwards near the budget"
    );
}
```

- [ ] **Step 2: Run to verify failure**

```bash
cargo test --test connector connector_rate_limits_client_signals_per_source
```

Expected: FAIL — all 100 datagrams are forwarded.

- [ ] **Step 3: Move the limiter**

Create `src/router/rate_limit.rs` with the current `RateLimiter`, `Bucket`, `MAX_BUCKETS`, and the two existing unit tests (`rate_limiter_memory_is_bounded`, `a_discovery_request_is_charged_for_its_fan_out`) moved verbatim. Make `RateLimiter` and its methods `pub(crate)`.

In `src/router/mod.rs`:

```rust
pub(crate) mod rate_limit;
```

In `discovery.rs`, replace the local definitions with `use crate::router::rate_limit::RateLimiter;`.

- [ ] **Step 4: Rate-limit the connector's client path**

In `src/backend/connector.rs`:

```rust
use crate::router::rate_limit::RateLimiter;

/// Sustained client datagrams per second per source IP on a connector socket.
const SIGNAL_RATE_PER_SEC: u32 = 20;
/// Burst allowance for client datagrams.
const SIGNAL_BURST: u32 = 40;
```

In `Actor::run`, before the loop:

```rust
        let mut limiter = RateLimiter::new(SIGNAL_RATE_PER_SEC, SIGNAL_BURST);
```

In the `recv_from` branch, after `let Ok((len, src)) = received else { break };`:

```rust
                    // The backend's own datagrams are answers, not client
                    // traffic; never rate-limit them.
                    if src != self.backend_addr && !limiter.allow(src.ip(), Instant::now()) {
                        self.counters.dropped(DropReason::RateLimited);
                        continue;
                    }
```

- [ ] **Step 5: Run the tests**

```bash
cargo test --lib rate_limit
cargo test --test connector
cargo test --test discovery
```

Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add src/router/rate_limit.rs src/router/mod.rs src/router/discovery.rs src/backend/connector.rs tests/connector.rs
git commit -m "fix(connector): rate-limit client datagrams on backend sockets"
```

---

### Task 10: Never block the discovery loop on a connector channel

**Files:**
- Modify: `src/router/discovery.rs` (`try_send` helper, `advertise`, `forward`)
- Modify: `src/backend/connector.rs` (`#[cfg(test)] test_handle`)
- Test: `src/router/discovery.rs` unit test

**Interfaces:**
- Consumes: `ConnectorHandle` from Task 9's module.
- Produces: `fn try_send(handle: &ConnectorHandle, command: ConnectorCommand, counters: &Counters)`.

- [ ] **Step 1: Write the failing test**

In `src/router/discovery.rs` tests:

```rust
#[tokio::test]
async fn a_full_connector_channel_costs_a_drop_not_a_stall() {
    use crate::backend::connector::{BackendState, ConnectorCommand, test_handle};
    use std::collections::HashMap;
    use std::sync::Arc;
    use tokio::sync::{RwLock, mpsc};

    let counters = Arc::new(Counters::new());
    let (tx, mut rx) = mpsc::channel(1);
    tx.send(ConnectorCommand::Shutdown).await.unwrap();
    let state = Arc::new(RwLock::new(BackendState {
        network_id: Some(1),
        last_response: Some(vec![1, 2, 3]),
        last_seen: Some(Instant::now()),
    }));
    let handle = test_handle("static/a", tx, state);
    let connectors = Arc::new(RwLock::new(HashMap::from([(
        handle.key.clone(),
        handle,
    )])));

    tokio::time::timeout(
        Duration::from_millis(100),
        advertise(
            &connectors,
            Duration::from_secs(1),
            Instant::now(),
            "127.0.0.1:9".parse().unwrap(),
            &counters,
        ),
    )
    .await
    .expect("advertise must not await a full channel");

    assert_eq!(counters.dropped_count(DropReason::SendFailed), 1);
    let _ = rx.recv().await;
}
```

- [ ] **Step 2: Run to verify failure**

```bash
cargo test --lib a_full_connector_channel
```

Expected: FAIL by timeout (the awaited `send` blocks until the test's receiver drains, which it never does) or a compile error for `test_handle`.

- [ ] **Step 3: Implement**

In `src/backend/connector.rs`:

```rust
#[cfg(test)]
pub(crate) fn test_handle(
    key: &str,
    tx: mpsc::Sender<ConnectorCommand>,
    state: Arc<RwLock<BackendState>>,
) -> ConnectorHandle {
    ConnectorHandle {
        key: key.to_string(),
        addr: "127.0.0.1:1".parse().expect("valid test address"),
        tx,
        state,
    }
}
```

In `src/router/discovery.rs`:

```rust
fn try_send(handle: &ConnectorHandle, command: ConnectorCommand, counters: &Counters) {
    if handle.tx.try_send(command).is_err() {
        counters.dropped(DropReason::SendFailed);
    }
}
```

Replace both `handle.tx.send(...).await` call sites (in `advertise` and `forward`) with `try_send(...)`. The connector-shutdown path in `app.rs` keeps its awaited `send`; it runs once during shutdown.

- [ ] **Step 4: Run the tests**

```bash
cargo test --lib a_full_connector_channel
cargo test --test discovery
cargo test --test connector
```

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/router/discovery.rs src/backend/connector.rs
git commit -m "fix(discovery): never block on a connector channel"
```

---

### Task 11: Surface client-id reuse and bound eviction work

**Files:**
- Modify: `src/router/client_table.rs` (`insert` return value, sequence numbers, lazy FIFO)
- Modify: `src/status.rs` (`client_id_conflicts` counter)
- Modify: `src/metrics.rs` (register the counter)
- Modify: `src/backend/connector.rs` (count and log conflicts)
- Modify: `README.md` (metrics table)
- Test: `src/router/client_table.rs` unit tests, `tests/connector.rs`

**Interfaces:**
- Consumes: nothing.
- Produces: `pub fn ClientTable::insert(&self, backend: &str, client_id: u64, addr: SocketAddr, now: Instant) -> bool` (true when an existing id moved to a different address); `Counters::client_id_conflicts: IntCounter`.

- [ ] **Step 1: Write the failing tests**

In `tests/connector.rs`:

```rust
#[test]
fn client_table_reports_an_address_change_and_keeps_the_refreshed_entry() {
    let table = ClientTable::new(Duration::from_secs(5), 2);
    let now = Instant::now();
    let a: std::net::SocketAddr = "127.0.0.1:1000".parse().unwrap();
    let b: std::net::SocketAddr = "127.0.0.1:1001".parse().unwrap();
    let c: std::net::SocketAddr = "127.0.0.1:1002".parse().unwrap();

    assert!(!table.insert("b", 1, a, now));
    assert!(!table.insert("b", 2, b, now));
    assert!(table.insert("b", 1, b, now), "same id, new address");
    assert!(!table.insert("b", 1, b, now), "same id, same address");

    // Refresh id 2, then overflow: the idle entry goes, the refreshed one stays.
    table.insert("b", 2, b, now + Duration::from_millis(1));
    table.insert("b", 3, c, now + Duration::from_millis(2));
    assert_eq!(table.get("b", 2, now + Duration::from_millis(2)), Some(b));
    assert_eq!(table.get("b", 1, now + Duration::from_millis(2)), None);
    assert_eq!(table.len(), 2);
}
```

Add to the existing connector tests:

```rust
#[tokio::test]
async fn a_reused_client_id_is_counted() {
    let backend = FakeBackend::start(1).await;
    let counters = Arc::new(Counters::default());
    let handle = spawn_connector(
        BackendSpec {
            provider: "static".into(),
            id: "dev".into(),
            name: "dev".into(),
            address: backend.addr().to_string(),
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
    .await
    .unwrap();

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if handle.state().read().await.network_id == Some(1) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    let signal = rustmine::nethernet::message::Signal {
        kind: rustmine::nethernet::message::SignalKind::ConnectRequest,
        connection_id: 1,
        payload: "v=0".to_string(),
    };
    let datagram = rustmine::nethernet::codec::encode_message(0xabc, 1, &signal).unwrap();
    for _ in 0..2 {
        let client = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        client.send_to(&datagram, handle.addr).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    assert_eq!(counters.client_id_conflicts.get(), 1);
}
```

- [ ] **Step 2: Run to verify failure**

```bash
cargo test --test connector client_table_reports_an_address_change
cargo test --test connector a_reused_client_id_is_counted
```

Expected: FAIL — `insert` returns `()`, `client_id_conflicts` does not exist, and the second address is not counted.

- [ ] **Step 3: Implement the table**

Add `seq: u64` to `Entry`; add to `ClientTable`:

```rust
    next_seq: u64,
    order: VecDeque<(String, u64, u64)>,
```

Initialise both in `ClientTable::new` (`next_seq: 0`, `order: VecDeque::new()`).

`insert` returns `bool` and follows this order: compute `replaced` from the existing entry; evict while `entries.len() >= capacity` by popping the front of `order` until a token matches its entry's `seq`; increment `next_seq`; insert `Entry { addr, seen: now, seq }`; push the token; compact when `order.len() > capacity.saturating_mul(4).max(64)`.

Compaction keeps only tokens whose entry still has that `seq`:

```rust
fn compact(order: &mut VecDeque<(String, u64, u64)>, entries: &HashMap<(String, u64), Entry>) {
    order.retain(|(backend, id, seq)| {
        entries
            .get(&(backend.clone(), *id))
            .is_some_and(|entry| entry.seq == *seq)
    });
}
```

Keep overwriting on reuse (clients roam), but return `true` so the caller can count it.

- [ ] **Step 4: Add the counter and call sites**

In `src/status.rs`:

```rust
    /// Client ids reused from a different address (possible spoofing).
    pub client_id_conflicts: IntCounter,
```

Create it in `Counters::new` with name `rustmine_client_id_conflicts_total` and description "Client ids reused from a different address."; register it in `src/metrics.rs` beside `network_id_conflicts`.

In both `connector.rs` insert sites:

```rust
                if self.clients.insert(&self.key, sender_id, src, Instant::now()) {
                    self.counters.client_id_conflicts.inc();
                    tracing::debug!(
                        backend = %self.key,
                        client_id = sender_id,
                        "client id reused from a different address"
                    );
                }
```

(`handle_command` uses `client_addr` in place of `src`.)

- [ ] **Step 5: Run the tests**

```bash
cargo test --test connector
cargo test --lib client_table
```

Expected: PASS, including the existing `client_table_expires_and_bounds_entries`.

- [ ] **Step 6: Update the README**

Add `rustmine_client_id_conflicts_total` to the metrics table: counter, no labels, "Client ids reused from a different address."

- [ ] **Step 7: Commit**

```bash
git add src/router/client_table.rs src/status.rs src/metrics.rs src/backend/connector.rs tests/connector.rs README.md
git commit -m "fix(router): surface client id reuse and bound eviction work"
```

---

### Task 12: Return one opaque crypto error and cap datagram size

**Files:**
- Modify: `src/nethernet/crypto.rs` (public error, private detail, size cap, unit tests)
- Test: `tests/crypto.rs`

**Interfaces:**
- Consumes: nothing.
- Produces: `pub struct InvalidDatagram`; `pub const MAX_OPEN_DATAGRAM: usize = 65_507;`; `open(&[u8]) -> Result<Vec<u8>, InvalidDatagram>`.

- [ ] **Step 1: Write the failing tests**

In `tests/crypto.rs`, extend the existing import to `use rustmine::nethernet::crypto::{InvalidDatagram, MAX_OPEN_DATAGRAM, key, open, seal};`, then add:

```rust
#[test]
fn every_open_failure_is_one_opaque_error() {
    let mut tampered = hex::decode(REQUEST_DATAGRAM).unwrap();
    tampered[0] ^= 1;
    assert_eq!(open(&tampered), Err(InvalidDatagram));
    assert_eq!(open(&[0u8; 31]), Err(InvalidDatagram));
}

#[test]
fn an_oversized_datagram_is_rejected() {
    assert_eq!(open(&vec![0u8; MAX_OPEN_DATAGRAM + 1]), Err(InvalidDatagram));
}
```

- [ ] **Step 2: Run to verify failure**

```bash
cargo test --test crypto
```

Expected: compile error — `InvalidDatagram` and `MAX_OPEN_DATAGRAM` do not exist.

- [ ] **Step 3: Implement**

Replace `pub enum CryptoError` with:

```rust
/// A datagram that could not be opened.
///
/// Deliberately opaque: padding and MAC failures are indistinguishable to
/// callers, so embedding this module cannot expose a padding oracle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("datagram could not be opened")]
pub struct InvalidDatagram;

/// Largest datagram `open` accepts, matching the maximum UDP payload.
pub const MAX_OPEN_DATAGRAM: usize = 65_507;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenError {
    TooLarge,
    TooShort,
    BadMac,
    BadPadding,
    BadBlockLength,
}
```

`open` checks `datagram.len() > MAX_OPEN_DATAGRAM` first, delegates to `open_inner`, and maps every error to `InvalidDatagram`. Move the existing checks into `open_inner`, changing `CryptoError::*` to `OpenError::*`; `unpad` returns `Result<Vec<u8>, OpenError>`. Add a doc line to `key()`: "The LAN key is a protocol constant, not a secret; integrity is against corruption, not attackers."

Add unit tests in `crypto.rs`:

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpad_rejects_zero_length_and_oversized_padding() {
        assert!(matches!(unpad(vec![0]), Err(OpenError::BadPadding)));
        assert!(matches!(unpad(vec![0x05, 0x05]), Err(OpenError::BadPadding)));
        assert!(matches!(unpad(vec![1, 2, 3, 4]), Err(OpenError::BadPadding)));
    }

    #[test]
    fn unpad_strips_valid_padding() {
        assert_eq!(unpad(vec![1, 2, 3, 0x01]).unwrap(), vec![1, 2, 3]);
    }
}
```

`codec.rs` keeps `map_err(|_| CodecError::Crypto)`; no change.

- [ ] **Step 4: Run the tests**

```bash
cargo test --test crypto
cargo test --test codec
cargo test --lib crypto
```

Expected: PASS; the fixture round-trip and tamper tests still pass.

- [ ] **Step 5: Commit**

```bash
git add src/nethernet/crypto.rs tests/crypto.rs
git commit -m "fix(crypto): return one opaque error and cap datagram size"
```

---

### Task 13: Run the full gate and open one pull request

**Files:**
- No source changes.

**Interfaces:**
- Consumes: all eleven commits.
- Produces: one PR from `security/sharp-edges` to `main`.

- [ ] **Step 1: Verify the whole suite and the CI equivalents**

```bash
just check
nix flake check --no-build
```

Expected: both exit 0. `just check` covers `fmt`, `clippy -D warnings`, `test`, and `cargo deny`.

- [ ] **Step 2: Confirm the branch contains exactly eleven commits and the dirty file is not staged**

```bash
git status --short
git log --oneline main..HEAD
```

Expected: eleven commits listed; `.devcontainer/devcontainer-lock.json` still shows as modified and unstaged.

- [ ] **Step 3: Push and open the PR**

```bash
git push -u origin security/sharp-edges
gh pr create --base main --head security/sharp-edges \
  --title "fix: close sharp edges in discovery, config, and relay paths" \
  --body-file /tmp/rustmine-sharp-edges-pr.md
```

PR body:

```markdown
## Summary

Closes findings 1–11 from the 2026-11-29 sharp-edges review.

- Discovery is scoped to LAN sources in the listener (`lan_only`, default true),
  counting `non_lan_source`.
- `status_listen`, `advertise_address`, timing bounds, Docker ports/labels, and
  backend address family are validated at startup instead of failing later.
- Connector sockets are rate-limited; a full connector channel can no longer
  stall discovery.
- Client-id reuse is counted; eviction no longer scans the whole table.
- `crypto::open` returns one opaque error and caps input size.

## Breaking changes

- `lan_only` defaults to true; public-source deployments must set it false.
- `docker.labels` entries must be `key=value`.
- `docker.port: 0` is rejected.

## Test plan

- [ ] `just check`
- [ ] `nix flake check --no-build`
- [ ] Two-world lab: `just lab`, confirm both worlds still appear and connect
- [ ] `lan_only: false` restores the old source behaviour (manual check)

## Commits

One commit per finding; see `git log --oneline main..HEAD`.
```

- [ ] **Step 4: Keep the commits**

Merge with "Create a merge commit" or rebase; do not squash, so each fix stays reviewable and revertible.
