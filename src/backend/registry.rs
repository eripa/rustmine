//! Unions provider results into one backend set.

use crate::backend::spec::BackendSpec;
use crate::status::Counters;
use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;

/// What one reconcile changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReconcileOutcome {
    /// Backends that appeared.
    pub added: Vec<BackendSpec>,
    /// Backends that disappeared.
    pub removed: Vec<BackendSpec>,
    /// Backends whose name or address changed.
    pub updated: Vec<BackendSpec>,
}

/// The union of every provider's last good reconcile.
#[derive(Debug, Default)]
pub struct Registry {
    /// Keyed by `provider/id`, so iteration order is stable.
    entries: BTreeMap<String, BackendSpec>,
}

impl Registry {
    /// An empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Replace `provider`'s contribution with `specs`.
    ///
    /// The first backend to claim an address wins; a later one is dropped and
    /// logged. Provider failures are handled by the caller, which simply does
    /// not reconcile.
    pub fn reconcile(
        &mut self,
        provider: &str,
        specs: Vec<BackendSpec>,
        counters: &Counters,
    ) -> ReconcileOutcome {
        let mut outcome = ReconcileOutcome::default();

        let desired: BTreeMap<String, BackendSpec> = specs
            .into_iter()
            .map(|mut spec| {
                spec.provider = provider.to_string();
                (spec.id.clone(), spec)
            })
            .collect();

        // Addresses already held by other providers stay reserved. Compare
        // endpoint identity, not spelling: two entries that name the same
        // listener must not each get a connector.
        let mut used: BTreeSet<String> = self
            .entries
            .values()
            .filter(|spec| spec.provider != provider)
            .map(|spec| address_key(&spec.address))
            .collect();

        let mut accepted: BTreeMap<String, BackendSpec> = BTreeMap::new();
        for (id, spec) in desired {
            if !used.insert(address_key(&spec.address)) {
                counters
                    .backend_address_conflicts
                    .with_label_values(&[provider])
                    .inc();
                tracing::warn!(
                    provider,
                    id = %id,
                    address = %spec.address,
                    "two backends resolve to the same address; keeping the first"
                );
                continue;
            }
            accepted.insert(key(provider, &id), spec);
        }

        let stale: Vec<String> = self
            .entries
            .iter()
            .filter(|(key, spec)| spec.provider == provider && !accepted.contains_key(*key))
            .map(|(key, _)| key.clone())
            .collect();
        for key in stale {
            if let Some(spec) = self.entries.remove(&key) {
                outcome.removed.push(spec);
            }
        }

        for (key, spec) in accepted {
            match self.entries.get(&key) {
                Some(existing) if *existing == spec => {}
                Some(_) => {
                    outcome.updated.push(spec.clone());
                    self.entries.insert(key, spec);
                }
                None => {
                    outcome.added.push(spec.clone());
                    self.entries.insert(key, spec);
                }
            }
        }

        outcome
    }

    /// Every backend, in stable key order.
    pub fn all(&self) -> Vec<BackendSpec> {
        self.entries.values().cloned().collect()
    }
}

fn key(provider: &str, id: &str) -> String {
    format!("{provider}/{id}")
}

/// The endpoint identity used to decide whether two backends are the same.
///
/// Hosts are case-insensitive, so `World.local:7551` and `world.local:7551`
/// name one endpoint, and a literal address is compared in canonical form.
/// Name resolution is deliberately not attempted: this runs on every
/// reconcile and must not do I/O.
fn address_key(address: &str) -> String {
    if let Ok(parsed) = address.parse::<SocketAddr>() {
        return parsed.to_string();
    }

    match address.rsplit_once(':') {
        Some((host, port)) => format!("{}:{port}", host.to_ascii_lowercase()),
        None => address.to_ascii_lowercase(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::Counters;

    fn spec(id: &str, address: &str) -> BackendSpec {
        BackendSpec {
            provider: "static".to_string(),
            id: id.to_string(),
            name: id.to_string(),
            address: address.to_string(),
        }
    }

    #[test]
    fn hosts_differing_only_in_case_are_one_endpoint() {
        let counters = Counters::new();
        let mut registry = Registry::new();

        let outcome = registry.reconcile(
            "static",
            vec![spec("a", "WORLD.local:7551"), spec("b", "world.local:7551")],
            &counters,
        );

        assert_eq!(
            outcome.added.len(),
            1,
            "two spellings of one host must not become two backends"
        );
        assert_eq!(
            counters
                .backend_address_conflicts
                .with_label_values(&["static"])
                .get(),
            1,
            "the duplicate must be counted, not silently accepted"
        );
    }
}
