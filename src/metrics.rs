//! Prometheus metric registry.

use crate::status::Counters;
use prometheus::Encoder;
use std::sync::Arc;

/// Metric label holding the crate version.
const VERSION_LABEL: &str = "version";

/// Prometheus registry plus the counters shared with the router.
pub struct Metrics {
    registry: prometheus::Registry,
    counters: Arc<Counters>,
}

impl Metrics {
    /// Create a registry with process-wide counters.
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
            .register(Box::new(counters.probe_send_errors.clone()))
            .expect("register counter");

        #[cfg(target_os = "linux")]
        registry
            .register(Box::new(
                prometheus::process_collector::ProcessCollector::for_self(),
            ))
            .expect("process collector registers");

        Self { registry, counters }
    }

    /// The counters shared with this registry.
    pub fn counters(&self) -> Arc<Counters> {
        Arc::clone(&self.counters)
    }

    /// Encode the gathered metrics in the Prometheus text format.
    pub fn render(&self) -> String {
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
