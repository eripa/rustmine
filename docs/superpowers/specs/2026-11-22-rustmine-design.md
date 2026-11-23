# rustmine — a NetherNet LAN multiplexer

**Status:** draft for approval
**Date:** 2026-11-22
**Supersedes:** an earlier local investigation (not committed). It proposed
pointing LAN clients at a per-world TCP port. NetherNet LAN discovery carries
no port; the client signals to the packet's source address. The surviving idea
is the same, but the multiplexer sits on UDP 7551, not on per-world TCP ports.

## 1. Intent, and why

`manymine` gave every Bedrock world on one host an entry in the client's LAN
list. It worked because RakNet clients ask for a list with an
`unconnected_ping` and manymine answered with one `unconnected_pong` per world,
rewriting each world's private port to its published host port. Bedrock
Dedicated Server (BDS) 1.26.50 moved to NetherNet, which has no such port
field, so that approach broke. Pinning worlds to `TRANSPORT=raknet` is only a
temporary workaround; this project is the standalone replacement.

`rustmine` restores the one-list experience on NetherNet. It is a **LAN
discovery and signaling multiplexer**, not a WebRTC relay: it makes every
configured world discoverable at one address and relays the SDP
offer/answer/candidate messages between client and world. Each world's own
BDS still terminates its WebRTC connection; gameplay traffic goes directly
from the client to that world.

Worlds are found through **pluggable backend providers**: Docker labels (the
manymine model), a static list (local development, any Bedrock host), and
later Kubernetes Services. Providers can run together, so a single router can
serve a mix.

The project is delivered as a Rust binary, a Docker image, and a Nix flake
with a NixOS module.

## 2. Goals

1. One client-facing UDP 7551 endpoint. A player sees every reachable world in
   "LAN Games" and joins it with no manual address entry.
2. NetherNet worlds only (BDS 1.26.50+). No WebRTC, Bedrock packet, or game
   login implementation.
3. Backend providers:
   - Docker: running containers selected by label, reached over their bridge
     IP at UDP 7551.
   - Static: a configured list of `host:port` endpoints.
   - Kubernetes: designed now, implemented after v1.
4. Providers mix in one process.
5. Multiple worlds on one host, each with its own gameplay UDP port range. The
   ports stay invisible to the player; the router multiplexes discovery and
   signaling, not gameplay.
6. No changes to a world's behavior: no SDP rewriting, no packet
   re-encryption, no inspection of gameplay traffic.
7. Runs with only:
   - UDP 7551 (and ephemeral UDP ports it binds),
   - network reachability to backend UDP 7551,
   - read access to `/var/run/docker.sock` when the Docker provider is on.
   No `NET_ADMIN`, no `NET_RAW`, no privileged mode.
8. Docker image and NixOS systemd service are first-class deployment paths.
9. Structured logs, a local status endpoint, and graceful shutdown.

## 3. Non-goals and anti-goals

**Non-goals for v1**

- Terminating WebRTC, showing an in-game menu, or using `TransferPacket`.
- A RakNet frontend. The router does not speak RakNet at all.
- Proxying HTTP `GET /v1/join` / `POST /v1/join/{id}` for manual "Add Server"
  entries. A future frontend can add it.
- Implementing the Kubernetes provider.
- Authentication, admission control, allowlists, player tracking, or chat.
- TLS, STUN, TURN, NAT traversal, or candidate rewriting.
- Editing BDS configuration or world data.
- Migration of an existing manymine/RakNet deployment, or changes to any
  external deployment repository. The tool is proven standalone; operators
  migrate on their own.
- Persistent state. Everything is rebuilt from probes and container state.

**Anti-goals** (technically works, but is a failure)

- A router whose failure takes gameplay down. If rustmine dies, already
  connected clients must keep playing; only new discovery and new connections
  stop.
- A router that becomes a gameplay bottleneck or adds latency to game traffic.
- A router that requires users to re-enter nine server addresses.
- A router that hides a world's real metadata, name, or player count.
- A router that requires publishing each world's signaling TCP port.

## 4. Constraints and validated facts

1. **Discovery and signaling are UDP 7551, IPv4.** The client broadcasts a
   discovery request and expects unicast replies to the source port of its
   socket. The router must be on the LAN (Docker host network, or systemd's
   normal host networking) to see the broadcast.
