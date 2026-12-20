//! A transaction's collections, seen from outside the transaction.
//!
//! A REST operation scoped to a transaction resolves collections the
//! transaction sees, uncommitted schema changes included. The transaction
//! lives where its registry keeps it, so each lookup runs there, as a request
//! of its own, after the requests queued before it.

use std::sync::Arc;

use async_trait::async_trait;
use defra_core::thread_bounds::MaybeBoxFuture;
use defra_core::RequestContext;
use schema::{CollectionVersion, PolicyDescription};
use storage::corekv::MaybeSend;

use crate::collection_provider::CollectionProvider;
use crate::error::{QueryError, Result};

use super::{txn_job, TransactionHandle, TransactionRegistry, TxnOutput};

/// The collections transaction `handle` sees, for the request `context`
/// serves, falling back to `fallback` where the transaction has no provider
/// of its own.
pub struct TxnCollections {
    registry: Arc<dyn TransactionRegistry>,
    context: RequestContext,
    handle: TransactionHandle,
    fallback: Arc<dyn CollectionProvider>,
}

impl TxnCollections {
    pub fn new(
        registry: Arc<dyn TransactionRegistry>,
        context: RequestContext,
        handle: TransactionHandle,
        fallback: Arc<dyn CollectionProvider>,
    ) -> Self {
        Self {
            registry,
            context,
            handle,
            fallback,
        }
    }

    /// Runs `lookup` on the transaction's provider, where the transaction
    /// lives.
    async fn lookup<T, L>(&self, lookup: L) -> Result<T>
    where
        T: MaybeSend + 'static,
        L: LookupCallback<T> + Send + 'static,
    {
        let fallback = Arc::clone(&self.fallback);
        let job = txn_job(move |turn| {
            Box::pin(async move {
                let result: Result<T> = async {
                    let provider = turn
                        .context()
                        .map_err(|error| QueryError::execution(error.to_string()))?
                        .collection_provider()
                        .unwrap_or(fallback);
                    lookup(provider).await
                }
                .await;
                TxnOutput::from_value(result)
            })
        });
        self.registry
            .run_as_erased(&self.context, &self.handle, None, job)
            .await
            .map_err(|error| QueryError::execution(error.to_string()))?
            .into_value()
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl CollectionProvider for TxnCollections {
    async fn get_collection(&self, name: &str) -> Result<Option<Arc<CollectionVersion>>> {
        let name = name.to_owned();
        self.lookup(move |provider| Box::pin(async move { provider.get_collection(&name).await }))
            .await
    }

    async fn list_collections(&self) -> Result<Vec<String>> {
        self.lookup(|provider| Box::pin(async move { provider.list_collections().await }))
            .await
    }

    async fn get_collection_by_collection_id(
        &self,
        collection_id: &str,
    ) -> Result<Option<Arc<CollectionVersion>>> {
        let collection_id = collection_id.to_owned();
        self.lookup(move |provider| {
            Box::pin(async move {
                provider
                    .get_collection_by_collection_id(&collection_id)
                    .await
            })
        })
        .await
    }

    async fn get_collection_by_version_id(
        &self,
        version_id: &str,
    ) -> Result<Option<Arc<CollectionVersion>>> {
        let version_id = version_id.to_owned();
        self.lookup(move |provider| {
            Box::pin(async move { provider.get_collection_by_version_id(&version_id).await })
        })
        .await
    }

    async fn effective_policy_for_version(
        &self,
        version: &CollectionVersion,
    ) -> Result<Option<PolicyDescription>> {
        let version = version.clone();
        self.lookup(move |provider| {
            Box::pin(async move { provider.effective_policy_for_version(&version).await })
        })
        .await
    }
}

trait LookupCallback<T>:
    FnOnce(Arc<dyn CollectionProvider>) -> MaybeBoxFuture<'static, Result<T>>
where
    T: MaybeSend + 'static,
{
}

impl<CallbackImplementation, T> LookupCallback<T> for CallbackImplementation
where
    T: MaybeSend + 'static,
    CallbackImplementation:
        FnOnce(Arc<dyn CollectionProvider>) -> MaybeBoxFuture<'static, Result<T>> + ?Sized,
{
}
