//! YAML configuration, defaults, and startup validation.

use anyhow::{Context, bail};
use serde::Deserialize;
use std::collections::HashSet;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Floor for `probe_interval`, guarding against spinning probe tickers.
const MIN_PROBE_INTERVAL: Duration = Duration::from_millis(10);
/// Ceiling for `probe_interval`.
const MAX_PROBE_INTERVAL: Duration = Duration::from_secs(300);
/// Floor for `docker.interval`, guarding against spinning reconcile tickers.
const MIN_DOCKER_INTERVAL: Duration = Duration::from_millis(100);
/// Ceiling for `docker.interval`.
const MAX_DOCKER_INTERVAL: Duration = Duration::from_secs(300);
/// Floor for `client_ttl`.
const MIN_CLIENT_TTL: Duration = Duration::from_secs(1);
/// Ceiling for `client_ttl`, bounding stale routing entries.
const MAX_CLIENT_TTL: Duration = Duration::from_secs(3600);
/// Ceiling for `unreachable_after`, bounding how long a dead backend is advertised.
const MAX_UNREACHABLE_AFTER: Duration = Duration::from_secs(600);

/// Log output format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogFormat {
    /// Structured JSON, suitable for containers.
    #[default]
    Json,
    /// Human-readable output for a terminal.
    Pretty,
}

/// Root configuration document.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Client-facing NetherNet LAN listener.
    #[serde(default = "default_listen")]
    pub listen: SocketAddr,
    /// Local status/health HTTP listener.
    #[serde(default = "default_status_listen")]
    pub status_listen: SocketAddr,
    /// How often each backend is probed.
    #[serde(default = "default_probe_interval", with = "humantime_serde")]
    pub probe_interval: Duration,
    /// How long a backend may stay silent before it is unadvertised.
    #[serde(default = "default_unreachable_after", with = "humantime_serde")]
    pub unreachable_after: Duration,
    /// Client routing entry lifetime.
    #[serde(default = "default_client_ttl", with = "humantime_serde")]
    pub client_ttl: Duration,
    /// Drop client datagrams from sources outside RFC 1918, loopback,
    /// link-local, and (when `allow_cgnat` is set) the RFC 6598 shared
    /// address space.
    #[serde(default = "default_lan_only")]
    pub lan_only: bool,
    /// Also accept discovery from the RFC 6598 shared address space
    /// (`100.64.0.0/10`): Tailscale and some carrier NATs hand out addresses
    /// there, and they are neither RFC 1918 nor global unicast. Off by
    /// default; only meaningful while `lan_only` is set.
    #[serde(default)]
    pub allow_cgnat: bool,
    /// Log output format.
    #[serde(default)]
    pub log_format: LogFormat,
    /// Docker label provider.
    #[serde(default)]
    pub docker: DockerConfig,
    /// Static backend list.
    #[serde(default, rename = "static")]
    pub static_backends: Vec<StaticBackend>,
    /// Kubernetes provider settings (accepted, rejected when enabled).
    #[serde(default)]
    pub kubernetes: KubernetesConfig,
    /// Optional source address for per-backend sockets on multi-homed hosts.
    #[serde(default)]
    pub advertise_address: Option<IpAddr>,
}

/// Docker label provider settings.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DockerConfig {
    /// Whether the Docker provider reconciles containers.
    #[serde(default)]
    pub enabled: bool,
    /// Docker Engine API socket.
    #[serde(default = "default_docker_socket")]
    pub socket: PathBuf,
    /// Enable labels matched as `key=value`.
    #[serde(default = "default_docker_labels")]
    pub labels: Vec<String>,
    /// How often containers are reconciled.
    #[serde(default = "default_docker_interval", with = "humantime_serde")]
    pub interval: Duration,
    /// Preferred Docker network name.
    #[serde(default)]
    pub network: Option<String>,
    /// Container listening port for NetherNet LAN traffic.
    #[serde(default = "default_backend_port")]
    pub port: u16,
    /// Reach containers through their published host port instead of their
    /// container address.
    ///
    /// Container addresses served by a VM proxy can drop fragmented datagrams,
    /// and a NetherNet offer is about 1.8 KB, so a join fails where a probe
    /// succeeds. Port forwarding carries them, at the cost of one published
    /// port per world. Falls back to the container address when a container
    /// publishes nothing.
    ///
    /// The address is the host's, so the router must share the host's network
    /// namespace: a process on the host, or host networking in a container.
    #[serde(default)]
    pub published_ports: bool,
    /// Label holding a display name override.
    #[serde(default = "default_name_label")]
    pub name_label: String,
    /// Label holding a port override.
    #[serde(default = "default_port_label")]
    pub port_label: String,
}