2. **The client learns the signaling address from the pong's source.** In
   `node-nethernet`, every `discovery_response` stores `rinfo` under the
   sender's network ID, and all later signaling goes to that `rinfo`. A router
   that answers a pong must be able to receive on the same local port it sent
   from.
3. **The packet format and crypto are known and static.** LAN packets are
   AES-256-ECB encrypted with a key derived from a constant, with an
   HMAC-SHA256 prefix. See §7.
4. **Discovery responses carry an opaque advertisement.** The first byte is the
   advertisement layout version (v4 or v7 are known). It contains no address or
   port. The router never needs to interpret it to relay it.
5. **Gameplay is direct.** The SDP answer forwarded from a world contains that
   world's ICE candidates. For a bridge-networked world, the operator must set
   `SERVER_UDP_PORTS=<public-ip>:<public-port>:<local-port>` and publish that
   UDP port so the candidates are reachable. rustmine cannot repair an
   unreachable candidate.
6. **A world's signaling listener is its LAN listener on 7551.** A backend is
   addressed as `<backend-ip>:7551`; no published host port is involved.
7. **A host-network world conflicts with the router on 7551.** v1 recommends
   bridge networking for worlds. A world bound to the host's 7551 cannot
   coexist with rustmine on the same host. The Docker provider warns and skips
   containers without a bridge IP.
8. **The LAN crypto is integrity, not authentication.** Anyone on the LAN can
   mint valid packets. This is the NetherNet LAN trust model; rustmine inherits
   it and adds rate limits, not admission control.

## 5. Approaches considered

| Option | What it is | Trade-off | Verdict |
|---|---|---|---|
| **A. 7551 discovery + signaling relay** | Router answers LAN discovery with each world's cached advertisement, then relays encrypted signaling packets by network ID. Worlds keep their WebRTC. | Must implement one small binary protocol and relay state; gameplay path untouched. | **Chosen.** |
| **B. Per-world endpoints only** | Publish one address per world and tell players to add them manually. | No portal; nine manual entries; no discovery. | Rejected; does not meet the intent. |
| **C. HTTP signaling proxy per world** | One router listener per world proxies `/v1/join`. | Players still need per-world addresses; little over B; LAN list not restored. | Rejected for v1. |
| **D. WebRTC lobby** | Terminate WebRTC, present a menu, transfer players. | Needs WebRTC, SDP identity signing, Bedrock framing; months of protocol work. | Rejected for v1. |

**Why A is still a multiplexer.** All worlds share one client-facing
`<router-ip>:7551` discovery endpoint. One discovery request produces one pong
per world; each pong carries that world's 64-bit network ID. The client sends
its offer to the pong's source, which is the router; the router reads the
destination network ID and forwards the offer to the matching world. The
answer and later candidates come back through the same path. Gameplay then
goes directly to each world's own UDP range. Per-world ports exist, but the
player never sees or types them.

## 6. System overview

```mermaid
flowchart LR
  C[Minecraft client<br/>UDP ephemeral port] -->|discovery request<br/>broadcast :7551| R[rustmine<br/>UDP 7551 + per-backend sockets]
  R -->|cached discovery_response<br/>one per world| C
  C -->|CONNECTREQUEST / CANDIDATEADD<br/>to pong source| R
  R -->|verbatim signaling<br/>UDP :7551| W1[World A BDS]
  R -->|verbatim signaling<br/>UDP :7551| W2[World B BDS]
  W1 -->|CONNECTRESPONSE / CANDIDATEADD| R
  W2 -->|CONNECTRESPONSE / CANDIDATEADD| R
  R -->|verbatim signaling| C
  C ==>|WebRTC / DTLS / SCTP<br/>direct, world's UDP range| W1
  C ==>|WebRTC / DTLS / SCTP<br/>direct, world's UDP range| W2
  D[Docker labels] --> P[Provider registry]
  S[Static list] --> P
  K[Kubernetes, later] -.-> P
  P --> R
```

The router has three moving parts:

1. **Backend providers** reconcile external state into a list of backend
   addresses.
2. **A prober** polls each backend's UDP 7551 with a discovery request and
   caches the response.
3. **A relay** answers client discovery from the cache and forwards signaling
   between clients and backends by network ID.

## 7. NetherNet LAN wire protocol

This is what the router implements. Reference implementation:
`PrismarineJS/node-nethernet`, especially `src/signalling/lan.js`,
`src/signalling/messages.js`, `src/crypto.js`, `src/datatypes/protocol.json`,
`src/client.js`, and `src/server.js`.

