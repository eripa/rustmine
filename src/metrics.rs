//! Prometheus metric registry.

use crate::status::{BackendStatus, Counters, ProviderStatus};
use prometheus::Encoder;
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// Metric label holding the crate version.
const VERSION_LABEL: &str = "version";

/// Label values currently exposed as health series.
#[derive(Debug, Default)]
struct Published {
    /// `(backend, provider)` pairs with a reachable gauge.
    backends: HashSet<(String, String)>,
    /// Provider names with readiness gauges.
    providers: HashSet<String>,
}

/// Prometheus registry plus the counters shared with the router.
pub struct Metrics {
    registry: prometheus::Registry,
    counters: Arc<Counters>,
    ready: prometheus::IntGauge,
    provider_ready: prometheus::IntGaugeVec,
    provider_backends: prometheus::IntGaugeVec,
    backend_reachable: prometheus::IntGaugeVec,
    backend_last_seen: prometheus::GaugeVec,
    published: Mutex<Published>,
}

impl Metrics {
    /// Create a registry with per-instance counters.
    pub fn new() -> Self {
        Self::with_counters(Arc::new(Counters::default()))
    }

    /// Create a registry over `counters`.
    pub fn with_counters(counters: Arc<Counters>) -> Self {
        let registry = prometheus::Registry::new();

        let build_info = prometheus::IntGaugeVec::new(
            prometheus::Opts::new("rustmine_build_info", "Build information."),
            &[VERSION_LABEL],
        )
        .expect("valid rustmine_build_info descriptor");
        build_info
            .with_label_values(&[env!("CARGO_PKG_VERSION")])
            .set(1);
        registry
            .register(Box::new(build_info))
            .expect("rustmine_build_info registers");

        registry
            .register(Box::new(counters.discovery_requests.clone()))
            .expect("register counter");
        registry
            .register(Box::new(counters.responses_sent.clone()))
            .expect("register counter");
        registry
            .register(Box::new(counters.signals_forwarded.clone()))
            .expect("register counter");
        registry
            .register(Box::new(counters.dropped_vec().clone()))
            .expect("register counter");
        registry
            .register(Box::new(counters.provider_reconcile_errors.clone()))
            .expect("register counter");
        registry
            .register(Box::new(counters.connector_start_errors.clone()))
            .expect("register counter");
        registry
            .register(Box::new(counters.backend_address_conflicts.clone()))
            .expect("register counter");
        registry
            .register(Box::new(counters.network_id_conflicts.clone()))
            .expect("register counter");
        registry
            .register(Box::new(counters.client_id_conflicts.clone()))
            .expect("register counter");
        registry
            .register(Box::new(counters.probe_send_errors.clone()))
            .expect("register counter");

        #[cfg(target_os = "linux")]
        registry
            .register(Box::new(
                prometheus::process_collector::ProcessCollector::for_self(),
            ))
            .expect("process collector registers");

        let ready = prometheus::IntGauge::new(
            "rustmine_ready",
            "Whether every provider has reconciled at least once.",
        )
        .expect("valid rustmine_ready descriptor");
        let provider_ready = prometheus::IntGaugeVec::new(
            prometheus::Opts::new(
                "rustmine_provider_ready",
                "Whether a provider has reconciled at least once.",
            ),
            &["provider"],
        )
        .expect("valid rustmine_provider_ready descriptor");
        let provider_backends = prometheus::IntGaugeVec::new(
            prometheus::Opts::new(
                "rustmine_provider_backends",
                "Backends a provider last reported.",
            ),
            &["provider"],
        )
        .expect("valid rustmine_provider_backends descriptor");
        let backend_reachable = prometheus::IntGaugeVec::new(
            prometheus::Opts::new(
                "rustmine_backend_reachable",
                "Whether a backend is currently advertised.",
            ),
            &["backend", "provider"],
        )
        .expect("valid rustmine_backend_reachable descriptor");
        let backend_last_seen = prometheus::GaugeVec::new(
            prometheus::Opts::new(
                "rustmine_backend_last_seen_timestamp_seconds",
                "Seconds since the Unix epoch when a backend last answered.",
            ),
            &["backend", "provider"],
        )
        .expect("valid rustmine_backend_last_seen_timestamp_seconds descriptor");

        for gauge in [
            registry.register(Box::new(ready.clone())),
            registry.register(Box::new(provider_ready.clone())),
            registry.register(Box::new(provider_backends.clone())),
            registry.register(Box::new(backend_reachable.clone())),
            registry.register(Box::new(backend_last_seen.clone())),
        ] {
            gauge.expect("health gauge registers");
        }

        Self {
            registry,
            counters,
            ready,
            provider_ready,
            provider_backends,
            backend_reachable,
            backend_last_seen,
            published: Mutex::new(Published::default()),
        }
    }

    /// The counters shared with this registry.
    pub fn counters(&self) -> Arc<Counters> {
        Arc::clone(&self.counters)
    }

    /// Publish the health snapshot, dropping series for what disappeared.
    pub fn set_health(
        &self,
        ready: bool,
        providers: &[ProviderStatus],
        backends: &[BackendStatus],
    ) {
        let mut published = self
            .published
            .lock()
            .expect("published metrics lock poisoned");

        self.ready.set(if ready { 1 } else { 0 });

        let mut seen_providers = HashSet::with_capacity(providers.len());
        for provider in providers {
            let labels = [provider.name.as_str()];
            self.provider_ready
                .with_label_values(&labels)
                .set(if provider.ok { 1 } else { 0 });
            self.provider_backends
                .with_label_values(&labels)
                .set(provider.backends as i64);
            seen_providers.insert(provider.name.clone());
        }
        for name in published.providers.difference(&seen_providers) {
            self.provider_ready.remove_label_values(&[name]).ok();
            self.provider_backends.remove_label_values(&[name]).ok();
        }

        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0.0, |since| since.as_secs_f64());

        let mut seen_backends = HashSet::with_capacity(backends.len());
        for backend in backends {
            let labels = [backend.name.as_str(), backend.provider.as_str()];
            self.backend_reachable
                .with_label_values(&labels)
                .set(if backend.reachable { 1 } else { 0 });
            match backend.last_seen_ms {
                Some(last_seen_ms) => self
                    .backend_last_seen
                    .with_label_values(&labels)
                    .set(now - last_seen_ms as f64 / 1000.0),
                None => {
                    self.backend_last_seen.remove_label_values(&labels).ok();
                }
            }
            seen_backends.insert((backend.name.clone(), backend.provider.clone()));
        }
        for (name, provider) in published.backends.difference(&seen_backends) {
            self.backend_reachable
                .remove_label_values(&[name, provider])
                .ok();
            self.backend_last_seen
                .remove_label_values(&[name, provider])
                .ok();
        }

        published.providers = seen_providers;
        published.backends = seen_backends;
    }

    /// Encode the gathered metrics in the Prometheus text format.
    pub fn render(&self) -> String {
        let _published = self.published.lock().expect("metrics lock poisoned");
        let encoder = prometheus::TextEncoder::new();
        let mut buffer = Vec::new();
        encoder
            .encode(&self.registry.gather(), &mut buffer)
            .expect("encoding metrics into a buffer cannot fail");
        String::from_utf8(buffer).expect("Prometheus text encoding is UTF-8")
    }
}

impl Default for Metrics {
    fn default() -> Self {
        Self::new()
    }
}
