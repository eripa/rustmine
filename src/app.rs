//! Application assembly: providers, connectors, discovery, status, shutdown.

use crate::backend::connector::{
    ConnectorCommand, ConnectorConfig, ConnectorHandle, NetworkIndex, spawn_connector,
};
use crate::backend::docker::DockerProvider;
use crate::backend::registry::{ReconcileOutcome, Registry};
use crate::backend::spec::{BackendProvider, BackendSpec};
use crate::backend::static_list::StaticProvider;
use crate::config::Config;
use crate::metrics::Metrics;
use crate::router::client_table::ClientTable;
use crate::router::discovery::{DiscoveryConfig, DiscoveryHandle, spawn_discovery_listener};
use crate::status::{
    BackendStatus, Counters, LifecycleEvent, ProviderStatus, StatusState, backend_changes,
    spawn_status_server,
};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{RwLock, watch};
use tokio::time::interval;

/// Default per-source discovery request rate.
const DISCOVERY_RATE_PER_SEC: u32 = 20;
/// Default per-source discovery burst.
const DISCOVERY_BURST: u32 = 40;
/// Maximum clients tracked for relay.
const CLIENT_TABLE_CAPACITY: usize = 4096;
/// Client table cleanup period.
const CLEANUP_PERIOD: Duration = Duration::from_secs(30);
/// Status snapshot refresh period.
const STATUS_REFRESH_PERIOD: Duration = Duration::from_secs(1);

/// The assembled router.
pub struct App {
    config: Config,
    shared: Shared,
    discovery: DiscoveryHandle,
    providers: Vec<ProviderRuntime>,
}

struct ProviderRuntime {
    provider: Box<dyn BackendProvider>,
    interval: Option<Duration>,
}

#[derive(Clone)]
struct Shared {
    clients: Arc<ClientTable>,
    index: NetworkIndex,
    connectors: Arc<RwLock<HashMap<String, ConnectorHandle>>>,
    specs: Arc<RwLock<HashMap<String, BackendSpec>>>,
    counters: Arc<Counters>,
    status: StatusState,
    connector_cfg: ConnectorConfig,
    listen: SocketAddr,
    registry: Arc<Mutex<Registry>>,
    reconciled: Arc<Mutex<HashSet<String>>>,
    provider_names: Arc<Vec<String>>,
    /// Serialises status refreshes; see `refresh_status`.
    refresh_lock: Arc<tokio::sync::Mutex<()>>,
}

impl App {
    /// Bind the listeners and prepare providers.
    pub fn build(config: Config) -> anyhow::Result<App> {
        config.check_local_advertise_address()?;
        let metrics = Arc::new(Metrics::new());
        let counters = metrics.counters();
        let clients = Arc::new(ClientTable::new(config.client_ttl, CLIENT_TABLE_CAPACITY));
        let index: NetworkIndex = Arc::new(RwLock::new(HashMap::new()));
        let connectors = Arc::new(RwLock::new(HashMap::new()));
        let specs = Arc::new(RwLock::new(HashMap::new()));

        let connector_cfg = ConnectorConfig {
            probe_interval: config.probe_interval,
            unreachable_after: config.unreachable_after,
            advertise_address: config.advertise_address,
        };

        let discovery = spawn_discovery_listener(
            DiscoveryConfig {
                listen: config.listen,
                rate_limit_per_sec: DISCOVERY_RATE_PER_SEC,
                rate_limit_burst: DISCOVERY_BURST,
                unreachable_after: config.unreachable_after,
                lan_only: config.lan_only,
                allow_cgnat: config.allow_cgnat,
            },
            Arc::clone(&connectors),
            Arc::clone(&index),
            Arc::clone(&counters),
        )?;

        let status = StatusState::new(config.listen, Arc::clone(&metrics));
        let (providers, provider_names) = build_providers(&config)?;

        let shared = Shared {
            clients,
            index,
            connectors,
            specs,
            counters,
            status,
            connector_cfg,
            listen: config.listen,
            registry: Arc::new(Mutex::new(Registry::new())),
            reconciled: Arc::new(Mutex::new(HashSet::new())),
            provider_names: Arc::new(provider_names),
            refresh_lock: Arc::new(tokio::sync::Mutex::new(())),
        };

        Ok(App {
            config,
            shared,
            discovery,
            providers,
        })
    }