### 7.1 Datagram

```text
+----------------+------------------------------------------+
| HMAC-SHA256    | AES-256-ECB(plaintext)                   |
| 32 bytes       | PKCS#7 padded                            |
+----------------+------------------------------------------+
```

- AES key = `SHA-256(LE64(0xdeadbeef))`; the constant is written as a
  little-endian 8-byte buffer before hashing.
- HMAC key = the same 32-byte value; HMAC is over the **plaintext**.
- Node's cipher uses default PKCS#7 padding. Decrypt must verify the HMAC
  before parsing.
- All integers are little-endian.

### 7.2 Plaintext

```text
lu16  length          length of the remaining inner packet
lu16  type            0 = discovery_request
                      1 = discovery_response
                      2 = discovery_message
lu64  sender_id
u8[8] reserved        zeros
-- type 0 ends here --
-- type 1: --
lu32  data_len
u8[]  data            ASCII hex of the advertisement bytes
-- type 2: --
lu64  recipient_id
lu32  data_len
u8[]  data            UTF-8: "<TYPE> <connectionId> <payload>"
```

- `TYPE` is one of `CONNECTREQUEST`, `CONNECTRESPONSE`, `CANDIDATEADD`,
  `CONNECTERROR`.
- `connectionId` is an unsigned decimal 64-bit integer chosen by the client.
- The payload is the SDP for request/response, a candidate line for
  `CANDIDATEADD`, and an error code string for `CONNECTERROR`.
- The advertisement inside `discovery_response` is opaque to the router. v7
  begins with `0x07`; v4 begins with `0x04`.
- Retail hosts can undercount the length of an inline-candidate
  `CONNECTRESPONSE`. **The router forwards decrypted-then-verified datagrams
  verbatim and never re-encodes a forwarded message**, which sidesteps that
  quirk. It only constructs its own discovery requests.

### 7.3 Behavior

- A client sends `discovery_request` every 2 seconds to
  `255.255.255.255:7551` from an ephemeral port. It accepts responses from any
  source and keys them by `sender_id`.
- A world replies `discovery_response` to the request's source address, with
  `sender_id` = its network ID and `data` = hex(advertisement).
- A client starts an offer, then sends `discovery_message` with
  `recipient_id` = the world's network ID and `data = "CONNECTREQUEST <id> <sdp>"`.
- A world answers with `discovery_message` whose `recipient_id` is the
  client's network ID and whose `sender_id` is the world's network ID.
- ICE candidates follow in both directions as `CANDIDATEADD`.
- A world may send `CONNECTERROR` with an error code.
- Worlds and clients ignore packets whose `recipient_id` is not theirs.

The router therefore needs to decrypt only enough to learn `type`, `sender_id`,
`recipient_id`, and `connectionId` for routing and status. It needs to
**construct** only `discovery_request` packets. It needs to **forward raw
datagrams** for discovery responses and all signaling messages.

## 8. Components

### 8.1 Binary, config, CLI

One Rust crate with a library and a binary, so router logic is testable
in-process.

Config is YAML, loaded from `--config` or `RUSTMINE_CONFIG` (default
`/etc/rustmine/config.yaml`). Environment variables override scalar settings.
Unknown keys are errors, so typos fail at startup.

```yaml
listen: "0.0.0.0:7551"
status_listen: "127.0.0.1:9101"
probe_interval: "1s"
unreachable_after: "3s"
client_ttl: "5m"
log_format: json           # or "pretty"

docker:
  enabled: true
  socket: /var/run/docker.sock
  labels:
    - rustmine.enable=true
    - manymine.enable=true
  interval: "2s"
  network: minecraft       # preferred Docker network; optional
  port: 7551
  name_label: rustmine.name
  port_label: rustmine.port

# A static backend is a distinct UDP 7551 listener, never this router.
# This example is a bridge-networked BDS; see §9.1.
static:
  - name: dev-world
    address: "172.18.0.4:7551"

# Accepted but rejected with a clear error in v1.
kubernetes:
  enabled: false
```

CLI:

- `rustmine` / `rustmine run` — run the router.
- `rustmine check --config <path>` — parse and validate, exit non-zero on error.
- `rustmine healthcheck --url http://127.0.0.1:9101/healthz` — for container
  health checks.
