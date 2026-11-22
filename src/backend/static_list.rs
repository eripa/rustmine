//! The configured static backend list.

use crate::backend::spec::{BackendProvider, BackendSpec};
use async_trait::async_trait;

/// Returns the configured backends unchanged.
#[derive(Debug, Clone)]
pub struct StaticProvider {
    specs: Vec<BackendSpec>,
}

impl StaticProvider {
    /// Wrap a configured list.
    pub fn new(specs: Vec<BackendSpec>) -> Self {
        Self { specs }
    }
}

#[async_trait]
impl BackendProvider for StaticProvider {
    fn name(&self) -> &'static str {
        "static"
    }

    async fn reconcile(&mut self) -> anyhow::Result<Vec<BackendSpec>> {
        Ok(self.specs.clone())
    }
}
