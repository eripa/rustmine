//! Per-backend UDP socket actor: probes the backend and relays signaling verbatim.

use crate::backend::spec::BackendSpec;
use crate::nethernet::codec::{MAX_DATAGRAM, ParsedDatagram, encode_request, parse};
use crate::router::client_table::{BackendId, ClientTable};
use crate::router::rate_limit::RateLimiter;
use crate::status::{Counters, DropReason};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use tokio::sync::{RwLock, mpsc};
use tokio::time::{MissedTickBehavior, interval, sleep};

/// Sender ID the router uses for its own probes.
///
/// Must be nonzero: BDS ignores LAN discovery requests whose sender ID is 0,
/// which was confirmed against a live 1.26.66 world.
const PROBE_SENDER_ID: u64 = 1;

/// Sustained client datagrams per second per source IP on a connector socket.
const SIGNAL_RATE_PER_SEC: u32 = 20;
/// Burst allowance for client datagrams.
const SIGNAL_BURST: u32 = 40;

/// Wait before reading again after a failed receive. Doubles per consecutive
/// failure up to the ceiling, so a socket that is gone for good cannot spin
/// the loop or flood the log.
const RECEIVE_ERROR_BACKOFF_MIN: Duration = Duration::from_millis(50);
const RECEIVE_ERROR_BACKOFF_MAX: Duration = Duration::from_secs(30);

/// Map of network ID → connector key.
pub type NetworkIndex = Arc<RwLock<HashMap<u64, String>>>;

/// Per-backend socket and probe settings.
#[derive(Debug, Clone)]
pub struct ConnectorConfig {
    /// How often to probe the backend.
    pub probe_interval: Duration,
    /// How long silence may last before the backend is unadvertised.
    pub unreachable_after: Duration,
    /// Source address to bind per-backend sockets to.
    pub advertise_address: Option<IpAddr>,
}

/// What the actor knows about its backend.
#[derive(Debug, Clone, Default)]
pub struct BackendState {
    /// The backend's network ID, once it has answered.
    pub network_id: Option<u64>,
    /// The last verified discovery response, forwarded verbatim to clients.
    pub last_response: Option<Vec<u8>>,
    /// When the last response arrived.
    pub last_seen: Option<Instant>,
}

/// Commands accepted by a connector actor.
#[derive(Debug)]
pub enum ConnectorCommand {
    /// Relay a client datagram to the backend, recording the client address.
    Forward {
        /// Raw datagram from the client.
        datagram: Vec<u8>,
        /// Where the client sent it from.
        client_addr: SocketAddr,
        /// The client's network ID, already read from the datagram.
        sender_id: u64,
    },
    /// Send a cached datagram from this backend's socket.
    SendTo {
        /// Raw datagram to send.
        datagram: Vec<u8>,
        /// Destination address.
        addr: SocketAddr,
    },
    /// Stop the actor and close the socket.
    Shutdown,
}

/// Caller-side handle for one connector.
#[derive(Clone)]
pub struct ConnectorHandle {
    /// Registry key (`provider/id`).
    pub key: String,
    /// The connector socket's local address; pongs are sent from here.
    pub addr: SocketAddr,
    /// Command channel to the actor.
    pub tx: mpsc::Sender<ConnectorCommand>,
    state: Arc<RwLock<BackendState>>,
}

impl ConnectorHandle {
    /// The backend state shared with the actor.
    pub fn state(&self) -> Arc<RwLock<BackendState>> {
        Arc::clone(&self.state)
    }

    /// Whether the backend answered within `unreachable_after`.
    pub async fn is_reachable(&self, now: Instant, unreachable_after: Duration) -> bool {
        self.state
            .read()
            .await
            .last_seen
            .is_some_and(|seen| now.saturating_duration_since(seen) <= unreachable_after)
    }
}

/// Bind a socket for `spec` and start probing and relaying.
pub async fn spawn_connector(
    spec: BackendSpec,
    cfg: ConnectorConfig,
    clients: Arc<ClientTable>,
    index: NetworkIndex,
    counters: Arc<Counters>,
) -> anyhow::Result<ConnectorHandle> {
    let backend_addr = resolve(&spec.address).await?;
    let bind_ip = cfg
        .advertise_address
        .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));

    let std_socket = std::net::UdpSocket::bind(SocketAddr::new(bind_ip, 0))?;
    std_socket.set_nonblocking(true)?;
    let socket = UdpSocket::from_std(std_socket)?;
    let addr = socket.local_addr()?;

    let key = format!("{}/{}", spec.provider, spec.id);
    let client_key = clients.intern(&key);
    let state = Arc::new(RwLock::new(BackendState::default()));
    let (tx, commands) = mpsc::channel(64);

    let actor = Actor {
        socket,
        backend_addr,
        key: key.clone(),
        client_key,
        backend: spec.name.clone(),
        provider: spec.provider.clone(),
        probe_interval: cfg.probe_interval,
        state: Arc::clone(&state),
        clients,
        index,
        counters,
        probe_send_failed: AtomicBool::new(false),
    };
    tokio::spawn(actor.run(commands));

    Ok(ConnectorHandle {
        key,
        addr,
        tx,
        state,
    })
}