- `rustmine show-backends` — one-shot provider reconcile and print the result
  (Docker/static only), for debugging.

Calls made here: YAML via `serde_yaml_ng` (a maintained serde fork), `clap`
derive, `tokio`, `tracing`, `serde`, `bollard`, `aes` + `hmac` + `sha2` (no
OpenSSL), and a small `axum` status server. Package name and binary name:
`rustmine`.

### 8.2 Backend model and provider interface

```rust
pub struct BackendSpec {
    pub provider: String,   // "docker", "static", "kubernetes"
    pub id: String,         // stable within provider
    pub name: String,       // display/debug name
    pub address: String     // "host:port" for UDP 7551; resolved at probe time
}
```

```rust
#[async_trait]
pub trait BackendProvider: Send + Sync {
    fn name(&self) -> &'static str;
    async fn reconcile(&mut self) -> anyhow::Result<Vec<BackendSpec>>;
}
```

A supervisor calls each provider on its own interval. Reconciliation is
replace-all: the union of returned specs is the desired set. Provider failures
are isolated; the last good set from that provider is kept, and the failure is
logged and counted. The registry:

- keys backends by `(provider, id)`;
- warns and keeps the first when two specs resolve to the same address;
- warns and keeps the first when two backends report the same network ID;
- removes a backend (and closes its socket) when it disappears from every
  provider.

**Docker provider (v1).**

- `bollard` over the Unix socket, read-only mount.
- List running containers whose labels include any configured enable label.
  Default labels are `rustmine.enable=true` and `manymine.enable=true`, so the
  existing worlds migrate by changing nothing.
- Address = the container's first non-empty network IP from the preferred
  network, else the first network in sorted name order, plus port from
  `rustmine.port` (default 7551). The port is the container's **listening**
  port, not a published host port.
- Name from `rustmine.name`, else the container name with the leading `/`
  removed.
- Containers with no bridge IP (host network, no network) are skipped with a
  warning; they cannot coexist with the router on 7551 anyway.
- Poll every `docker.interval`. Label/container add/remove is picked up without
  a restart.

**Static provider (v1).**

- The `[[static]]` list. Addresses may be hostnames; resolve at probe time.
- Each entry is another NetherNet listener, never the router's own `listen`
  socket. Startup validation rejects a static entry that is local to the
  router with the same port (the router would probe itself). The usual
  local-dev topology is a BDS in a bridge container (`172.x.y.z:7551`); a
  host-network BDS cannot share 7551 with the router.
- No polling needed; re-read on SIGHUP.

**Kubernetes provider (post-v1).**

- `kube-rs`, label selector, list Services (and later EndpointSlices) whose
  annotated NetherNet port maps to the world's UDP 7551.
- Backend address is the Service `ClusterIP:port`, or endpoint pod IP when the
  service is headless.
- The trait and config shape are fixed now; the implementation is a later
  milestone. Enabling it in v1 is a startup error that names the milestone.

### 8.3 Prober and backend state

Each backend gets a **dedicated UDP socket** bound to `0.0.0.0:0`. This socket
is used for:

- probing the backend (`discovery_request` to `address:7551`);
- sending that backend's cached `discovery_response` to clients;
- receiving that backend's signaling responses;
- forwarding client signaling to that backend.

State:

```rust
struct BackendState {
    spec: BackendSpec,
    socket: Arc<UdpSocket>,
    network_id: Option<u64>,
    last_response: Option<Vec<u8>>, // raw, verified datagram
    advertisement: Option<Advertisement>, // best-effort status fields
    last_seen: Instant,
    reachable: bool,
}
```

- Probe every `probe_interval` (default 1 s). Any valid response updates
  `last_response`, `network_id`, `last_seen`, and marks the backend reachable.
- Mark unreachable after `unreachable_after` (default 3 s) without a response.
- Advertise only reachable backends with a cached response.
- On removal, stop the probe task and close the socket.
- `advertise_address` (optional) is the router's LAN IPv4 address to bind
  per-backend sockets to, so pongs and relayed packets leave from a
  predictable source on a multi-homed host. Unset means `0.0.0.0` and kernel
  source selection; the expected single-homed host needs nothing.
- Probe mode is unicast by default. If the M3 lab shows BDS ignores unicast
  discovery from another container, the Docker provider learns the network's
  directed broadcast address via inspect (or a config override) and probes by
  broadcast, mapping responses back by source IP. This is a v1 contingency,
  built only if the gate fails.
