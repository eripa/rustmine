//! Docker label provider: maps running containers to backend addresses.

use crate::backend::spec::{BackendProvider, BackendSpec};
use crate::config::DockerConfig;
use async_trait::async_trait;
use bollard::Docker;
use bollard::models::{ContainerInspectResponse, EndpointSettings};
use bollard::query_parameters::ListContainersOptions;
use std::collections::{HashMap, HashSet};
use std::net::Ipv4Addr;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// Reconciles containers carrying an enable label into backends.
pub struct DockerProvider {
    docker: Docker,
    cfg: DockerConfig,
    last_good: HashMap<String, BackendSpec>,
}

impl DockerProvider {
    /// Connect to the configured Docker socket.
    pub fn new(cfg: DockerConfig) -> anyhow::Result<Self> {
        // Reject rather than repair: `to_string_lossy` would replace invalid
        // bytes with U+FFFD and connect to a path the operator never named.
        let socket = cfg.socket.to_str().ok_or_else(|| {
            anyhow::anyhow!(
                "docker socket path {} is not valid UTF-8",
                cfg.socket.display()
            )
        })?;
        let docker = Docker::connect_with_unix(socket, 30, bollard::API_DEFAULT_VERSION)?;
        Ok(Self {
            docker,
            cfg,
            last_good: HashMap::new(),
        })
    }
}

#[async_trait]
impl BackendProvider for DockerProvider {
    fn name(&self) -> &'static str {
        "docker"
    }

    async fn reconcile(&mut self) -> anyhow::Result<Vec<BackendSpec>> {
        let containers = self
            .docker
            .list_containers(Some(ListContainersOptions::default()))
            .await
            .map_err(|error| anyhow::anyhow!("{error}; {}", socket_diagnosis(&self.cfg.socket)))?;

        let mut specs = Vec::new();
        let mut seen = HashSet::new();

        for container in containers {
            let Some(id) = container.id else { continue };
            seen.insert(id.clone());

            match self.docker.inspect_container(&id, None).await {
                Ok(info) => {
                    if let Some(spec) =
                        resolve_inspect(&mut self.last_good, &id, Some(&info), &self.cfg)
                    {
                        specs.push(spec);
                    }
                }
                Err(error) => {
                    tracing::warn!(
                        container = %id,
                        %error,
                        "container inspect failed; keeping its last good spec"
                    );
                    if let Some(spec) = resolve_inspect(&mut self.last_good, &id, None, &self.cfg) {
                        specs.push(spec);
                    }
                }
            }
        }

        // A container that disappeared may not come back as the same world.
        self.last_good.retain(|id, _| seen.contains(id));

        Ok(specs)
    }
}

/// Group id of a Docker socket, as this process sees it.
///
/// Docker Desktop on macOS serves the socket through its VM, so the group that
/// matters is the one reported inside a container, not the one on the host.
pub fn socket_gid(socket: &Path) -> std::io::Result<u32> {
    Ok(std::fs::metadata(socket)?.gid())
}

/// Explain a failed API call in terms of the socket itself.
///
/// bollard's hyper client reports every connection problem as
/// `client error (Connect)` and drops the underlying [`std::io::Error`], so the
/// one thing the operator needs — permission denied, or a socket that a Docker
/// restart replaced — never reaches the log. Probe the socket directly instead.
pub fn socket_diagnosis(socket: &Path) -> String {
    let Err(error) = std::os::unix::net::UnixStream::connect(socket) else {
        return format!("docker socket {} accepts connections", socket.display());
    };

    let mut message = format!(
        "docker socket {} not connectable: {error}",
        socket.display()
    );
    if let Ok(gid) = socket_gid(socket) {
        message.push_str(&format!("; socket group {gid}"));
        if let Some(groups) = process_groups() {
            message.push_str(&format!(", process groups {groups}"));
        }
    }
    message.push_str("; ");
    message.push_str(match error.kind() {
        std::io::ErrorKind::PermissionDenied => {
            "the router must join the socket's group (Compose: group_add with DOCKER_GID=<socket gid>)"
        }
        std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused => {
            "the socket is missing or was replaced by a Docker restart; recreate the router container with \
             docker compose up -d --force-recreate rustmine"
        }
        _ => "check that Docker is running and the socket is mounted",
    });
    message
}

/// Supplementary groups of this process, from `/proc`, where the kernel exposes them.
fn process_groups() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        let line = status.lines().find(|line| line.starts_with("Groups:"))?;
        Some(line["Groups:".len()..].trim().to_string())
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// Map one inspect result, falling back to the cached spec when inspection failed.
pub fn resolve_inspect(
    last_good: &mut HashMap<String, BackendSpec>,
    id: &str,
    inspected: Option<&ContainerInspectResponse>,
    cfg: &DockerConfig,
) -> Option<BackendSpec> {
    match inspected {
        Some(info) => match spec_from_inspect(info, cfg) {
            Some(spec) => {
                last_good.insert(id.to_string(), spec.clone());
                Some(spec)
            }
            None => {
                last_good.remove(id);
                None
            }
        },
        None => last_good.get(id).cloned(),
    }
}

