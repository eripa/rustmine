# rustmine

A **NetherNet LAN discovery and signaling multiplexer** for Bedrock Dedicated
Server (BDS) 1.26.50 and later.

`rustmine` restores the "one list, many worlds" experience that `manymine`
provided under RakNet. Bedrock clients discover LAN worlds over UDP 7551; a
world replies with an opaque advertisement and no address or port, and the
client then signals to the pong's source address. `rustmine` answers one
discovery request with one pong per configured world, from a dedicated socket
per world, and relays the encrypted SDP offer/answer/candidate datagrams by
network ID.

It is not a game proxy: each world's own BDS still terminates its WebRTC
connection, and gameplay traffic flows directly from the client to that world.
`rustmine` never decrypts, rewrites, or forwards gameplay packets.

## Quick start

```bash
cargo run -- check --config config/rustmine.yaml   # validate and exit
cargo run -- run   --config config/rustmine.yaml   # run the router
```

While running:

- `GET http://127.0.0.1:9101/healthz` — 200 once the discovery socket is bound.
- `GET http://127.0.0.1:9101/readyz` — 200 once every enabled provider has
  reconciled at least once.
- `GET http://127.0.0.1:9101/status` — JSON: version, listen address,
  providers, backends (network ID, reachability, last-seen age), and counters.
  Advertisement fields are not parsed in v1, so `advertisement` is omitted; a
  backend's identity comes from its network ID and address.

The binary takes `--config` or `RUSTMINE_CONFIG` (default
`/etc/rustmine/config.yaml`).

## Configuration

YAML with unknown keys rejected, so typos fail at startup.

| Key | Default | Meaning |
|---|---|---|
| `listen` | `0.0.0.0:7551` | Client-facing NetherNet LAN listener (IPv4 only). |
| `status_listen` | `127.0.0.1:9101` | Status/health HTTP listener. |
| `probe_interval` | `1s` | How often each backend is probed. |
| `unreachable_after` | `3s` | Silence after which a world is unadvertised. |
| `client_ttl` | `5m` | Client routing entry lifetime. |
| `log_format` | `json` | `json` or `pretty`. `RUSTMINE_LOG` sets the filter. |
| `advertise_address` | unset | Source IPv4 for per-backend sockets (multi-homed hosts). |
| `docker.*` | see below | Docker label provider. |
| `static[]` | empty | `{ name, address }` backends. |
| `kubernetes.enabled` | `false` | Rejected with a clear error in v1. |

`docker` settings: `enabled` (false), `socket` (`/var/run/docker.sock`),
`labels` (`rustmine.enable=true`, `manymine.enable=true`), `interval` (`2s`),
`network` (preferred network, unset), `port` (7551), `name_label`
(`rustmine.name`), `port_label` (`rustmine.port`).

## Providers

**Docker (v1).** Running containers carrying any configured enable label.
The address is the container's IP on the preferred network (else the first
network by name) at UDP 7551. `rustmine.port` overrides the port and
`rustmine.name` the display name. Host-network containers are skipped: they
cannot share 7551 with the router.

**Static (v1).** A configured list of `host:port` endpoints. A static entry
must be a distinct listener; pointing one at the router's own address and
port is a startup error.

**Kubernetes (post-v1).** The provider interface exists; enabling it in v1 is
a startup error that names the milestone.

## Docker deployment

```bash
docker run --network host \
  --cap-drop=ALL --security-opt=no-new-privileges \
  --group-add "$(stat -c '%g' /var/run/docker.sock)" \
  -v /var/run/docker.sock:/var/run/docker.sock:ro \
  -v "$PWD/config/rustmine.yaml:/config/rustmine.yaml:ro" \
  rustmine:dev
```

`--network host` is required to receive LAN broadcasts on UDP 7551 and to
reach the worlds' bridge addresses. The image runs as a non-root user, so when
the Docker provider is on it must join the socket's group (`--group-add`, or
`group_add` in Compose); the socket is mounted read-only. No capabilities are
needed.

Each world keeps its own public UDP range for gameplay
(`SERVER_UDP_PORTS=<public-ip>:<public-port>:<local-port>`) and publishes that
UDP port. Do not publish TCP 19132 or UDP 7551 for LAN play.

## NixOS deployment

The flake exposes `packages.<system>.rustmine`, `packages.<system>.default`,
`devShells.<system>.default`, and `nixosModules.default`. The module supplies
its own package, so a host configuration never names one.

Wire the flake input:

```nix
{
  inputs.rustmine.url = "github:eripa/rustmine";

  outputs = { self, nixpkgs, rustmine, ... }: {
    nixosConfigurations.nixos-host = nixpkgs.lib.nixosSystem {
      modules = [
        rustmine.nixosModules.default
        ./hosts/nixos-host.nix
      ];
    };
  };
}
```

Minimal host configuration:

```nix
{ ... }:
{
  services.rustmine = {
    enable = true;
    openFirewall = true;        # UDP 7551 for LAN discovery
    settings = {
      docker.enabled = true;    # discover worlds by label
      static = [ ];
    };
  };

  virtualisation.docker.enable = true;
  virtualisation.oci-containers.backend = "docker";
}
```

A complete nine-world example — world template, per-world `SERVER_UDP_PORTS`,
published UDP ranges, labels — is in
[`docs/nixos-example.nix`](docs/nixos-example.nix).