- `advertisement` parsing is best-effort for `/status` (name, game version,
  protocol, players). An unknown layout is still advertised; the status shows
  the layout version and the provider name.

### 8.4 Discovery responder

One socket bound to `listen` (default `0.0.0.0:7551`), IPv4.

1. Receive a datagram. If it is not a valid `discovery_request`, drop it
   (counted, debug-logged).
2. For each reachable backend with a cached response, send that cached
   `discovery_response` **verbatim** to the requester's source address, from
   that backend's dedicated socket.
3. The client sees N pongs from the router's IP, one per backend's ephemeral
   port, each carrying the backend's network ID and advertisement.
4. Subsequent signaling for that world arrives on the same dedicated socket,
   so the backend is known without parsing the network ID.

**Fallback for clients that always signal to 7551.** The 7551 socket also
accepts `discovery_message`. It parses `recipient_id`, looks up the backend by
network ID, forwards the datagram to that backend from the 7551 socket, and
relays the backend's replies back on 7551. This costs one network-ID lookup
and is enabled unconditionally.

**Reply-source assumption.** The primary design assumes the client uses the
pong's source port as the signaling address and accepts several pongs from one
IP with distinct network IDs, as `node-nethernet` does. The explicit milestone
gate is a real Minecraft client seeing two worlds from one router. If the client
insists on port 7551, the fallback above already covers it. Per-backend IP
aliases are not v1 scope; if the real-client gate disproves the assumption, the
project re-plans before building on it.

**Limits.** One pong per backend per request; a per-source token bucket
(default 20 requests/second); a maximum of 64 KiB per datagram; backends whose
cached response is older than `unreachable_after` are skipped.

### 8.5 Signaling relay

No connection table, no SDP parsing, no rewriting. Routing is by the network IDs
already in the packet.

**Client → backend.**

1. A `discovery_message` arrives on a backend's dedicated socket (or on 7551,
   see fallback).
2. Decrypt and verify; read `sender_id` (client), `recipient_id` (backend),
   `connectionId`, and `type`.
3. If `recipient_id` is not this backend's network ID, drop (counted).
4. Forward the **original datagram** to `backend.address` from the same
   socket.
5. Upsert `clients[(backend_id, sender_id)] = (source_addr, now)`.

**Backend → client.**

1. A `discovery_message` arrives on the backend's socket.
2. Decrypt and verify; read `recipient_id` (client).
3. Look up `clients[(backend_id, recipient_id)]`. If absent, drop (counted) —
   the client is unknown or expired.
4. Forward the original datagram to the client's address from the same socket.
5. Refresh the client entry.

**Why verbatim forwarding.** It preserves the sender's crypto and length
quirks, cannot corrupt an SDP, and keeps the router indifferent to protocol
details. The only re-encoding in the system is the router's own discovery
requests.

**Client table.** Bounded (default 4096 entries), LRU-evicted, TTL
`client_ttl` (default 5 minutes), refreshed on every client packet. Cleanup
runs every 30 s.

**Rate limits.** Per source IP and per client network ID:
- signaling: 100 packets/second, burst 200;
- drops are counted and debug-logged, with a once-per-second summary per
  source.

**No state on the game path.** If the router restarts mid-game, the WebRTC
connection survives. A new connection requires a new discovery cycle.

### 8.6 Observability

- `tracing` logs with `backend`, `network_id`, `client_id`, `connection_id`,
  `type`, and `bytes` fields. JSON by default in containers; pretty on a TTY.
- Status server on `status_listen` (default loopback 9101):
  - `GET /healthz` — 200 once the discovery socket is bound.
  - `GET /readyz` — 200 once every enabled provider has reconciled at least
    once.
  - `GET /status` — JSON:
    ```json
    {
      "version": "0.1.0",
      "listen": "0.0.0.0:7551",
      "providers": [{"name": "docker", "ok": true, "backends": 9}],
      "backends": [
        {
          "name": "world-a",
          "provider": "docker",
          "address": "172.18.0.4:7551",
          "network_id": "1234567890123456789",
          "reachable": true,
          "last_seen_ms": 240,
          "advertisement": {"layout": 7, "name": "World A"}
        }
      ],
      "counters": {
        "discovery_requests": 42,
        "responses_sent": 378,
        "signals_forwarded": 120,
        "signals_dropped": 2
      }
    }
    ```