/// One configured backend address.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StaticBackend {
    /// Display name.
    pub name: String,
    /// `host:port` of the backend's UDP 7551 listener.
    pub address: String,
}

/// Kubernetes provider settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KubernetesConfig {
    /// Reserved; enabling it is a startup error in v1.
    #[serde(default)]
    pub enabled: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            listen: default_listen(),
            status_listen: default_status_listen(),
            probe_interval: default_probe_interval(),
            unreachable_after: default_unreachable_after(),
            client_ttl: default_client_ttl(),
            lan_only: default_lan_only(),
            allow_cgnat: false,
            log_format: LogFormat::default(),
            docker: DockerConfig::default(),
            static_backends: Vec::new(),
            kubernetes: KubernetesConfig::default(),
            advertise_address: None,
        }
    }
}

impl Default for DockerConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            socket: default_docker_socket(),
            labels: default_docker_labels(),
            interval: default_docker_interval(),
            network: None,
            port: default_backend_port(),
            published_ports: false,
            name_label: default_name_label(),
            port_label: default_port_label(),
        }
    }
}

impl Config {
    /// Parse and validate a configuration document.
    pub fn from_yaml(yaml: &str) -> anyhow::Result<Config> {
        let config: Config = serde_yaml_ng::from_str(yaml)?;
        config.validate()?;
        Ok(config)
    }

    /// Read, parse, and validate a configuration file.
    pub fn load(path: &Path) -> anyhow::Result<Config> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading configuration file {}", path.display()))?;
        Config::from_yaml(&text)
    }

    /// Reject configurations this build cannot honor.
    pub fn validate(&self) -> anyhow::Result<()> {
        if !self.listen.is_ipv4() {
            bail!(
                "listen address must be IPv4, got {} (NetherNet LAN discovery is IPv4 only)",
                self.listen
            );
        }

        if let Some(address) = self.advertise_address
            && !address.is_ipv4()
        {
            bail!(
                "advertise_address must be IPv4, got {address} (NetherNet LAN discovery is IPv4 only)"
            );
        }

        if !(MIN_PROBE_INTERVAL..=MAX_PROBE_INTERVAL).contains(&self.probe_interval) {
            bail!(
                "probe_interval must be between {MIN_PROBE_INTERVAL:?} and {MAX_PROBE_INTERVAL:?}, got {:?}",
                self.probe_interval
            );
        }
        if !(MIN_DOCKER_INTERVAL..=MAX_DOCKER_INTERVAL).contains(&self.docker.interval) {
            bail!(
                "docker.interval must be between {MIN_DOCKER_INTERVAL:?} and {MAX_DOCKER_INTERVAL:?}, got {:?}",
                self.docker.interval
            );
        }
        if self.docker.port == 0 {
            bail!("docker.port must be greater than zero");
        }
        if !(MIN_CLIENT_TTL..=MAX_CLIENT_TTL).contains(&self.client_ttl) {
            bail!(
                "client_ttl must be between {MIN_CLIENT_TTL:?} and {MAX_CLIENT_TTL:?}, got {:?}",
                self.client_ttl
            );
        }
        if self.unreachable_after < self.probe_interval {
            bail!(
                "unreachable_after ({:?}) must be at least probe_interval ({:?})",
                self.unreachable_after,
                self.probe_interval
            );
        }
        if self.unreachable_after > MAX_UNREACHABLE_AFTER {
            bail!(
                "unreachable_after must be at most {MAX_UNREACHABLE_AFTER:?}, got {:?}",
                self.unreachable_after
            );
        }

        if self.kubernetes.enabled {
            bail!("the Kubernetes provider is not implemented in this milestone");
        }

        for label in &self.docker.labels {
            let Some((key, _)) = label.split_once('=') else {
                bail!("docker.labels entry '{label}' must be key=value");
            };
            if key.is_empty() {
                bail!("docker.labels entry '{label}' has an empty key; expected key=value");
            }
        }

        let mut names = HashSet::new();
        for backend in &self.static_backends {
            static_backend_target(backend)?;
            // A static backend is keyed by `provider/name`, so two entries
            // sharing a name collapse into one world further downstream and
            // the second silently disappears.
            if !names.insert(backend.name.as_str()) {
                bail!(
                    "static backend name '{}' appears more than once; each world needs its own name",
                    backend.name
                );
            }
            if static_backend_points_at_router(backend, self.listen) {
                bail!(
                    "static backend '{}' points at the router itself ({}); \
                     a static entry must be a distinct UDP 7551 listener",
                    backend.name,
                    backend.address
                );
            }
            if static_backend_is_ipv6(backend) {
                bail!(
                    "static backend '{}' address '{}' is IPv6; the router is IPv4-only",
                    backend.name,
                    backend.address
                );
            }
        }

        Ok(())
    }

    /// Fail when `advertise_address` is not assigned to this host.
    ///
    /// `validate` is side-effect free and checks only the family. This probe
    /// runs at startup, before connectors bind per-backend sockets.
    pub fn check_local_advertise_address(&self) -> anyhow::Result<()> {
        let Some(address) = self.advertise_address else {
            return Ok(());
        };
        std::net::UdpSocket::bind(SocketAddr::new(address, 0))
            .with_context(|| format!("advertise_address {address} is not assigned to this host"))?;
        Ok(())
    }

    /// Operator warnings that do not make the configuration invalid.
    pub fn warnings(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        if !self.status_listen.ip().is_loopback() {
            warnings.push(format!(
                "status_listen {} is not loopback; /status and /metrics have no authentication",
                self.status_listen
            ));
        }
        if !self.lan_only {
            warnings
                .push("lan_only is false; discovery accepts requests from any source".to_string());
        }
        warnings
    }
}