/// Build a handle around an arbitrary channel and state, for tests.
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

/// Parse `host:port`, resolving a hostname if needed.
///
/// The router's sockets and NetherNet LAN discovery are IPv4-only, so an
/// IPv6 literal is rejected and a hostname must resolve to an IPv4 address.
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

struct Actor {
    socket: UdpSocket,
    backend_addr: SocketAddr,
    key: String,
    /// `key`, interned once as this backend's row key in the client table.
    client_key: BackendId,
    /// The backend's configured display name, for metric labels.
    backend: String,
    /// The backend's provider, for metric labels.
    provider: String,
    probe_interval: Duration,
    state: Arc<RwLock<BackendState>>,
    clients: Arc<ClientTable>,
    index: NetworkIndex,
    counters: Arc<Counters>,
    /// Set while probe sends are failing, so the first failure is logged loudly.
    probe_send_failed: AtomicBool,
}

/// Claim a network ID for `key`; the first claimant keeps it.
fn claim_network_id(
    index: &mut HashMap<u64, String>,
    id: u64,
    key: &str,
    counters: &Counters,
) -> bool {
    match index.get(&id) {
        Some(existing) if existing != key => {
            counters.network_id_conflicts.inc();
            tracing::warn!(
                network_id = id,
                kept = %existing,
                ignored = key,
                "two backends report the same network ID; keeping the first"
            );
            false
        }
        Some(_) => true,
        None => {
            index.insert(id, key.to_string());
            true
        }
    }
}

impl Actor {
    async fn run(self, mut commands: mpsc::Receiver<ConnectorCommand>) {
        let mut buf = vec![0u8; MAX_DATAGRAM];
        let mut ticker = interval(self.probe_interval);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut limiter = RateLimiter::new(SIGNAL_RATE_PER_SEC, SIGNAL_BURST);
        let mut backoff = RECEIVE_ERROR_BACKOFF_MIN;

        loop {
            tokio::select! {
                received = self.socket.recv_from(&mut buf) => {
                    let (len, src) = match received {
                        Ok(received) => {
                            backoff = RECEIVE_ERROR_BACKOFF_MIN;
                            received
                        }
                        // A receive error is transient in practice, and
                        // leaving the loop here stopped the connector for the
                        // rest of the process: the world stayed
                        // unadvertised and nothing was logged. Retry instead.
                        Err(error) => {
                            tracing::warn!(
                                backend = %self.backend_addr,
                                %error,
                                "receive failed; retrying"
                            );
                            sleep(backoff).await;
                            backoff = (backoff * 2).min(RECEIVE_ERROR_BACKOFF_MAX);
                            continue;
                        }
                    };
                    // The backend's own datagrams are answers, not client
                    // traffic; never rate-limit them.
                    if src != self.backend_addr && !limiter.allow(src.ip(), Instant::now()) {
                        self.counters.dropped(DropReason::RateLimited);
                        continue;
                    }
                    self.handle_datagram(&buf[..len], src).await;
                }
                _ = ticker.tick() => {
                    let request = encode_request(PROBE_SENDER_ID);
                    match self.socket.send_to(&request, self.backend_addr).await {
                        Ok(_) => self.probe_send_failed.store(false, Ordering::Relaxed),
                        // An unroutable backend address (a container IP from
                        // outside its VM, say) is otherwise indistinguishable
                        // from a silent world, because nothing ever arrives.
                        Err(error) => {
                            self.counters
                                .probe_send_errors
                                .with_label_values(&[&self.backend, &self.provider])
                                .inc();
                            if !self.probe_send_failed.swap(true, Ordering::Relaxed) {
                                tracing::warn!(
                                    backend = %self.backend_addr,
                                    %error,
                                    "probe send failed; the backend address is not routable from here"
                                );
                            }
                        }
                    }
                }
                command = commands.recv() => {
                    if !self.handle_command(command).await {
                        break;
                    }
                }
            }
        }
    }