- No player names, XUIDs, or SDP contents in logs or status. SDP is never
  logged at any level by default.

### 8.7 Shutdown and reload

- `SIGTERM`/`SIGINT`: stop providers and probes, stop accepting datagrams,
  close sockets, exit 0. In-flight game traffic is unaffected.
- `SIGHUP` (optional, if cheap): re-read static backends and log filter.
  Docker state is already polled. If not implemented in M1, the module
  documents restart-to-apply.

## 9. Deployment

### 9.1 Docker

- `--network host`: required to receive LAN broadcasts on 7551.
- Mount `/var/run/docker.sock:/var/run/docker.sock:ro` only when the Docker
  provider is on.
- `cap_drop: [ALL]`, `security_opt: [no-new-privileges:true]`, no privileged
  mode.
- Publish nothing; host networking exposes 7551 and the status port directly.
  Bind the status port to loopback in the config.
- `restart: unless-stopped`.

Example compose (two worlds, both NetherNet):

```yaml
services:
  rustmine:
    image: ghcr.io/<owner>/rustmine:latest
    network_mode: host
    volumes:
      - /var/run/docker.sock:/var/run/docker.sock:ro
      - ./rustmine.yaml:/config/rustmine.yaml:ro
    restart: unless-stopped

  world-a:
    image: itzg/minecraft-bedrock-server:2026.11.1
    environment:
      EULA: "TRUE"
      TRANSPORT: nethernet
      SERVER_NAME: "World A"
      SERVER_UDP_PORTS: "203.0.113.10:19489:19489"
    ports: ["19489:19489/udp"]
    labels: ["rustmine.enable=true"]
    networks: [minecraft]

  world-b:
    image: itzg/minecraft-bedrock-server:2026.11.1
    environment:
      EULA: "TRUE"
      TRANSPORT: nethernet
      SERVER_NAME: "World B"
      SERVER_UDP_PORTS: "203.0.113.10:19500:19500"
    ports: ["19500:19500/udp"]
    labels: ["rustmine.enable=true"]
    networks: [minecraft]

networks:
  minecraft:
```

Notes:

- Each world needs its **own** public UDP range. That is the per-world port
  separation; it is not client-facing configuration.
- Do **not** publish TCP 19132 or UDP 7551 for LAN play.
- The public IP in `SERVER_UDP_PORTS` is the address clients reach.
- `ALLOW_LIST` and auth settings are the operator's existing concern.
- If a world runs on host networking, it cannot bind 7551 alongside rustmine.
  Use bridge networking, or a dedicated IP.

### 9.2 NixOS

The flake exposes:

- `packages.<system>.rustmine`
- `packages.<system>.default` = rustmine
- `nixosModules.default`
- `devShells.<system>.default` with Rust, `cargo`, `rustfmt`, `clippy`, `just`

Module options (draft):

```nix
services.rustmine = {
  enable = true;
  package = inputs.rustmine.packages.${pkgs.system}.rustmine;
  user = "rustmine";
  group = "rustmine";
  supplementaryGroups = [ "docker" ];
  openFirewall = true;
  settings = {
    listen = "0.0.0.0:7551";
    status_listen = "127.0.0.1:9101";
    docker.enabled = true;
    static = [ { name = "dev"; address = "172.18.0.4:7551"; } ];
  };
};
```

The module renders `settings` to YAML with `pkgs.formats.yaml`, runs
`rustmine run --config <generated>`, uses host networking (systemd default),
orders after `docker.service` when the Docker provider is enabled, and adds
UDP 7551 to the firewall when `openFirewall` is true. Hardening: `NoNewPrivileges`,
`ProtectSystem = "strict"`, `PrivateTmp`, `PrivateDevices`,
`RestrictAddressFamilies = [ "AF_INET" "AF_INET6" "AF_UNIX" ]`,
`RestrictNamespaces`, `SystemCallArchitectures = "native"`.

The flake build is `rustPlatform.buildRustPackage` with `Cargo.lock`; no
OpenSSL in the dependency tree, so the Nix build is self-contained.

Flake outputs are checked for `x86_64-linux` and `aarch64-linux`; the package
also builds on `aarch64-darwin` for development if the Docker feature is
optional at compile time. v1 may restrict `systems` to Linux.

### 9.3 Image

