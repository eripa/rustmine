# How rustmine works

`rustmine` is a NetherNet LAN discovery and signaling multiplexer for Bedrock
Dedicated Server (BDS) 1.26.50 and later. This page explains what it does and
why it is built this way. For exact keys and commands see the
[reference](reference.md); for installation see the [README](../README.md).

## The problem it solves

`rustmine` restores what [`manymine`](https://github.com/dmreiland/manymine)
provided under RakNet. A Bedrock client discovers LAN worlds by broadcasting a
discovery request on UDP 7551. A world answers with an opaque advertisement
that carries no address or port; the client then signals to the source address
and port of that reply.

One world answering is enough for a LAN list. Putting several worlds in that
list means one discovery request has to produce one reply per world, each from
a different source port, because the client picks a world by the port its pong
came from. The router cannot hand out one shared advertisement either: the
advertisement is opaque, and the client never learns a signaling address from
it.

## Discovery and signaling

The diagram shows two worlds; every configured world follows the same path.

```mermaid
sequenceDiagram
    autonumber
    participant C as Game client
    participant R as rustmine
    participant A as World A (BDS)
    participant B as World B (BDS)

    Note over R,B: every probe_interval, over a socket per world
    R->>A: discovery request (UDP 7551)
    A-->>R: advertisement, cached
    R->>B: discovery request
    B-->>R: advertisement, cached

    C->>R: discovery request, broadcast UDP 7551
    R-->>C: A's cached pong, from A's socket
    R-->>C: B's cached pong, from B's socket

    C->>R: SDP offer to A's pong source port
    R->>A: relayed verbatim
    A-->>R: SDP answer and candidates
    R-->>C: relayed verbatim

    C->>A: WebRTC connects to A directly, using that answer
    Note over C,A: gameplay now flows from client to world,<br/>and rustmine is not on that path
```

In order:

1. On every `probe_interval`, the router sends a discovery request to each
   world over that world's own socket and caches the advertisement. A world
   that stays silent past `unreachable_after` is no longer advertised.
2. When a client broadcasts a discovery request, the router answers from every
   world's socket with that world's cached advertisement.
3. The client sends its SDP offer to the source port of the pong for the world
   it picked. The router matches that socket to its world and relays the
   datagram verbatim.
4. The world replies with an SDP answer and ICE candidates, which the router
   relays back the same way.
5. The client's WebRTC connection then goes directly to the world.

The client learns where to signal from the pong's source port, not from the
advertisement, which is why the router needs one socket per world.

## What rustmine decrypts and relays

`rustmine` relays UDP 7551 discovery responses and signaling datagrams
verbatim. It decrypts only enough to read the packet type, sender, and
recipient network IDs, and it constructs only its own discovery requests. A
signaling payload it cannot interpret — a world answering a rejected offer
sends an empty one — is still relayed by recipient ID. SDP contents, player
names, and XUIDs are never logged.

## Providers

A provider is a source of backends. `rustmine` reconciles each configured
provider on its own interval and probes every backend it reports, so a world is
only advertised while it is both listed and answering.

### Docker

The Docker provider asks the Docker Engine API for running containers that
carry any configured enable label. The backend address is the container's IP on
the preferred network (else the first network by name that has one) at UDP
7551; the `rustmine.port` label overrides the port and `rustmine.name` the
display name. Host-network containers are skipped, because they cannot bind
7551 alongside the router.

### Why `published_ports` exists

A NetherNet signaling request carries an SDP offer of about 1.8 KB, so it
arrives as IP fragments. Some container runtimes route container addresses from
the host but drop fragments on that path. OrbStack on macOS does exactly this:
its direct-IP path loses the offer while its port forwarding carries it. A
probe is small enough to pass either way, so discovery and reachability look
healthy and only the join fails.

With `published_ports: true` the provider uses `127.0.0.1` and the host port
the container publishes for `port`/udp instead of the container address;
containers that publish nothing keep their container address. The address is
then the host's, so the router must share the host's network namespace: a
process on the host, or host networking in a container.

### Static

A static backend is a configured `host:port` endpoint, for worlds the Docker
provider cannot see. It must be a distinct UDP 7551 listener: pointing one at
the router's own address and port is rejected at startup.

### Kubernetes

The provider interface exists, but the Kubernetes provider is post-v1;
enabling it is a startup error that names the milestone.

## Observability model

### Health is not readiness

`/healthz` means the process is up and its discovery socket is bound. `/readyz`
means every enabled provider has reconciled at least once, so the router knows
what it should be advertising. A router can be healthy but not ready — for
example while the Docker socket is unreachable.

### Metrics follow the backends

Every backend gauge is labelled by backend and provider, so a backend that
leaves its provider takes its series with it instead of sticking at its last
value. A backend whose connector never started has no
`rustmine_backend_reachable` series at all; only
`rustmine_connector_start_errors_total` records it.

### Lifecycle edges

The router logs one `info` line per backend lifecycle edge: `added`/`discovered`
when a backend appears, `added`/`reachable` when it answers again after going
quiet, `removed`/`unreachable` when it stops answering, and `removed`/`gone`
when it leaves its provider's set. A world's first answer is not a separate
edge, so startup stays one line per world.

A world that restarts with a new network ID reads as `removed`/`unreachable`
followed by `added`/`reachable`, but only if it stays silent past
`unreachable_after`; a faster restart logs nothing. The exact fields and the
full table are in the [log reference](reference.md#logs).

### Drop reasons

Signaling datagrams are counted by reason, and `/status` reports
`signals_dropped` as the sum over reasons. `send_failed` counts both a datagram
the router could not send over its socket and one that a connector channel
refused to accept (backpressure or a stopped connector). `non_lan_source` is
counted when `lan_only` is on and a discovery request arrives from outside RFC
1918, loopback, or link-local, and outside `100.64.0.0/10` when `allow_cgnat`
is set.

## Deployment shapes

### Host networking

Discovery needs to see LAN broadcasts, and probing needs to reach each world's
UDP 7551 listener. In Docker that means host networking; the status listener
stays loopback-bound independently.

### The Docker socket

`/var/run/docker.sock` is root-equivalent on the host, so it is mounted
read-only. The image runs as a non-root user and must join the socket's group to
read it; `rustmine docker-socket-gid` prints the group as a container sees it,
which matters when a VM serves the socket (macOS) and the host's group number
does not apply.

### The lab and the packaged container

The two-world lab runs the router from source on the host because that is the
only shape that can prove LAN discovery: the router must own the machine's real
interfaces. The packaged-container variant proves that the router can find and
probe the worlds, but its sockets live in the container runtime's namespace, so
a client on the LAN does not see it.

### The real-client gate

The lab proves discovery and reachability without a client. The real-client
gate adds one real client and needs a host where all three parties share a
network: the router must be on the client's broadcast domain, it must reach
each world's UDP 7551 listener, and the client must reach the world's public
UDP port directly. On macOS two things decide whether it can pass: Local
Network permission (a denied send fails as `No route to host`) and whether the
runtime carries the fragmented SDP offer from the host to the VM.

## Boundaries

`rustmine` is not a game proxy. Each world's own BDS terminates its WebRTC
connection, and gameplay traffic flows directly from the client to that world.
`rustmine` never decrypts, rewrites, or forwards gameplay packets; it is not on
the gameplay path at all.
