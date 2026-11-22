//! The backend model and the provider interface.

use async_trait::async_trait;

/// One NetherNet LAN listener the router may advertise.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BackendSpec {
    /// Owning provider (`docker`, `static`, `kubernetes`).
    pub provider: String,
    /// Stable identifier within the provider.
    pub id: String,
    /// Display name.
    pub name: String,
    /// `host:port` of the backend's UDP 7551 listener.
    pub address: String,
}

/// Reconciles external state into backend addresses.
#[async_trait]
pub trait BackendProvider: Send + Sync {
    /// Provider name.
    fn name(&self) -> &'static str;

    /// Return the complete desired set for this provider.
    async fn reconcile(&mut self) -> anyhow::Result<Vec<BackendSpec>>;
}