- Multi-stage build, `--locked`, release profile with LTO.
- Runtime `gcr.io/distroless/cc-debian12:nonroot`.
- `EXPOSE 7551/udp` and `9101/tcp`.
- Entrypoint reads `/config/rustmine.yaml` by default.
- Multi-arch manifest for `linux/amd64` and `linux/arm64`.
- Health check uses `rustmine healthcheck` (no shell or curl in the image).

## 10. Testing

**Codec and crypto (unit, golden).**

- AES + HMAC + length + type + sender/recipient round trips.
- Fixtures from `node-nethernet` and captured BDS traffic:
  - a v7 advertisement (known hex:
    `0712707269736d6172696e652d6861726e657373a22207312e32362e35310d426564726f636b206c6576656c00140000000001103161633565343831393932633235613008`);
  - full encrypted discovery request/response/message datagrams produced with
    the Node library;
  - a `CONNECTRESPONSE` with inline candidates, to prove verbatim forwarding.
- Malformed: short packet, bad HMAC, bad padding, truncated length, oversized
  data, unknown type.

**Router (in-process, no Docker).**

- A fake backend: a Rust UDP server that speaks the LAN protocol, configurable
  advertisement, network ID, response delay, and answer/candidate behavior.
- A fake client that broadcasts a discovery request, collects pongs, and
  performs an offer/answer via the router.
- Assert: one pong per backend; multiple pongs from one request; source ports
  differ per backend; signaling reaches the right backend; responses return to
  the right client; unknown/expired clients dropped; the 7551 fallback works;
  rate limits apply; backend removal hides the world.

**Providers.**

- A pure mapping function from a Docker inspect JSON fixture to
  `BackendSpec`; label aliases; preferred network; host-network skip; port
  label override.
- Static parsing and hostname resolution.
- Registry merge/dedupe behavior.

**Integration lab (manual/CI with Docker).**

- Two BDS worlds on NetherNet with distinct UDP ranges, plus rustmine.
- A Node harness using `nethernet`/`bedrock-protocol` (offline auth) to
  discover both, join each, and exchange a packet.
- One real Minecraft client check: both worlds appear in LAN Games, each
  joins, and movement works.

**Packaging.**

- `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test`.
- `docker build`.
- `nix build .#`, `nix flake check`.
- CI runs the Rust checks on every push; image and Nix jobs run on tags or
  when the toolchain is available.

**Environments.** The dev container is being given Docker-in-Docker, so the
BDS lab, `docker build`, and the two-world gate run there. Nix support comes
later; until then the flake is delivered and `nix build` / `nix flake check`
are documented but deferred. `cargo test`, the fake-backend suite, and
hand-generated codec fixtures need only Rust.

**The gate before calling it done:** two worlds, one router, one client,
both visible and joinable, and gameplay traffic not flowing through rustmine.

## 11. Milestones

| # | Deliverable | Verification |
|---|---|---|
| M1 | Crate skeleton, config, CLI, logging, status server, graceful shutdown | `cargo test`, `rustmine check` |
| M2 | LAN codec + crypto, golden fixtures | unit tests against Node-generated datagrams |
| M3 | Static provider, prober, discovery responder | one real BDS, one LAN client sees it; two fake backends see both |
| M4 | Signaling relay (per-backend sockets + 7551 fallback) | fake client joins fake backend; real client joins real BDS |
| M5 | Docker provider | multi-world host test; labels and removal |
| M6 | Docker image, flake + NixOS module, README | `docker build` in DinD; `nix build` and module evaluation when Nix is added |
| M7 | Two-world lab gate in DinD; k8s provider design review. No migration. | real client can join each world; gameplay bypasses router |

## 12. Decisions made here

These are calls made in the design; overrule any of them.

1. **Relay, don't terminate.** No WebRTC, no SDP rewriting, no Bedrock packets.
2. **Per-backend UDP sockets.** Pongs and signaling use a socket per backend,
   so the backend is known from the receiving socket. The 7551 socket also
   accepts signaling and routes by network ID as a fallback.
3. **Proactive probing and cached advertisements.** Client discovery is
   answered from cache; no per-client fan-out to backends.
4. **Verbatim forwarding.** Forward the received datagram unchanged; only
   construct our own discovery requests.
5. **Provider labels.** `rustmine.enable=true` is primary; `manymine.enable=true`
   is accepted as a compatibility alias. Neither implies migration work.