    async fn handle_datagram(&self, datagram: &[u8], src: SocketAddr) {
        match parse(datagram) {
            Ok(ParsedDatagram::Response { sender_id, .. }) => {
                if src != self.backend_addr {
                    self.counters.dropped(DropReason::UnexpectedSource);
                    tracing::debug!(
                        %src,
                        expected = %self.backend_addr,
                        "ignoring discovery response from an unexpected source"
                    );
                    return;
                }

                let previous = {
                    let mut state = self.state.write().await;
                    let previous = state.network_id;
                    state.network_id = Some(sender_id);
                    state.last_response = Some(datagram.to_vec());
                    state.last_seen = Some(Instant::now());
                    previous
                };

                let mut index = self.index.write().await;
                if let Some(previous) = previous
                    && previous != sender_id
                {
                    index.remove(&previous);
                }
                claim_network_id(&mut index, sender_id, &self.key, &self.counters);
            }
            Ok(ParsedDatagram::Message {
                sender_id,
                recipient_id,
                ..
            }) => {
                let network_id = self.state.read().await.network_id;
                if network_id == Some(recipient_id) {
                    // A client addressing this backend: remember it, relay.
                    if self
                        .clients
                        .insert(self.client_key, sender_id, src, Instant::now())
                    {
                        self.counters.client_id_conflicts.inc();
                        tracing::debug!(
                            backend = %self.key,
                            client_id = sender_id,
                            "client id reused from a different address"
                        );
                    }
                    if self
                        .socket
                        .send_to(datagram, self.backend_addr)
                        .await
                        .is_ok()
                    {
                        self.counters.signals_forwarded.inc();
                    } else {
                        self.counters.dropped(DropReason::SendFailed);
                    }
                } else {
                    // This backend addressing a client: relay or drop.
                    match self
                        .clients
                        .get(self.client_key, recipient_id, Instant::now())
                    {
                        Some(addr) => {
                            if self.socket.send_to(datagram, addr).await.is_ok() {
                                self.counters.signals_forwarded.inc();
                                tracing::debug!(
                                    sender_id,
                                    recipient_id,
                                    client = %addr,
                                    "relaying a backend signal to its client"
                                );
                            } else {
                                self.counters.dropped(DropReason::SendFailed);
                            }
                        }
                        None => {
                            self.counters.dropped(DropReason::UnknownClient);
                        }
                    }
                }
            }
            Ok(ParsedDatagram::Request { .. }) => {}
            Err(error) => {
                // A reply the world did send and we could not read: the client is
                // waiting for it, so make it countable and visible rather than
                // dropping it silently.
                self.counters.dropped(DropReason::Unparseable);
                tracing::debug!(
                    %src,
                    len = datagram.len(),
                    ?error,
                    "ignoring a backend datagram that did not parse"
                );
            }
        }
    }

    /// Returns false when the actor should stop.
    async fn handle_command(&self, command: Option<ConnectorCommand>) -> bool {
        match command {
            Some(ConnectorCommand::Forward {
                datagram,
                client_addr,
                sender_id,
            }) => {
                if self
                    .clients
                    .insert(self.client_key, sender_id, client_addr, Instant::now())
                {
                    self.counters.client_id_conflicts.inc();
                    tracing::debug!(
                        backend = %self.key,
                        client_id = sender_id,
                        "client id reused from a different address"
                    );
                }
                if self
                    .socket
                    .send_to(&datagram, self.backend_addr)
                    .await
                    .is_ok()
                {
                    self.counters.signals_forwarded.inc();
                } else {
                    self.counters.dropped(DropReason::SendFailed);
                }
                true
            }
            Some(ConnectorCommand::SendTo { datagram, addr }) => {
                if self.socket.send_to(&datagram, addr).await.is_ok() {
                    self.counters.responses_sent.inc();
                }
                true
            }
            Some(ConnectorCommand::Shutdown) | None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_hostname_is_resolved_without_blocking() {
        // spawn_connector awaits this on the provider task, so it must use the
        // async resolver rather than std::net::ToSocketAddrs.
        let addr = resolve("localhost:7551").await.expect("localhost resolves");
        assert_eq!(addr.port(), 7551);
    }

    #[tokio::test]
    async fn resolve_is_ipv4_only() {
        assert!(resolve("[::1]:7551").await.is_err());
        let addr = resolve("localhost:7551").await.expect("localhost resolves");
        assert!(addr.is_ipv4(), "expected an IPv4 address, got {addr}");
    }

    #[test]
    fn a_network_id_is_claimed_by_one_connector_only() {
        let mut index = HashMap::new();
        let counters = Counters::new();

        assert!(claim_network_id(&mut index, 7, "static/a", &counters));
        assert!(!claim_network_id(&mut index, 7, "static/b", &counters));
        assert_eq!(index.get(&7).map(String::as_str), Some("static/a"));
        assert_eq!(counters.network_id_conflicts.get(), 1);

        assert!(claim_network_id(&mut index, 7, "static/a", &counters));
    }
}
