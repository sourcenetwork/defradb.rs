//! Adapter to bridge NacManager to HTTP's NodeAcpOperations trait.

use std::future::Future;
use std::sync::Arc;

use async_trait::async_trait;

use crate::router::NodeAcpOperations;
use acp::nac::{NacStatus, NodePermission};
use db::NacManagerApi;
use identity::Did;

/// Adapter that implements NodeAcpOperations using NacManagerApi.
///
/// Every call that reads or writes the NAC's store runs on the worker pool
/// the adapter is placed on: the edge's DAC bypass decision and the NAC
/// routes reach the store through here.
pub struct NacAdapter {
    nac: Arc<dyn NacManagerApi>,
    pool: Option<workers::Pool>,
}

impl NacAdapter {
    /// Create a new adapter wrapping the given NAC manager.
    pub fn new(nac: Arc<dyn NacManagerApi>) -> Self {
        Self { nac, pool: None }
    }

    /// Create an Arc-wrapped adapter.
    pub fn new_arc(nac: Arc<dyn NacManagerApi>) -> Arc<dyn NodeAcpOperations> {
        Arc::new(Self::new(nac))
    }

    /// Runs the calls that reach the NAC's store on `pool`.
    pub fn placed_on(mut self, pool: Option<&workers::Pool>) -> Self {
        self.pool = pool.cloned();
        self
    }

    /// The underlying NAC manager. Used to build the KMS `NodeAcpRead` bridge.
    pub fn nac_manager(&self) -> Arc<dyn NacManagerApi> {
        self.nac.clone()
    }

    /// Runs `call` on the NAC manager on the adapter's pool: in place on a
    /// worker, or without a pool.
    async fn on_pool<T, E, F, Fut>(&self, call: F) -> Result<T, String>
    where
        F: OnPoolCallback<T, E, Fut> + Send + 'static,
        Fut: Future<Output = Result<T, E>> + 'static,
        T: Send + 'static,
        E: std::fmt::Display + Send + 'static,
    {
        let nac = Arc::clone(&self.nac);
        workers::run_on(
            self.pool.as_ref(),
            workers::Target::LeastLoaded,
            move || call(nac),
        )
        .await
        .map_err(|error| error.report("node access call").to_string())?
        .map_err(|e| e.to_string())
    }
}

#[async_trait]
impl NodeAcpOperations for NacAdapter {
    async fn check_permission(
        &self,
        identity: &Did,
        permission: NodePermission,
    ) -> crate::Result<bool> {
        self.check_permission_message(identity, permission)
            .await
            .map_err(crate::HttpError::Operation)
    }

    async fn get_status(&self) -> NacStatus {
        self.nac.status().await
    }

    async fn enable(&self, owner: &Did) -> crate::Result<()> {
        self.enable_message(owner)
            .await
            .map_err(crate::HttpError::Operation)
    }
}
impl NacAdapter {
    async fn check_permission_message(
        &self,
        identity: &Did,
        permission: NodePermission,
    ) -> Result<bool, String> {
        // A check on a worker (a route already on the pool) reads in place.
        if self.pool.is_none() || workers::on_worker() {
            return self
                .nac
                .check_permission(identity, permission)
                .await
                .map_err(|e| e.to_string());
        }
        if let Some(mut outcomes) = self
            .nac
            .check_permissions_in_memory(identity, &[permission])
            .await
        {
            return outcomes.remove(0).map_err(|e| e.to_string());
        }
        let identity = identity.clone();
        self.on_pool(move |nac| async move { nac.check_permission(&identity, permission).await })
            .await
    }

    async fn enable_message(&self, owner: &Did) -> Result<(), String> {
        let owner = owner.clone();
        self.on_pool(move |nac| async move { nac.enable(&owner).await })
            .await
    }
}

trait OnPoolCallback<T, E, Fut>: FnOnce(Arc<dyn NacManagerApi>) -> Fut
where
    Fut: Future<Output = Result<T, E>> + 'static,
    T: Send + 'static,
    E: std::fmt::Display + Send + 'static,
{
}

impl<CallbackImplementation, T, E, Fut> OnPoolCallback<T, E, Fut> for CallbackImplementation
where
    Fut: Future<Output = Result<T, E>> + 'static,
    T: Send + 'static,
    E: std::fmt::Display + Send + 'static,
    CallbackImplementation: FnOnce(Arc<dyn NacManagerApi>) -> Fut + ?Sized,
{
}
