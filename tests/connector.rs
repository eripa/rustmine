mod support;

use rustmine::backend::connector::{ConnectorCommand, ConnectorConfig, spawn_connector};
use rustmine::backend::spec::BackendSpec;
use rustmine::nethernet::codec::encode_response;
use rustmine::router::client_table::ClientTable;
use rustmine::status::{Counters, DropReason};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use support::{FakeBackend, v7_advertisement};
use tokio::sync::RwLock;

#[test]
fn client_table_expires_and_bounds_entries() {
    let table = ClientTable::new(Duration::from_secs(5), 2);
    let b = table.intern("b");
    let now = Instant::now();
    let a: std::net::SocketAddr = "127.0.0.1:1000".parse().unwrap();
    table.insert(b, 1, a, now);
    assert_eq!(table.get(b, 1, now), Some(a));
    assert_eq!(table.get(b, 1, now + Duration::from_secs(6)), None);
    table.insert(b, 2, "127.0.0.1:1001".parse().unwrap(), now);
    table.insert(b, 3, "127.0.0.1:1002".parse().unwrap(), now);
    assert_eq!(table.len(), 2);
}

#[test]
fn client_table_reports_an_address_change_and_keeps_the_refreshed_entry() {
    let table = ClientTable::new(Duration::from_secs(5), 2);
    let b_key = table.intern("b");
    let now = Instant::now();
    let a: std::net::SocketAddr = "127.0.0.1:1000".parse().unwrap();
    let b: std::net::SocketAddr = "127.0.0.1:1001".parse().unwrap();
    let c: std::net::SocketAddr = "127.0.0.1:1002".parse().unwrap();

    assert!(!table.insert(b_key, 1, a, now));
    assert!(!table.insert(b_key, 2, b, now));
    assert!(table.insert(b_key, 1, b, now), "same id, new address");
    assert!(!table.insert(b_key, 1, b, now), "same id, same address");

    // Refresh id 2, then overflow: the idle entry goes, the refreshed one stays.
    table.insert(b_key, 2, b, now + Duration::from_millis(1));
    table.insert(b_key, 3, c, now + Duration::from_millis(2));
    assert_eq!(table.get(b_key, 2, now + Duration::from_millis(2)), Some(b));
    assert_eq!(table.get(b_key, 1, now + Duration::from_millis(2)), None);
    assert_eq!(table.len(), 2);
}

#[tokio::test]
async fn connector_probes_backend_and_relays_backend_message_to_client() {
    let backend = FakeBackend::start(0x1122_3344_5566_7788).await;
    let clients = Arc::new(ClientTable::new(Duration::from_secs(60), 16));
    let index = Arc::new(RwLock::new(HashMap::new()));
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
        clients.clone(),
        index.clone(),
        Arc::new(Counters::default()),
    )
    .await
    .unwrap();

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if handle.state().read().await.network_id == Some(0x1122_3344_5566_7788) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    let client = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let client_addr = client.local_addr().unwrap();
    clients.insert(
        clients.intern("static/dev"),
        55,
        client_addr,
        Instant::now(),
    );

    backend
        .send_to_client(handle.addr, 55, "CONNECTRESPONSE 1 v=0")
        .await;
    let mut buf = [0u8; 2048];
    let (n, _) = tokio::time::timeout(Duration::from_secs(2), client.recv_from(&mut buf))
        .await
        .unwrap()
        .unwrap();
    assert!(n > 0);
}

#[tokio::test]
async fn connector_ignores_a_discovery_response_from_a_stranger() {
    let backend = FakeBackend::start(9).await;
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
        Arc::new(Counters::default()),
    )
    .await
    .unwrap();

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if handle.state().read().await.network_id == Some(9) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    // A third party mints a valid response for the connector's own socket.
    // The real backend is stopped first so nothing can restore the identity.
    backend.stop().await;
    let stranger = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let forged =
        encode_response(0xdead_beef, &v7_advertisement()).expect("fixture advertisement fits");
    stranger.send_to(&forged, handle.addr).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;

    assert_eq!(
        handle.state().read().await.network_id,
        Some(9),
        "a response from any source must not replace the backend's identity"
    );
}

#[tokio::test]
async fn connector_probes_with_a_nonzero_sender_id() {
    let backend = FakeBackend::start(7).await;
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
        Arc::new(Counters::default()),
    )
    .await
    .unwrap();

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if handle.state().read().await.network_id == Some(7) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    let senders = backend.probe_senders();
    assert!(!senders.is_empty(), "no probe arrived");
    assert!(
        senders.iter().all(|sender| *sender != 0),
        "probes used sender ID 0, which BDS ignores: {senders:?}"
    );
}

#[tokio::test]
async fn connector_counts_message_for_unknown_client_as_dropped() {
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

    backend
        .send_to_client(handle.addr, 123, "CONNECTRESPONSE 1 v=0")
        .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(counters.snapshot().signals_dropped, 1);
}

#[tokio::test]
async fn a_forward_to_an_unroutable_backend_counts_send_failed() {
    let counters = Arc::new(Counters::default());
    let handle = spawn_connector(
        BackendSpec {
            provider: "static".into(),
            id: "gone".into(),
            name: "gone".into(),
            address: "255.255.255.255:7551".into(),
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

    for _ in 0..2 {
        handle
            .tx
            .send(ConnectorCommand::Forward {
                datagram: vec![0u8; 48],
                client_addr: "127.0.0.1:9".parse().unwrap(),
                sender_id: 1,
            })
            .await
            .unwrap();
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(counters.snapshot().signals_dropped, 2);
    assert_eq!(
        counters.dropped_count(DropReason::SendFailed),
        2,
        "each failed forward should be counted as send_failed"
    );
}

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
    // Each admitted CONNECTREQUEST is a client signal forwarded to the backend
    // (burst 40 plus the refill during the 200 ms drain, ≈40–58), and each of
    // those draws a backend answer the connector relays and counts too.
    // Backend answers are never rate-limited, so the budget covers both
    // directions. Three cases, by whether the `src != self.backend_addr`
    // exemption is in place:
    //   exemption present            → ≈80–100 forwards (client + answers)
    //   exemption absent             → ≈44 (only client signals; the ~40
    //                                  answers are dropped by the limiter)
    //   no limiter at all            → ≈200 (all 100 datagrams, both ways)
    // The band 60..=120 separates the first case from the other two.
    let forwarded = counters.signals_forwarded.get();
    assert!(
        (60..=120).contains(&forwarded),
        "expected 60..=120 forwards (exemption present ≈80–100, exemption \
         absent ≈44, no limiter ≈200), got {forwarded}"
    );
}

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
