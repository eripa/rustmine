//! Minimal HTTP probe for container health checks.
//!
//! The runtime image is distroless, so it carries no curl; this is the only
//! health check the image can run.

use anyhow::{Context, ensure};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(3);

/// GET `url` and require a 200 response.
pub fn check(url: &str) -> anyhow::Result<()> {
    let rest = url
        .strip_prefix("http://")
        .with_context(|| format!("only http:// URLs are supported: {url}"))?;

    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    let address = if authority.contains(':') {
        authority.to_string()
    } else {
        format!("{authority}:80")
    };

    let socket = address
        .to_socket_addrs()?
        .next()
        .with_context(|| format!("{authority} did not resolve"))?;

    let mut stream = TcpStream::connect_timeout(&socket, TIMEOUT)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n"
    )?;

    let mut response = String::new();
    stream.read_to_string(&mut response)?;

    let status = response.lines().next().unwrap_or_default();
    ensure!(status.contains(" 200"), "healthcheck failed: {status}");

    Ok(())
}