### Migrating from manymine

- Set `TRANSPORT = "nethernet"`; the RakNet pin exists only to keep manymine
  working and is no longer needed.
- Stop publishing `19132:19132/udp`. Under NetherNet that is signaling, and
  clients reach it through the router.
- Set `SERVER_UDP_PORTS = "<lan-ip>:<public-range>:<local-range>"` and publish
  the same UDP range. Each world needs its own range with at least one port per
  player (`MAX_PLAYERS`).
- Keep `manymine.enable=true` if you like: the Docker provider accepts it as an
  alias for `rustmine.enable=true`.
- Keep worlds on bridge networking. rustmine runs on host networking, must own
  UDP 7551, and reaches each world's bridge address at UDP 7551.
- The image's stock healthcheck speaks RakNet and will report each world
  unhealthy under NetherNet; disable it (`--no-healthcheck`) or replace it with
  a probe of `GET /v1/join`, or Netdata's `docker_container_unhealthy` alarm
  will return nightly.
- The Docker provider needs the Docker Engine API: use the `docker` backend, or
  point `settings.docker.socket` at another Docker-compatible socket.
- Remove the manymine container and its `19132:19132/udp` mapping.

The module renders `settings` to YAML, runs on normal host networking, adds the
service user to the `docker` group when the Docker provider is enabled, orders
after `docker.service`, and applies `NoNewPrivileges`, `ProtectSystem = strict`,
`PrivateTmp`, `PrivateDevices`, restricted address families and namespaces.

> **Nix verification status.** Verified in a `nixos/nix` container:
> `devShells.aarch64-darwin.default` and `devShells.x86_64-linux.default`
> evaluate, `packages.x86_64-linux.default` evaluates, `nix build .#rustmine`
> builds on aarch64-linux, `nixosModules.default` evaluates to a module, and a
> NixOS system combining the module with the nine-world example evaluates — its
> rendered YAML is accepted by `rustmine check`. Not yet verified: entering
> `nix develop` on macOS, and running the systemd unit on a real NixOS host.
> `flake.lock` is committed.

### Development with Nix

No dev container needed:

```bash
nix develop
cargo test
cargo run -- check --config config/rustmine.yaml
cargo run -- run   --config config/rustmine.yaml
```

The shell provides Rust with clippy, rustfmt, rust-analyzer, `just`, the Docker
CLI, `curl`, `jq`, and the build helpers some crates expect. `just lab` also
needs a reachable Docker daemon and `DOCKER_GID` (see the two-world lab).
`nix run .# -- check --config config/rustmine.yaml` runs the packaged binary
without a shell.

## Two-world lab

```bash
./scripts/lab-check.sh
```

Starts `docker-compose.lab.yaml` (two `itzg/minecraft-bedrock-server` worlds on
NetherNet with distinct UDP ranges, plus `rustmine` on host networking), then
polls `/status` until both worlds are reachable, and prints the backend list.
The compose file requires `DOCKER_GID` (the socket's group); the script exports
it, and `docker compose config` needs it too:
`export DOCKER_GID=$(stat -c '%g' /var/run/docker.sock)`.

Recorded run (BDS 1.26.66, Docker-in-Docker, 2026-11-22):

```json
{"version":"0.1.0","listen":"0.0.0.0:7551",
 "providers":[{"name":"static","ok":true,"backends":0},
              {"name":"docker","ok":true,"backends":2}],
 "backends":[
   {"name":"rustmine-v1-world-a-1","provider":"docker","address":"172.18.0.3:7551","network_id":"597596646847865539","reachable":true,"last_seen_ms":13},
   {"name":"rustmine-v1-world-b-1","provider":"docker","address":"172.18.0.2:7551","network_id":"14099055111347343776","reachable":true,"last_seen_ms":13}],
 "counters":{"discovery_requests":0,"responses_sent":0,"signals_forwarded":0,"signals_dropped":0}}
```

One discovery request from a client socket produced two 176-byte pongs from
distinct source ports:

```text
pongs: 2
  ('127.0.0.1', 41644) 176 bytes
  ('127.0.0.1', 47129) 176 bytes
```

## Real-client gate

Two worlds, one router, one real Minecraft client: both worlds appear in
"LAN Games", each joins, and gameplay traffic does not pass through
`rustmine`. The lab script proves discovery and reachability without a client;
this gate needs one.

## Troubleshooting

- **No worlds visible.** Check `/status`: are the providers `ok`? A backend
  with `reachable: false` never answered a probe. Verify the world listens on
  UDP 7551 inside its container and that the router can reach its IP.
- **World visible but the join fails.** Discovery and signaling work; the
  world's ICE candidates are unreachable. Set and publish `SERVER_UDP_PORTS`.
- **Wrong world answers.** Two worlds must not report the same network ID;
  the registry keeps the first and logs the conflict.
- **Port already in use.** The status listener or UDP 7551 is taken; startup
  fails with the address named.

## Protocol note

`rustmine` relays UDP 7551 discovery responses and signaling datagrams
verbatim. It decrypts only enough to read the packet type, sender, and
recipient network IDs, and it constructs only its own discovery requests. SDP
contents, player names, and XUIDs are never logged.