/// Split a static address into host and port, rejecting malformed entries.
fn static_backend_target(backend: &StaticBackend) -> anyhow::Result<(String, u16)> {
    let (host, port) = backend.address.rsplit_once(':').ok_or_else(|| {
        anyhow::anyhow!(
            "static backend '{}' address '{}' must be host:port",
            backend.name,
            backend.address
        )
    })?;

    let port = port
        .parse::<u16>()
        .ok()
        .filter(|port| *port != 0)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "static backend '{}' address '{}' must be host:port with a valid port",
                backend.name,
                backend.address
            )
        })?;

    Ok((host.to_string(), port))
}

/// True when a static entry is the router's own listener.
fn static_backend_points_at_router(backend: &StaticBackend, listen: SocketAddr) -> bool {
    let Ok((host, port)) = static_backend_target(backend) else {
        return false;
    };

    port == listen.port() && (local_host(&host) || router_host(&host, listen))
}

/// True when a static entry names an IPv6 literal.
///
/// The router's sockets are IPv4-only, so such an entry can never be reached.
/// Checked after [`static_backend_points_at_router`], so a bracketed loopback
/// literal still reports that it points at the router.
fn static_backend_is_ipv6(backend: &StaticBackend) -> bool {
    let Ok((host, _)) = static_backend_target(backend) else {
        return false;
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.parse::<std::net::Ipv6Addr>().is_ok()
}

/// Loopback, unspecified, and `localhost` all name the router's own host.
fn local_host(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');

    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => ip.is_loopback() || ip.is_unspecified(),
        Ok(IpAddr::V6(ip)) => ip.is_loopback() || ip.is_unspecified(),
        Err(_) => host.eq_ignore_ascii_case("localhost"),
    }
}

/// True when the host is a specific address the router listens on.
fn router_host(host: &str, listen: SocketAddr) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');

    host.parse::<IpAddr>()
        .is_ok_and(|ip| !ip.is_unspecified() && ip == listen.ip())
}

fn default_listen() -> SocketAddr {
    SocketAddr::from(([0, 0, 0, 0], 7551))
}

fn default_status_listen() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 9101))
}

fn default_probe_interval() -> Duration {
    Duration::from_secs(1)
}

fn default_unreachable_after() -> Duration {
    Duration::from_secs(3)
}

fn default_client_ttl() -> Duration {
    Duration::from_secs(300)
}

fn default_lan_only() -> bool {
    true
}

fn default_docker_socket() -> PathBuf {
    PathBuf::from("/var/run/docker.sock")
}

fn default_docker_labels() -> Vec<String> {
    vec![
        "rustmine.enable=true".to_string(),
        "manymine.enable=true".to_string(),
    ]
}

fn default_docker_interval() -> Duration {
    Duration::from_secs(2)
}

fn default_backend_port() -> u16 {
    7551
}

fn default_name_label() -> String {
    "rustmine.name".to_string()
}

fn default_port_label() -> String {
    "rustmine.port".to_string()
}