6. **IPv4 only.** The client's LAN discovery is `udp4`; no IPv6 listener in v1.
7. **No Prometheus in v1.** `/status` JSON and counters first; a registry can
   be added later. Implemented in 2026-11-23-metrics-design.md.
8. **No HTTP "Add Server" proxy in v1.**
9. **Kubernetes is a designed seam, not v1 code.**
10. **Worlds are bridge-networked; the router is on host networking.**
11. **Single-homed by default, with optional `advertise_address`** for
    multi-homed hosts.
12. **Static backends are distinct listeners.** A static entry pointing at the
    router's own 7551 is a configuration error, not a loopback dev mode.
13. **Broadcast probing is a contingency.** It is added only if the M3 lab
    proves unicast discovery is ignored; the Docker provider can derive the
    directed broadcast address.
14. **NixOS service identity.** Dedicated `rustmine` user/group, `docker`
    supplementary group when the Docker provider is on; configurable.
15. **Display names.** Each world's advertised name unchanged (no
    router/provider prefix).
16. **Verification in the dev container.** Docker-in-Docker is the lab and
    image-build environment; Nix verification waits for Nix support.
17. **Retail-client assumption.** Assume a client accepts several pongs from
    one IP with distinct network IDs. Build the single-IP topology; revisit
    only if the real-client gate disproves it. No IP-alias implementation in
    v1.
18. **Migration is out of scope.** The router is proven standalone; no changes
    to any external deployment repository and no cutover/rollback workstream.

## 13. Risks and mitigations

| Risk | Impact | Mitigation |
|---|---|---|
| A real client dedupes pongs from one IP or insists on source port 7551 | Only one world visible, or signaling misrouted | M3 gate; 7551 network-ID routing fallback; if dedupe is real, re-plan before alias work |
| BDS does not answer unicast discovery from another container | Worlds never advertised | M3 lab check on the pinned image; if not, forward the client's broadcast into the Docker network (needs multicast/broadcast relay) |
| Worlds advertise unreachable ICE candidates | Worlds visible but unjoinable | Deployment validation in `/status` (advertisement has no address; check `SERVER_UDP_PORTS` docs and a lab join); future candidate inspection is out of scope |
| Rapid BDS restart leaves the world deaf (ithub itzg issue #709) | World flapping | Reachability state and `unreachable_after`; do not advertise a world without a recent response |
| Docker socket compromise | Host compromise | Read-only mount, no privileges, provider only performs GET/list/inspect |
| LAN attacker spoofs signaling | Traffic disruption | LAN trust model; rate limits; bounded client table; no secrets |
| Router restart | Existing games survive; new joins fail briefly | Stateless relay; no gameplay path; restart is cheap |
| Two backends report the same network ID | Wrong routing | Detect, log, keep the first, expose in `/status` |

## 14. Resolved questions

All three builder-check questions were answered on 2026-11-22:

1. **Verification environment.** Docker-in-Docker is being added to the dev
   container; the lab, image build, and two-world gate run there. Nix support
   is not present yet; flake verification is deferred until it is.
2. **Retail-client deduplication.** Assume the client accepts multiple pongs
   from one IP with distinct network IDs. Per-backend IP aliases are not v1
   scope; revisit only if the real-client gate disproves the assumption.
3. **Migration.** Not in scope. This is a clean, standalone implementation; no
   external deployment repository changes, cutover, or rollback.

## 15. References

- manymine: `https://github.com/dmreiland/manymine/` (`index.js`,
  `source/observer.js`, `source/connector.js`).
- NetherNet LAN codec, crypto, and signalling:
  `https://github.com/PrismarineJS/node-nethernet` (`src/signalling/lan.js`,
  `src/signalling/messages.js`, `src/crypto.js`,
  `src/datatypes/protocol.json`, `src/client.js`, `src/server.js`).
- NetherNet advertisement layouts:
  `https://github.com/PrismarineJS/bedrock-protocol/blob/master/docs/nethernet-advertisements.md`
  and `src/nethernet/advertisement.json`.
- NetherNet HTTP signaling guide:
  `https://mojang.github.io/bedrock-protocol-docs/guides/nether-net-onboarding-guide/`.
- itzg image README (NetherNet, `SERVER_UDP_PORTS`):
  `https://github.com/itzg/docker-minecraft-bedrock-server`.
- Rapid-restart bug: itzg issue #709.