    /// Serve until `shutdown` resolves, then stop every task.
    pub async fn run(self, shutdown: impl Future<Output = ()>) -> anyhow::Result<()> {
        let status_task =
            spawn_status_server(self.config.status_listen, self.shared.status.clone())?;
        let (stop, stop_rx) = watch::channel(false);

        let mut provider_tasks = Vec::new();
        for runtime in self.providers {
            let shared = self.shared.clone();
            let mut stop_rx = stop_rx.clone();
            provider_tasks.push(tokio::spawn(async move {
                run_provider(runtime, shared, &mut stop_rx).await;
            }));
        }

        let cleanup_task = {
            let clients = Arc::clone(&self.shared.clients);
            let mut stop_rx = stop_rx.clone();
            tokio::spawn(async move {
                let mut ticker = interval(CLEANUP_PERIOD);
                loop {
                    tokio::select! {
                        _ = ticker.tick() => clients.cleanup(Instant::now()),
                        _ = stop_rx.changed() => break,
                    }
                }
            })
        };

        // Static-only configurations reconcile once, so without a ticker the
        // snapshot would never show a probe result.
        let status_refresh_task = {
            let shared = self.shared.clone();
            let mut stop_rx = stop_rx.clone();
            tokio::spawn(async move {
                let mut ticker = interval(STATUS_REFRESH_PERIOD);
                loop {
                    tokio::select! {
                        _ = ticker.tick() => refresh_status(&shared).await,
                        _ = stop_rx.changed() => break,
                    }
                }
            })
        };

        shutdown.await;
        let _ = stop.send(true);

        let handles: Vec<ConnectorHandle> = self
            .shared
            .connectors
            .read()
            .await
            .values()
            .cloned()
            .collect();
        for handle in handles {
            let _ = handle.tx.send(ConnectorCommand::Shutdown).await;
        }
        let _ = self.discovery.shutdown.send(true);

        for task in provider_tasks {
            let _ = task.await;
        }
        cleanup_task.abort();
        status_refresh_task.abort();
        status_task.abort();

        Ok(())
    }
}

/// Reconcile every enabled provider once and return the union.
///
/// Used by `rustmine show-backends`; it starts no connectors and no listeners.
pub async fn list_backends(config: &Config) -> anyhow::Result<Vec<BackendSpec>> {
    let (mut providers, _) = build_providers(config)?;
    let mut registry = Registry::new();
    // Nothing is registered here, so these counters only serve reconcile.
    let counters = Counters::new();

    for runtime in &mut providers {
        let name = runtime.provider.name();
        match runtime.provider.reconcile().await {
            Ok(specs) => {
                registry.reconcile(name, specs, &counters);
            }
            Err(error) => {
                tracing::warn!(provider = name, %error, "provider reconcile failed");
            }
        }
    }

    Ok(registry.all())
}

/// Build one provider per enabled source, static first.
fn build_providers(config: &Config) -> anyhow::Result<(Vec<ProviderRuntime>, Vec<String>)> {
    let static_specs = config
        .static_backends
        .iter()
        .map(|backend| BackendSpec {
            provider: "static".to_string(),
            id: backend.name.clone(),
            name: backend.name.clone(),
            address: backend.address.clone(),
        })
        .collect();

    let mut providers = vec![ProviderRuntime {
        provider: Box::new(StaticProvider::new(static_specs)),
        interval: None,
    }];
    let mut names = vec!["static".to_string()];

    if config.docker.enabled {
        providers.push(ProviderRuntime {
            provider: Box::new(DockerProvider::new(config.docker.clone())?),
            interval: Some(config.docker.interval),
        });
        names.push("docker".to_string());
    }

    Ok((providers, names))
}

async fn run_provider(
    mut runtime: ProviderRuntime,
    shared: Shared,
    stop: &mut watch::Receiver<bool>,
) {
    match runtime.interval {
        None => reconcile_once(runtime.provider.as_mut(), &shared).await,
        Some(period) => {
            let mut ticker = interval(period);
            loop {
                tokio::select! {
                    _ = ticker.tick() => reconcile_once(runtime.provider.as_mut(), &shared).await,
                    _ = stop.changed() => break,
                }
            }
        }
    }
}

async fn reconcile_once(provider: &mut dyn BackendProvider, shared: &Shared) {
    let name = provider.name();

    match provider.reconcile().await {
        Ok(specs) => {
            let outcome = shared
                .registry
                .lock()
                .expect("registry lock poisoned")
                .reconcile(name, specs, &shared.counters);
            apply_outcome(shared, &outcome).await;
            shared
                .reconciled
                .lock()
                .expect("reconciled lock poisoned")
                .insert(name.to_string());
        }
        Err(error) => {
            shared
                .counters
                .provider_reconcile_errors
                .with_label_values(&[name])
                .inc();
            tracing::warn!(
                provider = name,
                %error,
                "provider reconcile failed; keeping the last good set"
            );
        }
    }

    refresh_status(shared).await;
}

