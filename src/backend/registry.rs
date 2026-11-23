//! Unions provider results into one backend set.

use crate::backend::spec::BackendSpec;
use crate::status::Counters;
use std::collections::{BTreeMap, BTreeSet};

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

        // Addresses already held by other providers stay reserved.
        let mut used: BTreeSet<String> = self
            .entries
            .values()
            .filter(|spec| spec.provider != provider)
            .map(|spec| spec.address.clone())
            .collect();

        let mut accepted: BTreeMap<String, BackendSpec> = BTreeMap::new();
        for (id, spec) in desired {
            if !used.insert(spec.address.clone()) {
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
