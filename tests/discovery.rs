mod support;

use rustmine::nethernet::codec::{
    MAX_DATAGRAM, ParsedDatagram, encode_request, message_signal, parse,
};
use rustmine::nethernet::message::SignalKind;
use std::time::Duration;
use support::{FakeBackend, FakeClient, TestRouter};

#[tokio::test]
async fn repeated_discovery_requests_cannot_multiply_into_unbounded_replies() {
    let mut backends = Vec::new();
    for id in 1..=5 {
        backends.push(FakeBackend::start(id).await);
    }
    let refs: Vec<&FakeBackend> = backends.iter().collect();
    let router = TestRouter::start(&refs).await;
    router.wait_for_network_ids(&[1, 2, 3, 4, 5]).await;

    // One source, many requests, no waiting between them: the cheapest way to
    // turn a small request into N replies per backend.
    let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let request = encode_request(9);
    for _ in 0..40 {
        socket.send_to(&request, router.addr).await.unwrap();
    }

    let mut replies = 0;
    let mut buf = vec![0u8; MAX_DATAGRAM];
    let deadline = tokio::time::Instant::now() + Duration::from_millis(150);
    while let Ok(Ok((len, _))) = tokio::time::timeout_at(deadline, socket.recv_from(&mut buf)).await
    {
        if parse(&buf[..len]).is_ok() {
            replies += 1;
        }
    }

    assert!(
        replies <= 60,
        "one source got {replies} replies for 40 requests across 5 backends; the \
         per-source budget should charge the fan-out, keeping replies near the token rate"
    );
}

#[tokio::test]
async fn one_request_gets_one_pong_per_reachable_backend_from_distinct_ports() {
    let b1 = FakeBackend::start(1).await;
    let b2 = FakeBackend::start(2).await;
    let router = TestRouter::start(&[&b1, &b2]).await;
    router.wait_for_network_ids(&[1, 2]).await;

    let client = FakeClient::start().await;
    let pongs = client.request(router.addr).await;

    assert_eq!(pongs.len(), 2);
    let ids: Vec<u64> = pongs
        .iter()
        .filter_map(|(_, packet)| match packet {
            ParsedDatagram::Response { sender_id, .. } => Some(*sender_id),
            _ => None,
        })
        .collect();
    assert!(ids.contains(&1) && ids.contains(&2));
    assert_ne!(pongs[0].0.port(), pongs[1].0.port());
}

#[tokio::test]
async fn unreachable_backend_is_not_advertised() {
    let b1 = FakeBackend::start(1).await;
    let router = TestRouter::start(&[&b1]).await;
    router.wait_for_network_ids(&[1]).await;

    b1.stop().await;
    tokio::time::sleep(Duration::from_millis(400)).await;

    let client = FakeClient::start().await;
    assert!(client.request(router.addr).await.is_empty());
}

#[tokio::test]
async fn healthy_backend_stays_advertised_when_a_sibling_goes_unreachable() {
    let healthy = FakeBackend::start(1).await;
    let failing = FakeBackend::start(2).await;
    let router = TestRouter::start(&[&healthy, &failing]).await;
    router.wait_for_network_ids(&[1, 2]).await;

    failing.stop().await;
    tokio::time::sleep(Duration::from_millis(400)).await;

    let client = FakeClient::start().await;
    let pongs = client.request(router.addr).await;

    assert_eq!(pongs.len(), 1, "only the healthy backend should answer");
    match &pongs[0].1 {
        ParsedDatagram::Response { sender_id, .. } => assert_eq!(*sender_id, 1),
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn signaling_sent_to_7551_is_routed_by_network_id() {
    let b1 = FakeBackend::start(1).await;
    let router = TestRouter::start(&[&b1]).await;
    router.wait_for_network_ids(&[1]).await;

    let client = FakeClient::start().await;
    client.send_connect_request(router.addr, 1).await;

    let (_, raw) = client.recv_datagram().await;
    match parse(&raw).expect("the helper returns a parsable datagram") {
        ParsedDatagram::Message {
            sender_id: 1,
            recipient_id,
        } => {
            assert_eq!(recipient_id, client.network_id());
            let signal = message_signal(&raw).expect("the reply carries a signal");
            assert_eq!(signal.kind, SignalKind::ConnectResponse);
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn signaling_sent_to_a_pongs_source_reaches_that_world() {
    let b1 = FakeBackend::start(1).await;
    let router = TestRouter::start(&[&b1]).await;
    router.wait_for_network_ids(&[1]).await;

    let client = FakeClient::start().await;
    let pongs = client.request(router.addr).await;
    let (pong_source, packet) = pongs.first().expect("one pong");
    assert!(matches!(packet, ParsedDatagram::Response { .. }));

    // The primary design: signal to the port the pong came from, not to 7551.
    client.send_connect_request(*pong_source, 1).await;

    let (from, raw) = client.recv_datagram().await;
    assert_eq!(from, *pong_source);
    match parse(&raw).expect("the helper returns a parsable datagram") {
        ParsedDatagram::Message {
            sender_id: 1,
            recipient_id,
        } => {
            assert_eq!(recipient_id, client.network_id());
            let signal = message_signal(&raw).expect("the reply carries a signal");
            assert_eq!(signal.kind, SignalKind::ConnectResponse);
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn malformed_datagram_is_ignored() {
    let b1 = FakeBackend::start(1).await;
    let router = TestRouter::start(&[&b1]).await;
    router.wait_for_network_ids(&[1]).await;

    let junk = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    junk.send_to(&[0, 1, 2], router.addr).await.unwrap();

    let client = FakeClient::start().await;
    assert_eq!(client.request(router.addr).await.len(), 1);
}

#[tokio::test]
async fn metrics_report_a_reachable_backend_after_discovery() {
    let backend = FakeBackend::start(7).await;
    let router = TestRouter::start(&[&backend]).await;
    router.wait_for_network_ids(&[7]).await;

    let text = router.metrics_text().await;
    assert!(
        text.contains("rustmine_backend_reachable{backend=\"world-7\",provider=\"static\"} 1"),
        "{text}"
    );
    assert!(
        text.contains("rustmine_provider_ready{provider=\"static\"} 1"),
        "{text}"
    );
    assert!(
        text.contains("rustmine_provider_backends{provider=\"static\"} 1"),
        "{text}"
    );
    assert!(text.contains("rustmine_ready 1"), "{text}");
}
