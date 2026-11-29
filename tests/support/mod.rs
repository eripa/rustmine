//! Shared in-process fakes for the router's integration tests.

#![allow(dead_code)]

use rustmine::nethernet::codec::{
    MAX_DATAGRAM, ParsedDatagram, encode_message, encode_request, encode_response, message_signal,
    parse,
};
use rustmine::nethernet::message::{Signal, SignalKind};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use rustmine::backend::connector::{
    ConnectorConfig, ConnectorHandle, NetworkIndex, spawn_connector,
};
use rustmine::backend::spec::BackendSpec;
use rustmine::metrics::Metrics;
use rustmine::router::client_table::ClientTable;
use rustmine::router::discovery::{DiscoveryConfig, DiscoveryHandle, spawn_discovery_listener};
use rustmine::status::{Counters, StatusState, status_router};
use std::collections::HashMap;
use std::time::Instant;
use tokio::sync::RwLock;

use axum::body::Body;
use axum::http::Request;
use tower::ServiceExt;

/// The 69-byte v7 advertisement used by every fixture.
pub const V7_ADVERTISEMENT_HEX: &str = "0712707269736d6172696e652d6861726e657373a22207312e32362e35310d426564726f636b206c6576656c00140000000001103161633565343831393932633235613008";

/// A v7 advertisement as bytes.
pub fn v7_advertisement() -> Vec<u8> {
    hex::decode(V7_ADVERTISEMENT_HEX).expect("fixture is valid hex")
}

