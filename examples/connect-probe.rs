//! Ask one world for its discovery response, then send it a UDP CONNECTREQUEST.
//!
//! ```text
//! cargo run --example connect-probe -- 192.168.1.20:7551
//! cargo run --example connect-probe -- 192.168.1.20:7551 4242 1800
//! ```
//!
//! Reports whether the world answers signaling over UDP at all, which is what
//! the router relays. A world that prints its advertisement but never answers
//! the connect request cannot complete a join through the router. The third
//! argument pads the offer: a real client's offer is around 1.8 KB and therefore
//! fragmented, so compare a small offer with a large one on the same path.

use rustmine::nethernet::codec::{
    MAX_DATAGRAM, ParsedDatagram, encode_message, encode_request, message_signal, parse,
};
use rustmine::nethernet::message::{Signal, SignalKind};
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

/// Sender ID for discovery; backends ignore requests from sender 0.
const DISCOVERY_SENDER_ID: u64 = 1;
/// Sender ID the probe uses for itself.
const DEFAULT_CLIENT_ID: u64 = 4242;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let world: SocketAddr = args
        .next()
        .ok_or("usage: connect-probe <world-host:port> [client-id] [offer-size]")?
        .parse()?;
    let client_id: u64 = match args.next() {
        Some(value) => value.parse()?,
        None => DEFAULT_CLIENT_ID,
    };
    let offer_size: usize = match args.next() {
        Some(value) => value.parse()?,
        None => 0,
    };

    let socket = UdpSocket::bind("0.0.0.0:0")?;
    socket.set_read_timeout(Some(Duration::from_millis(1500)))?;
    let mut buffer = vec![0u8; MAX_DATAGRAM];

    socket.send_to(&encode_request(DISCOVERY_SENDER_ID), world)?;
    let world_id = loop {
        let (len, source) = socket.recv_from(&mut buffer)?;
        if let Ok(ParsedDatagram::Response { sender_id, .. }) = parse(&buffer[..len]) {
            println!("discovery response from {source}: network id {sender_id}");
            break sender_id;
        }
    };

    let offer = build_offer(offer_size);
    let request = Signal {
        kind: SignalKind::ConnectRequest,
        connection_id: 1,
        payload: offer.clone(),
    };
    let datagram = encode_message(client_id, world_id, &request).expect("handshake message fits");
    socket.send_to(&datagram, world)?;
    println!(
        "sent CONNECTREQUEST to {world} as network id {client_id}: {}-byte offer, {}-byte datagram",
        offer.len(),
        datagram.len()
    );

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut answered = 0;
    while Instant::now() < deadline {
        let Ok((len, source)) = socket.recv_from(&mut buffer) else {
            continue;
        };
        match parse(&buffer[..len]) {
            Ok(ParsedDatagram::Message {
                sender_id,
                recipient_id,
            }) => {
                let (kind, payload_len) = match message_signal(&buffer[..len]) {
                    Some(signal) => (signal.kind.as_str(), signal.payload.len()),
                    None => ("unreadable payload", 0),
                };
                println!(
                    "reply from {source}: {kind} ({sender_id} → {recipient_id}), payload {payload_len} bytes"
                );
                answered += 1;
            }
            Ok(ParsedDatagram::Response { .. }) => {}
            Err(error) => {
                println!(
                    "parse error ({error:?}) on {len} bytes from {source}: {}",
                    hex_of(&buffer[..len])
                );
                match rustmine::nethernet::crypto::open(&buffer[..len]) {
                    Ok(plaintext) => {
                        println!(
                            "  plaintext ({} bytes): {}",
                            plaintext.len(),
                            hex_of(&plaintext)
                        );
                        println!("  as text: {:?}", String::from_utf8_lossy(&plaintext));
                    }
                    Err(error) => println!("  cannot decrypt: {error:?}"),
                }
            }
            Ok(ParsedDatagram::Request { .. }) => {
                println!("unexpected request from {source}");
            }
        }
    }

    if answered == 0 {
        println!("no signaling reply: this world does not answer UDP CONNECTREQUEST");
        std::process::exit(1);
    }
    println!("{answered} signaling replies");
    Ok(())
}

/// Lowercase hex, for eyeballing a datagram that did not parse.
fn hex_of(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A syntactically reasonable SDP offer, padded to `size` bytes with plausible
/// attribute lines. Real client offers are roughly 1.8 KB.
fn build_offer(size: usize) -> String {
    let mut offer = String::from("v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n");
    let mut line = 0;
    while offer.len() < size {
        offer.push_str(&format!("a=x-{line}:{}", "x".repeat(32)));
        offer.push_str("\r\n");
        line += 1;
    }
    offer
}