async fn apply_outcome(shared: &Shared, outcome: &ReconcileOutcome) {
    for spec in &outcome.removed {
        let key = backend_key(spec);
        let previous = shared.connectors.write().await.remove(&key);
        if let Some(previous) = previous {
            let _ = previous.tx.send(ConnectorCommand::Shutdown).await;
        }
        shared.specs.write().await.remove(&key);
        shared.index.write().await.retain(|_, owner| owner != &key);
    }

    for spec in outcome.added.iter().chain(outcome.updated.iter()) {
        let key = backend_key(spec);

        if refuses_self_reference(spec, shared.listen).await {
            tracing::error!(
                backend = %spec.address,
                "static backend points at this router; refusing to probe it"
            );
            shared.specs.write().await.remove(&key);
            continue;
        }

        let previous = shared.connectors.write().await.remove(&key);
        if let Some(previous) = previous {
            let _ = previous.tx.send(ConnectorCommand::Shutdown).await;
        }

        match spawn_connector(
            spec.clone(),
            shared.connector_cfg.clone(),
            Arc::clone(&shared.clients),
            Arc::clone(&shared.index),
            Arc::clone(&shared.counters),
        )
        .await
        {
            Ok(handle) => {
                shared.connectors.write().await.insert(key.clone(), handle);
                shared.specs.write().await.insert(key, spec.clone());
            }
            Err(error) => {
                shared
                    .counters
                    .connector_start_errors
                    .with_label_values(&[&spec.provider])
                    .inc();
                tracing::warn!(
                    backend = %spec.address,
                    %error,
                    "could not start connector for backend"
                );
                shared.specs.write().await.remove(&key);
            }
        }
    }
}

async fn refresh_status(shared: &Shared) {
    // Callers here are the status ticker plus one per provider task (each
    // `reconcile_once` ends with a refresh). Each pass is a read-modify-write of
    // the published snapshot, so overlapping passes would diff against the same
    // previous snapshot and log one lifecycle edge twice. Hold the guard across
    // the whole refresh; take no other lock first.
    let _refresh = shared.refresh_lock.lock().await;

    let now = Instant::now();
    let previous = shared.status.snapshot();
    let specs = shared.specs.read().await.clone();
    let connectors = shared.connectors.read().await.clone();
    let backends = collect_backends(
        &specs,
        &connectors,
        shared.connector_cfg.unreachable_after,
        now,
    )
    .await;

    for change in backend_changes(&previous.backends, &backends) {
        let message = match change.event {
            LifecycleEvent::Added => "backend added",
            LifecycleEvent::Removed => "backend removed",
        };
        tracing::info!(
            backend = %change.backend,
            provider = %change.provider,
            address = %change.address,
            network_id = change.network_id.as_deref().unwrap_or(""),
            event = change.event.as_str(),
            reason = change.reason.as_str(),
            "{message}"
        );
    }

    let reconciled = shared
        .reconciled
        .lock()
        .expect("reconciled lock poisoned")
        .clone();

    let metrics = shared.status.metrics();
    let (ready, providers) =
        publish_health(&metrics, &shared.provider_names, &reconciled, &backends);

    shared.status.set_providers(providers);
    shared.status.set_backends(backends);
    shared.status.set_ready(ready);
}

/// Derive provider status and readiness, and publish them as gauges.
pub fn publish_health(
    metrics: &Metrics,
    provider_names: &[String],
    reconciled: &HashSet<String>,
    backends: &[BackendStatus],
) -> (bool, Vec<ProviderStatus>) {
    let providers: Vec<ProviderStatus> = provider_names
        .iter()
        .map(|name| ProviderStatus {
            name: name.clone(),
            ok: reconciled.contains(name),
            backends: backends
                .iter()
                .filter(|backend| &backend.provider == name)
                .count(),
        })
        .collect();

    let ready = provider_names.iter().all(|name| reconciled.contains(name));
    metrics.set_health(ready, &providers, backends);

    (ready, providers)
}

/// Snapshot every connector for `/status`.
pub async fn collect_backends(
    specs: &HashMap<String, BackendSpec>,
    connectors: &HashMap<String, ConnectorHandle>,
    unreachable_after: Duration,
    now: Instant,
) -> Vec<BackendStatus> {
    let mut backends = Vec::with_capacity(specs.len());

    for (key, spec) in specs {
        let Some(handle) = connectors.get(key) else {
            continue;
        };
        let state = handle.state().read().await.clone();

        backends.push(BackendStatus {
            name: spec.name.clone(),
            provider: spec.provider.clone(),
            address: spec.address.clone(),
            network_id: state.network_id.map(|id| id.to_string()),
            reachable: handle.is_reachable(now, unreachable_after).await,
            last_seen_ms: state
                .last_seen
                .map(|seen| now.saturating_duration_since(seen).as_millis() as u64),
            advertisement: None,
        });
    }

    backends.sort_by(|left, right| left.name.cmp(&right.name));
    backends
}

