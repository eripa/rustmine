//! The client-facing UDP 7551 listener: answers discovery, routes signaling.

use crate::backend::connector::{ConnectorCommand, ConnectorHandle, NetworkIndex};
use crate::nethernet::codec::{MAX_DATAGRAM, ParsedDatagram, parse};
use crate::status::{Counters, DropReason};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use tokio::sync::{RwLock, watch};
use tokio::task::JoinHandle;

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
}

/// Whether `ip` is a LAN-local source: RFC 1918, loopback, or link-local.
pub(crate) fn is_lan_source(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_private() || ip.is_loopback() || ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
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

    loop {
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
            received = socket.recv_from(&mut buf) => {
                let Ok((len, src)) = received else { break };
                if cfg.lan_only && !is_lan_source(src.ip()) {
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
                    Ok(ParsedDatagram::Message { recipient_id, .. }) => {
                        forward(&connectors, &index, recipient_id, datagram, src, &counters).await;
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

        if handle
            .tx
            .send(ConnectorCommand::SendTo {
                datagram: response,
                addr: client,
            })
            .await
            .is_err()
        {
            counters.dropped(DropReason::SendFailed);
        }
    }
}

/// Route a signaling datagram seen on 7551 by its recipient network ID.
async fn forward(
    connectors: &Arc<RwLock<HashMap<String, ConnectorHandle>>>,
    index: &NetworkIndex,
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
            if handle
                .tx
                .send(ConnectorCommand::Forward {
                    datagram: datagram.to_vec(),
                    client_addr: client,
                })
                .await
                .is_err()
            {
                counters.dropped(DropReason::SendFailed);
            }
        }
        None => {
            counters.dropped(DropReason::UnknownNetworkId);
        }
    }
}

/// Per-source-IP token bucket.
struct RateLimiter {
    rate: f64,
    burst: f64,
    buckets: HashMap<IpAddr, Bucket>,
}

/// Hard cap on tracked sources.
const MAX_BUCKETS: usize = 4096;

struct Bucket {
    tokens: f64,
    last: Instant,
}

impl RateLimiter {
    fn new(rate: u32, burst: u32) -> Self {
        let burst = f64::from(burst.max(1));
        Self {
            rate: f64::from(rate),
            burst,
            buckets: HashMap::new(),
        }
    }

    fn allow(&mut self, ip: IpAddr, now: Instant) -> bool {
        self.allow_cost(ip, 1.0, now)
    }

    /// Consume `cost` tokens for one datagram; false when the source is short.
    ///
    /// Refills first, then charges. A cost below one is treated as one so a
    /// caller can never make a datagram free by charging a zero fan-out.
    fn allow_cost(&mut self, ip: IpAddr, cost: f64, now: Instant) -> bool {
        // Bound both memory and per-packet work under source-address spoofing:
        // losing the whole table costs each source at most one extra burst.
        if self.buckets.len() >= MAX_BUCKETS && !self.buckets.contains_key(&ip) {
            self.buckets.clear();
        }

        let burst = self.burst;
        let rate = self.rate;
        let bucket = self.buckets.entry(ip).or_insert(Bucket {
            tokens: burst,
            last: now,
        });

        let elapsed = now.saturating_duration_since(bucket.last).as_secs_f64();
        bucket.tokens = (bucket.tokens + elapsed * rate).min(burst);
        bucket.last = now;

        let cost = cost.max(1.0);
        if bucket.tokens >= cost {
            bucket.tokens -= cost;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_limiter_memory_is_bounded() {
        let mut limiter = RateLimiter::new(20, 40);
        let now = Instant::now();

        for i in 0..20_000u32 {
            let ip = IpAddr::V4(std::net::Ipv4Addr::from(i.to_be_bytes()));
            let _ = limiter.allow(ip, now);
        }

        assert!(
            limiter.buckets.len() <= MAX_BUCKETS,
            "buckets grew to {}",
            limiter.buckets.len()
        );
    }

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

    #[test]
    fn a_discovery_request_is_charged_for_its_fan_out() {
        let mut limiter = RateLimiter::new(20, 40);
        let now = Instant::now();
        let ip = IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 1));

        // One token for the datagram, five more for five backends.
        let allowed = (0..20)
            .filter(|_| limiter.allow(ip, now) && limiter.allow_cost(ip, 5.0, now))
            .count();

        assert_eq!(allowed, 6, "a burst of 40 pays for six six-token requests");
    }
}
