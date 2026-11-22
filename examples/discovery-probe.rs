//! Send one LAN discovery request and report which network IDs answer.
//!
//! ```text
//! cargo run --example discovery-probe -- 255.255.255.255:7551
//! cargo run --example discovery-probe -- 192.168.1.20:7551 192.168.1.5:0
//! ```
//!
//! The first argument is the target (default: the broadcast address on UDP
//! 7551, which is what a Minecraft client sends). The second is the local
//! address to send from; binding a machine's LAN address reproduces a client on
//! that network, which is the only way to prove a router is reachable from it.

use rustmine::nethernet::codec::{MAX_DATAGRAM, ParsedDatagram, encode_request, parse};
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

/// Backends ignore discovery requests from sender 0, so probe as a client would.
const SENDER_ID: u64 = 1;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let target: SocketAddr = args
        .next()
        .unwrap_or_else(|| "255.255.255.255:7551".to_string())
        .parse()?;
    let local = args.next().unwrap_or_else(|| "0.0.0.0:0".to_string());

    let socket = UdpSocket::bind(&local)?;
    socket.set_broadcast(true)?;
    socket.set_read_timeout(Some(Duration::from_millis(1500)))?;
    socket.send_to(&encode_request(SENDER_ID), target)?;
    println!(
        "sent one discovery request to {target} from {}",
        socket.local_addr()?
    );

    let mut buffer = vec![0u8; MAX_DATAGRAM];
    let mut answered = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        let Ok((len, source)) = socket.recv_from(&mut buffer) else {
            break;
        };
        if let Ok(ParsedDatagram::Response {
            sender_id,
            advertisement,
        }) = parse(&buffer[..len])
        {
            if answered.contains(&sender_id) {
                continue;
            }
            println!(
                "pong from {source}: network id {sender_id}, {} advertisement bytes",
                advertisement.len()
            );
            answered.push(sender_id);
        }
        socket.set_read_timeout(Some(Duration::from_millis(200)))?;
    }

    if answered.is_empty() {
        println!("no responses: nothing answered discovery on this path");
        std::process::exit(1);
    }
    println!("{} distinct network ids answered", answered.len());
    Ok(())
}
