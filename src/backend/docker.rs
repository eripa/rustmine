//! Docker label provider: maps running containers to backend addresses.

use crate::backend::spec::{BackendProvider, BackendSpec};
use crate::config::DockerConfig;
use async_trait::async_trait;
use bollard::Docker;
use bollard::models::{ContainerInspectResponse, EndpointSettings};
use bollard::query_parameters::ListContainersOptions;
use std::collections::{HashMap, HashSet};

/// Reconciles containers carrying an enable label into backends.
pub struct DockerProvider {
    docker: Docker,
    cfg: DockerConfig,
    last_good: HashMap<String, BackendSpec>,
}

impl DockerProvider {
    /// Connect to the configured Docker socket.
    pub fn new(cfg: DockerConfig) -> anyhow::Result<Self> {
        let socket = cfg.socket.to_string_lossy();
        let docker = Docker::connect_with_unix(&socket, 30, bollard::API_DEFAULT_VERSION)?;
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
            .await?;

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

    let Some(ip) = network_ip(info, cfg) else {
        tracing::warn!(
            container = ?info.name,
            "container has no bridge network address; skipping (host networking cannot share 7551)"
        );
        return None;
    };

    let port = labels
        .get(&cfg.port_label)
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(cfg.port);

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
        address: format!("{ip}:{port}"),
    })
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
