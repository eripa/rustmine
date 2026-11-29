//! The client-facing UDP 7551 listener: answers discovery, routes signaling.

use crate::backend::connector::{ConnectorCommand, ConnectorHandle, NetworkIndex};
use crate::nethernet::codec::{MAX_DATAGRAM, ParsedDatagram, parse};
use crate::router::rate_limit::RateLimiter;
use crate::status::{Counters, DropReason};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use tokio::sync::{RwLock, watch};
use tokio::task::JoinHandle;

/// Wait before reading again after a failed receive. Doubles per consecutive
/// failure up to the ceiling, so a socket that is gone for good cannot spin
/// the loop or flood the log.
const RECEIVE_ERROR_BACKOFF_MIN: Duration = Duration::from_millis(50);
const RECEIVE_ERROR_BACKOFF_MAX: Duration = Duration::from_secs(30);

/// Listener address and rate limits.
#[derive(Debug, Clone)]
pub struct DiscoveryConfig {
    /// Address to bind.
    pub listen: SocketAddr,
    /// Sustained requests per second per source IP.
    pub rate_limit_per_sec: u32,
    /// Burst allowance per source IP.
    pub rate_limit_burst: u32,
    /// Advertisement staleness bound; older backends are not advertised.
    pub unreachable_after: Duration,
    /// Drop client datagrams from sources outside RFC 1918, loopback and
    /// link-local.
    pub lan_only: bool,
    /// Admit the RFC 6598 shared address space (`100.64.0.0/10`) as well.
    /// Only consulted while `lan_only` is set.
    pub allow_cgnat: bool,
}

/// Whether `ip` is a LAN-local source: RFC 1918, loopback, or link-local.
///
/// RFC 6598 shared addresses (`100.64.0.0/10`) are not LAN-local; see
/// [`is_allowed_source`] for the policy that can add them.
pub(crate) fn is_lan_source(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_private() || ip.is_loopback() || ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
    }
}

/// Whether the `lan_only` filter admits `ip`.
///
/// `allow_cgnat` adds the carrier-grade NAT shared address space to the
/// LAN-local set; nothing wider. It is the operator's explicit opt-in for
/// clients arriving over Tailscale, carrier NAT, or a similar `100.64/10`
/// network.
pub(crate) fn is_allowed_source(ip: IpAddr, allow_cgnat: bool) -> bool {
    is_lan_source(ip) || (allow_cgnat && is_cgnat_source(ip))
}

/// Whether `ip` is in the RFC 6598 shared address space, `100.64.0.0/10`.
pub(crate) fn is_cgnat_source(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [first, second, ..] = ip.octets();
            first == 100 && (64..=127).contains(&second)
        }
        IpAddr::V6(_) => false,
    }
}

/// Caller-side handle for the listener.
pub struct DiscoveryHandle {
    /// The bound listener address.
    pub addr: SocketAddr,
    /// Signals the listener to stop.
    pub shutdown: watch::Sender<bool>,
    /// The listener task.
    pub join: JoinHandle<()>,
}

/// Bind `cfg.listen` and serve discovery and signaling.
pub fn spawn_discovery_listener(
    cfg: DiscoveryConfig,
    connectors: Arc<RwLock<HashMap<String, ConnectorHandle>>>,
    index: NetworkIndex,
    counters: Arc<Counters>,
) -> anyhow::Result<DiscoveryHandle> {
    let std_socket = std::net::UdpSocket::bind(cfg.listen)?;
    std_socket.set_nonblocking(true)?;
    let addr = std_socket.local_addr()?;
    let socket = UdpSocket::from_std(std_socket)?;

    let (shutdown, shutdown_rx) = watch::channel(false);
    let join = tokio::spawn(serve(socket, cfg, connectors, index, counters, shutdown_rx));

    Ok(DiscoveryHandle {
        addr,
        shutdown,
        join,
    })
}

async fn serve(
    socket: UdpSocket,
    cfg: DiscoveryConfig,
    connectors: Arc<RwLock<HashMap<String, ConnectorHandle>>>,
    index: NetworkIndex,
    counters: Arc<Counters>,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut buf = vec![0u8; MAX_DATAGRAM];
    let mut limiter = RateLimiter::new(cfg.rate_limit_per_sec, cfg.rate_limit_burst);
    let mut backoff = RECEIVE_ERROR_BACKOFF_MIN;

    loop {
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
            received = socket.recv_from(&mut buf) => {
                let (len, src) = match received {
                    Ok(received) => {
                        backoff = RECEIVE_ERROR_BACKOFF_MIN;
                        received
                    }
                    // A receive error is transient in practice, and leaving
                    // the loop here stopped the listener for the rest of the
                    // process with nothing in the log. Retry instead.
                    Err(error) => {
                        tracing::warn!(%error, "discovery receive failed; retrying");
                        tokio::time::sleep(backoff).await;
                        backoff = (backoff * 2).min(RECEIVE_ERROR_BACKOFF_MAX);
                        continue;
                    }
                };
                if cfg.lan_only && !is_allowed_source(src.ip(), cfg.allow_cgnat) {
                    counters.dropped(DropReason::NonLanSource);
                    continue;
                }
                let datagram = &buf[..len];
                let now = Instant::now();

                if !limiter.allow(src.ip(), now) {
                    counters.dropped(DropReason::RateLimited);
                    continue;
                }

                match parse(datagram) {
                    Ok(ParsedDatagram::Request { .. }) => {
                        // A request costs one reply per reachable backend, and the
                        // caller chooses the source address. Charge the fan-out so
                        // one small request cannot become an unbounded burst aimed
                        // at a third party: replies per second then stay near the
                        // token rate instead of multiplying by the backend count.
                        let backends = connectors.read().await.len() as f64;
                        if !limiter.allow_cost(src.ip(), backends, now) {
                            counters.dropped(DropReason::RateLimited);
                            continue;
                        }
                        counters.discovery_requests.inc();
                        advertise(&connectors, cfg.unreachable_after, now, src, &counters).await;
                    }
                    Ok(ParsedDatagram::Message {
                        sender_id,
                        recipient_id,
                    }) => {
                        forward(
                            &connectors,
                            &index,
                            sender_id,
                            recipient_id,
                            datagram,
                            src,
                            &counters,
                        )
                        .await;
                    }
                    Ok(ParsedDatagram::Response { .. }) => {
                        counters.dropped(DropReason::UnexpectedResponse);
                    }
                    Err(error) => {
                        counters.dropped(DropReason::Unparseable);
                        tracing::debug!(
                            %src,
                            len,
                            ?error,
                            "ignoring a client datagram that did not parse"
                        );
                    }
                }
            }
        }
    }
}