/// A backend that speaks the LAN protocol.
pub struct FakeBackend {
    network_id: u64,
    addr: SocketAddr,
    socket: Arc<UdpSocket>,
    probes: Arc<std::sync::Mutex<Vec<u64>>>,
    shutdown: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl FakeBackend {
    /// Start a fake backend answering discovery and CONNECTREQUEST.
    pub async fn start(network_id: u64) -> Self {
        Self::start_after(network_id, Duration::ZERO).await
    }

    /// Start a fake backend that waits `delay` before answering a probe.
    pub async fn start_after(network_id: u64, delay: Duration) -> Self {
        let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let addr = socket.local_addr().unwrap();
        let (shutdown, mut rx) = watch::channel(false);
        let advertisement = v7_advertisement();
        let probes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = Arc::clone(&probes);

        let listening = Arc::clone(&socket);
        let task = tokio::spawn(async move {
            let mut buf = vec![0u8; MAX_DATAGRAM];
            loop {
                tokio::select! {
                    _ = rx.changed() => break,
                    result = listening.recv_from(&mut buf) => {
                        let Ok((len, src)) = result else { break };
                        match parse(&buf[..len]) {
                            Ok(ParsedDatagram::Request { sender_id }) => {
                                recorded.lock().expect("probe log").push(sender_id);
                                if !delay.is_zero() {
                                    tokio::time::sleep(delay).await;
                                }
                                let response = encode_response(network_id, &advertisement)
                                    .expect("fixture advertisement fits");
                                let _ = listening.send_to(&response, src).await;
                            }
                            Ok(ParsedDatagram::Message { sender_id, .. }) => {
                                if let Some(signal) = message_signal(&buf[..len])
                                    && signal.kind == SignalKind::ConnectRequest
                                {
                                    let reply = Signal {
                                        kind: SignalKind::ConnectResponse,
                                        connection_id: signal.connection_id,
                                        payload: "v=0".to_string(),
                                    };
                                    let datagram = encode_message(network_id, sender_id, &reply)
                                        .expect("fixture reply fits");
                                    let _ = listening.send_to(&datagram, src).await;
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        });

        Self {
            network_id,
            addr,
            socket,
            probes,
            shutdown,
            task,
        }
    }

    /// Sender IDs of every discovery request this backend answered.
    pub fn probe_senders(&self) -> Vec<u64> {
        self.probes.lock().expect("probe log").clone()
    }

    /// The backend's LAN listener address.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The backend's network ID.
    pub fn network_id(&self) -> u64 {
        self.network_id
    }

    /// Send a signaling message from the backend to `dst`.
    pub async fn send_to_client(&self, dst: SocketAddr, recipient_id: u64, payload: &str) {
        let signal = Signal::parse(payload).expect("valid signal payload");
        let datagram =
            encode_message(self.network_id, recipient_id, &signal).expect("fixture signal fits");
        let _ = self.socket.send_to(&datagram, dst).await;
    }

    /// Stop answering and release the socket.
    pub async fn stop(self) {
        let _ = self.shutdown.send(true);
        let _ = self.task.await;
    }
}

/// A browser that asks for LAN worlds.
pub struct FakeClient {
    network_id: u64,
    socket: UdpSocket,
}

impl FakeClient {
    /// Bind an ephemeral socket with a fixed network ID.
    pub async fn start() -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        Self {
            network_id: 0x0102_0304_0506_0708,
            socket,
        }
    }

    /// The client's network ID.
    pub fn network_id(&self) -> u64 {
        self.network_id
    }

    /// Send a discovery request and collect replies for 300 ms.
    pub async fn request(&self, dst: SocketAddr) -> Vec<(SocketAddr, ParsedDatagram)> {
        let datagram = encode_request(self.network_id);
        self.socket.send_to(&datagram, dst).await.unwrap();

        let mut replies = Vec::new();
        let mut buf = vec![0u8; MAX_DATAGRAM];
        let deadline = tokio::time::Instant::now() + Duration::from_millis(300);
        while let Ok(Ok((len, src))) =
            tokio::time::timeout_at(deadline, self.socket.recv_from(&mut buf)).await
        {
            if let Ok(parsed) = parse(&buf[..len]) {
                replies.push((src, parsed));
            }
        }
        replies
    }

    /// Send a CONNECTREQUEST for `recipient_id`.
    pub async fn send_connect_request(&self, dst: SocketAddr, recipient_id: u64) {
        let signal = Signal {
            kind: SignalKind::ConnectRequest,
            connection_id: 42,
            payload: "v=0".to_string(),
        };
        let datagram =
            encode_message(self.network_id, recipient_id, &signal).expect("fixture signal fits");
        self.socket.send_to(&datagram, dst).await.unwrap();
    }

    /// Receive one parsable datagram, raw.
    ///
    /// Raw bytes rather than only the parsed fields, so a test can check the
    /// payload the router is meant to relay untouched.
    pub async fn recv_datagram(&self) -> (SocketAddr, Vec<u8>) {
        let mut buf = vec![0u8; MAX_DATAGRAM];
        loop {
            let (len, src) = self.socket.recv_from(&mut buf).await.unwrap();
            if parse(&buf[..len]).is_ok() {
                return (src, buf[..len].to_vec());
            }
        }
    }
}

/// A router with one connector per fake backend plus a discovery listener.
pub struct TestRouter {
    /// The discovery listener's address.
    pub addr: SocketAddr,
    /// The shared client routing table.
    pub clients: Arc<ClientTable>,
    /// The shared counters.
    pub counters: Arc<Counters>,
    connectors: Arc<RwLock<HashMap<String, ConnectorHandle>>>,
    specs: HashMap<String, BackendSpec>,
    index: NetworkIndex,
    unreachable_after: Duration,
    discovery: DiscoveryHandle,
}

impl TestRouter {
    /// Start connectors for `backends` and a listener on an ephemeral port.
    pub async fn start(backends: &[&FakeBackend]) -> Self {
        let clients = Arc::new(ClientTable::new(Duration::from_secs(60), 64));
        let counters = Arc::new(Counters::default());
        let index: NetworkIndex = Arc::new(RwLock::new(HashMap::new()));
        let connectors: Arc<RwLock<HashMap<String, ConnectorHandle>>> =
            Arc::new(RwLock::new(HashMap::new()));

        let connector_cfg = ConnectorConfig {
            probe_interval: Duration::from_millis(20),
            unreachable_after: Duration::from_millis(200),
            advertise_address: Some("127.0.0.1".parse().unwrap()),
        };

        let mut specs = HashMap::new();
        for backend in backends {
            let spec = BackendSpec {
                provider: "static".to_string(),
                id: format!("id-{}", backend.network_id()),
                name: format!("world-{}", backend.network_id()),
                address: backend.addr().to_string(),
            };
            let handle = spawn_connector(
                spec.clone(),
                connector_cfg.clone(),
                Arc::clone(&clients),
                Arc::clone(&index),
                Arc::clone(&counters),
            )
            .await
            .expect("connector starts");
            specs.insert(handle.key.clone(), spec);
            connectors.write().await.insert(handle.key.clone(), handle);
        }

        let discovery = spawn_discovery_listener(
            DiscoveryConfig {
                listen: "127.0.0.1:0".parse().unwrap(),
                rate_limit_per_sec: 20,
                rate_limit_burst: 40,
                unreachable_after: connector_cfg.unreachable_after,
                lan_only: true,
                allow_cgnat: false,
            },
            Arc::clone(&connectors),
            Arc::clone(&index),
            Arc::clone(&counters),
        )
        .expect("discovery listener starts");

        Self {
            addr: discovery.addr,
            clients,
            counters,
            connectors,
            specs,
            index,
            unreachable_after: connector_cfg.unreachable_after,
            discovery,
        }
    }

    /// Block until every network ID has answered a probe.
    pub async fn wait_for_network_ids(&self, ids: &[u64]) {
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let known: Vec<u64> = self.index.read().await.keys().copied().collect();
                if ids.iter().all(|id| known.contains(id)) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("backends did not report network IDs");
    }

    /// Fetch `/status` the way an operator would.
    pub async fn status_json(&self) -> serde_json::Value {
        let state = StatusState::new(
            self.addr,
            Arc::new(Metrics::with_counters(Arc::clone(&self.counters))),
        );
        state.set_ready(true);

        let connectors = self.connectors.read().await.clone();
        let backends = rustmine::app::collect_backends(
            &self.specs,
            &connectors,
            self.unreachable_after,
            Instant::now(),
        )
        .await;
        state.set_backends(backends);

        let response = status_router(state)
            .oneshot(Request::get("/status").body(Body::empty()).unwrap())
            .await
            .unwrap();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&body).unwrap()
    }

    /// Fetch `/metrics` the way Prometheus would.
    pub async fn metrics_text(&self) -> String {
        let metrics = Arc::new(Metrics::with_counters(Arc::clone(&self.counters)));
        let state = StatusState::new(self.addr, Arc::clone(&metrics));
        state.set_ready(true);

        let connectors = self.connectors.read().await.clone();
        let backends = rustmine::app::collect_backends(
            &self.specs,
            &connectors,
            self.unreachable_after,
            Instant::now(),
        )
        .await;
        let (_, providers) = rustmine::app::publish_health(
            &metrics,
            &["static".to_string()],
            &["static".to_string()].into_iter().collect(),
            &backends,
        );
        state.set_providers(providers);
        state.set_backends(backends);

        let response = status_router(state)
            .oneshot(Request::get("/metrics").body(Body::empty()).unwrap())
            .await
            .unwrap();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        String::from_utf8(body.to_vec()).unwrap()
    }
}