/// True when a provider's entry must be refused because it names the router.
///
/// Only static entries are refused. `Config::validate` already rejects them as a
/// configuration error, and a Docker backend may legitimately sit on an address
/// the router's network namespace treats as local: under Docker Desktop's host
/// networking every bridge address is bound to the VM's namespace, so the bind
/// probe in [`is_self_referential`] cannot tell a world from the router there.
async fn refuses_self_reference(spec: &BackendSpec, listen: SocketAddr) -> bool {
    spec.provider == "static" && is_self_referential(&spec.address, listen).await
}

fn backend_key(spec: &BackendSpec) -> String {
    format!("{}/{}", spec.provider, spec.id)
}

/// True when `address` names this host on the router's own listening port.
///
/// Binding a socket to an address only succeeds when the address is assigned
/// locally, which catches LAN aliases and hostnames a string comparison cannot.
async fn is_self_referential(address: &str, listen: SocketAddr) -> bool {
    let resolved = match address.parse::<SocketAddr>() {
        Ok(addr) => Some(addr),
        // Resolve asynchronously: a hostname whose lookup takes seconds must
        // not pin a runtime worker for the length of the resolver timeout.
        Err(_) => tokio::net::lookup_host(address)
            .await
            .ok()
            .and_then(|mut addrs| addrs.next()),
    };

    let Some(addr) = resolved else { return false };
    if addr.port() != listen.port() {
        return false;
    }

    std::net::UdpSocket::bind(SocketAddr::new(addr.ip(), 0)).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn self_reference_is_detected_for_local_addresses_on_the_listen_port() {
        let listen: SocketAddr = "0.0.0.0:7551".parse().unwrap();

        assert!(is_self_referential("127.0.0.2:7551", listen).await);
        assert!(!is_self_referential("127.0.0.2:7552", listen).await);
        assert!(!is_self_referential("192.0.2.10:7551", listen).await);
    }

    #[tokio::test]
    async fn a_hostname_for_this_host_is_detected_without_blocking() {
        let listen: SocketAddr = "0.0.0.0:7551".parse().unwrap();

        // The hostname path must resolve without blocking the runtime; this is
        // the case that used to call std::net::ToSocketAddrs inline.
        assert!(is_self_referential("localhost:7551", listen).await);
    }

    #[tokio::test]
    async fn only_static_entries_are_refused_as_self_referential() {
        let listen: SocketAddr = "0.0.0.0:7551".parse().unwrap();
        let discovered = BackendSpec {
            provider: "docker".to_string(),
            id: "abc".to_string(),
            name: "world-a".to_string(),
            address: "127.0.0.2:7551".to_string(),
        };

        assert!(
            !refuses_self_reference(&discovered, listen).await,
            "a discovered backend on a locally bound address must still be probed"
        );

        let configured = BackendSpec {
            provider: "static".to_string(),
            ..discovered
        };
        assert!(refuses_self_reference(&configured, listen).await);
    }

    #[tokio::test]
    async fn a_removed_backend_loses_its_connector_and_its_route() {
        // The removal half of `apply_outcome`. Nothing else in the suite
        // drives it: the static provider never reconciles twice, and the
        // Docker tests use a fake socket, so a backend leaving its provider
        // was only covered at the registry level, never through the connector
        // and index the router actually reads.
        let config = Config {
            listen: "127.0.0.1:0".parse().unwrap(),
            ..Config::default()
        };
        let app = App::build(config).expect("builds");
        let shared = app.shared.clone();

        let world = BackendSpec {
            provider: "docker".to_string(),
            id: "abc".to_string(),
            name: "world".to_string(),
            address: "127.0.0.1:9".to_string(),
        };
        let key = backend_key(&world);

        let outcome = shared
            .registry
            .lock()
            .expect("registry lock poisoned")
            .reconcile("docker", vec![world.clone()], &shared.counters);
        apply_outcome(&shared, &outcome).await;

        assert!(
            shared.connectors.read().await.contains_key(&key),
            "the added world needs a connector"
        );
        // Pretend the connector answered and claimed a network id.
        shared.index.write().await.insert(4242, key.clone());

        let outcome = shared
            .registry
            .lock()
            .expect("registry lock poisoned")
            .reconcile("docker", Vec::new(), &shared.counters);
        assert_eq!(outcome.removed.len(), 1, "the provider dropped the world");
        apply_outcome(&shared, &outcome).await;

        assert!(
            !shared.connectors.read().await.contains_key(&key),
            "a removed world must lose its connector"
        );
        assert!(
            !shared.specs.read().await.contains_key(&key),
            "a removed world must leave the status snapshot"
        );
        assert!(
            !shared.index.read().await.contains_key(&4242),
            "a client signal for a removed world must not route anywhere"
        );
    }
}