/// Hand a command to a connector without ever blocking the discovery loop.
///
/// A full or closed channel costs a counted drop, so one stalled backend
/// cannot delay the reply owed to every other client.
fn try_send(handle: &ConnectorHandle, command: ConnectorCommand, counters: &Counters) {
    if handle.tx.try_send(command).is_err() {
        counters.dropped(DropReason::SendFailed);
    }
}

/// Send each reachable backend's cached response from that backend's socket.
async fn advertise(
    connectors: &Arc<RwLock<HashMap<String, ConnectorHandle>>>,
    unreachable_after: Duration,
    now: Instant,
    client: SocketAddr,
    counters: &Arc<Counters>,
) {
    let connectors = connectors.read().await;

    for handle in connectors.values() {
        if !handle.is_reachable(now, unreachable_after).await {
            continue;
        }
        let cached = handle.state().read().await.last_response.clone();
        let Some(response) = cached else { continue };

        try_send(
            handle,
            ConnectorCommand::SendTo {
                datagram: response,
                addr: client,
            },
            counters,
        );
    }
}

/// Route a signaling datagram seen on 7551 by its recipient network ID.
async fn forward(
    connectors: &Arc<RwLock<HashMap<String, ConnectorHandle>>>,
    index: &NetworkIndex,
    sender_id: u64,
    recipient_id: u64,
    datagram: &[u8],
    client: SocketAddr,
    counters: &Arc<Counters>,
) {
    let key = index.read().await.get(&recipient_id).cloned();
    let handle = match key {
        Some(key) => connectors.read().await.get(&key).cloned(),
        None => None,
    };

    match handle {
        Some(handle) => {
            tracing::debug!(
                recipient_id,
                client = %client,
                "forwarding a client signal to its backend"
            );
            try_send(
                &handle,
                ConnectorCommand::Forward {
                    datagram: datagram.to_vec(),
                    client_addr: client,
                    sender_id,
                },
                counters,
            );
        }
        None => {
            counters.dropped(DropReason::UnknownNetworkId);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lan_source_predicate_accepts_private_and_rejects_public() {
        assert!(is_lan_source("192.168.1.10".parse().unwrap()));
        assert!(is_lan_source("10.0.0.1".parse().unwrap()));
        assert!(is_lan_source("172.16.0.1".parse().unwrap()));
        assert!(is_lan_source("169.254.1.1".parse().unwrap()));
        assert!(is_lan_source("127.0.0.1".parse().unwrap()));
        assert!(!is_lan_source("8.8.8.8".parse().unwrap()));
        assert!(!is_lan_source("203.0.113.5".parse().unwrap()));
        assert!(!is_lan_source("100.64.0.1".parse().unwrap()));
        assert_eq!(DropReason::NonLanSource.as_str(), "non_lan_source");
    }

    #[test]
    fn cgnat_is_denied_by_default_and_admitted_only_by_opt_in() {
        for ip in ["100.64.0.1", "100.127.255.254"] {
            let ip: IpAddr = ip.parse().unwrap();
            assert!(is_cgnat_source(ip), "{ip} is inside 100.64/10");
            assert!(
                !is_allowed_source(ip, false),
                "{ip} must stay dropped while the opt-in is absent"
            );
            assert!(
                is_allowed_source(ip, true),
                "{ip} must be admitted once the opt-in is set"
            );
        }

        // The opt-in stops at the edges of the shared range.
        for ip in ["100.63.255.255", "100.128.0.1", "8.8.8.8"] {
            let ip: IpAddr = ip.parse().unwrap();
            assert!(!is_cgnat_source(ip), "{ip} is outside 100.64/10");
            assert!(
                !is_allowed_source(ip, true),
                "{ip} must not be admitted by the CGNAT opt-in"
            );
        }

        // IPv6 is unaffected by the opt-in.
        let v6: IpAddr = "2606:4700::1111".parse().unwrap();
        assert!(!is_allowed_source(v6, true));
        assert!(!is_cgnat_source(v6));
    }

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
        let connectors = Arc::new(RwLock::new(HashMap::from([(handle.key.clone(), handle)])));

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
}