/// Map one inspected container to a backend, or `None` when it is not a world.
pub fn spec_from_inspect(
    info: &ContainerInspectResponse,
    cfg: &DockerConfig,
) -> Option<BackendSpec> {
    let running = info.state.as_ref().is_some_and(|state| {
        state.running.unwrap_or(false)
            || matches!(
                state.status,
                Some(bollard::models::ContainerStateStatusEnum::RUNNING)
            )
    });
    if !running {
        return None;
    }

    let empty = HashMap::new();
    let labels = info
        .config
        .as_ref()
        .and_then(|config| config.labels.as_ref())
        .unwrap_or(&empty);
    if !labels_enabled(labels, cfg) {
        return None;
    }

    let Some(port) = label_port(labels, cfg) else {
        tracing::warn!(
            container = ?info.name,
            label = %cfg.port_label,
            "invalid or zero port label; skipping container"
        );
        return None;
    };

    // A proxy in front of the container's own address may drop fragmented
    // datagrams, which a ~1.8 KB signaling offer always is. The host's published
    // port does not, so prefer it when the operator asks for it.
    let address = match cfg
        .published_ports
        .then(|| published_address(info, port))
        .flatten()
    {
        Some(host_address) => host_address,
        None => {
            let Some(ip) = network_ip(info, cfg) else {
                tracing::warn!(
                    container = ?info.name,
                    "container has no bridge network address; skipping (host networking cannot share 7551)"
                );
                return None;
            };
            format!("{ip}:{port}")
        }
    };

    let id = info.id.clone()?;
    let name = labels
        .get(&cfg.name_label)
        .cloned()
        .or_else(|| {
            info.name
                .as_deref()
                .map(|name| name.trim_start_matches('/').to_string())
        })
        .unwrap_or_else(|| id.clone());

    Some(BackendSpec {
        provider: "docker".to_string(),
        id,
        name,
        address,
    })
}

/// The port a container's traffic reaches, rejecting an unusable label.
///
/// An absent label falls back to `cfg.port`; a label that is present but not a
/// non-zero `u16` yields `None`, so the caller skips the container rather than
/// silently serving the default port the operator overrode.
fn label_port(labels: &HashMap<String, String>, cfg: &DockerConfig) -> Option<u16> {
    match labels.get(&cfg.port_label) {
        None => Some(cfg.port),
        Some(raw) => raw.parse::<u16>().ok().filter(|port| *port != 0),
    }
}

/// The host address a container publishes `port`/udp on, if any.
///
/// A wildcard bind answers on loopback, which is where a router that shares the
/// host's network namespace looks. A container that publishes on one specific
/// address answers there and nowhere else, so that address has to be used
/// instead. A binding reachable only over IPv6 is skipped: the router is IPv4.
fn published_address(info: &ContainerInspectResponse, port: u16) -> Option<String> {
    let bindings = info
        .network_settings
        .as_ref()?
        .ports
        .as_ref()?
        .get(&format!("{port}/udp"))?
        .as_ref()?;

    let mut specific = None;
    for binding in bindings {
        let Some(host_port) = binding
            .host_port
            .as_deref()
            .and_then(|value| value.parse::<u16>().ok())
        else {
            continue;
        };
        match binding.host_ip.as_deref() {
            None | Some("") | Some("0.0.0.0") | Some("::") => {
                return Some(format!("127.0.0.1:{host_port}"));
            }
            Some(host_ip) if host_ip.parse::<Ipv4Addr>().is_ok() => {
                specific = specific.or_else(|| Some(format!("{host_ip}:{host_port}")));
            }
            Some(_) => {}
        }
    }
    specific
}

/// Match any configured `key=value` enable label.
fn labels_enabled(labels: &HashMap<String, String>, cfg: &DockerConfig) -> bool {
    cfg.labels
        .iter()
        .any(|enabled| match enabled.split_once('=') {
            Some((key, value)) => labels.get(key).is_some_and(|have| have == value),
            None => labels.contains_key(enabled),
        })
}

/// Preferred network's IP, else the first network by name that has one.
fn network_ip(info: &ContainerInspectResponse, cfg: &DockerConfig) -> Option<String> {
    let networks = info.network_settings.as_ref()?.networks.as_ref()?;

    if let Some(preferred) = cfg.network.as_ref()
        && let Some(ip) = networks.get(preferred).and_then(endpoint_ip)
    {
        return Some(ip);
    }

    let mut named: Vec<(&String, &EndpointSettings)> = networks.iter().collect();
    named.sort_by(|left, right| left.0.cmp(right.0));
    named
        .into_iter()
        .find_map(|(_, endpoint)| endpoint_ip(endpoint))
}

fn endpoint_ip(endpoint: &EndpointSettings) -> Option<String> {
    endpoint
        .ip_address
        .as_ref()
        .filter(|ip| !ip.is_empty())
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    use std::path::PathBuf;

    #[test]
    fn a_socket_path_that_is_not_utf8_is_rejected() {
        let cfg = DockerConfig {
            // `\xff` is a valid filename byte on Linux but not valid UTF-8.
            socket: PathBuf::from(OsString::from_vec(b"/run/docker\xff.sock".to_vec())),
            ..DockerConfig::default()
        };

        let err = match DockerProvider::new(cfg) {
            Ok(_) => panic!("a lossy conversion would silently connect to another path"),
            Err(err) => err,
        };
        assert!(
            err.to_string().contains("UTF-8"),
            "the error should name the real problem: {err}"
        );
    }
}
