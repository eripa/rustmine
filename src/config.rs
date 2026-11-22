//! YAML configuration, defaults, and startup validation.

use anyhow::{Context, bail};
use serde::Deserialize;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Duration;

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

        if self.kubernetes.enabled {
            bail!("the Kubernetes provider is not implemented in this milestone");
        }

        for backend in &self.static_backends {
            if static_backend_points_at_router(backend, self.listen) {
                bail!(
                    "static backend '{}' points at the router itself ({}); \
                     a static entry must be a distinct UDP 7551 listener",
                    backend.name,
                    backend.address
                );
            }
        }

        Ok(())
    }
}

/// True when a static entry is the router's own listener.
fn static_backend_points_at_router(backend: &StaticBackend, listen: SocketAddr) -> bool {
    let Some((host, port)) = backend.address.rsplit_once(':') else {
        return false;
    };
    let Ok(port) = port.parse::<u16>() else {
        return false;
    };
    if port != listen.port() {
        return false;
    }

    let loopback_host = matches!(host, "localhost" | "127.0.0.1" | "::1" | "0.0.0.0");
    let router_host = host
        .parse::<IpAddr>()
        .is_ok_and(|ip| !ip.is_unspecified() && ip == listen.ip());

    loopback_host || router_host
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
