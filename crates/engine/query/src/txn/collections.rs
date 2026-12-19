//! A transaction's collections, seen from outside the transaction.
//!
//! A REST operation scoped to a transaction resolves collections the
//! transaction sees, uncommitted schema changes included. The transaction
//! lives where its registry keeps it, so each lookup runs there, as a request
//! of its own, after the requests queued before it.

use std::future::Future;
use std::sync::Arc;

use async_trait::async_trait;
use defra_core::thread_bounds::MaybeBoxFuture;
use defra_core::RequestContext;
use schema::{CollectionVersion, PolicyDescription};
use storage::corekv::MaybeSend;

use crate::collection_provider::CollectionProvider;
use crate::error::{QueryError, Result};

use super::{txn_job, TransactionContext, TransactionHandle, TransactionRegistry, TxnTurn};

type Selection = Option<Arc<CollectionVersion>>;

/// Schema lookups and execution run on separate turns. Both must pin before
/// lending the transaction and clear the pin even when lending or work fails
/// (proofs/tla/VersionPin.tla).
pub(crate) async fn with_selected_version<T, Run, Fut>(
    turn: &mut dyn TxnTurn,
    version_id: Option<&str>,
    fallback: &Arc<dyn CollectionProvider>,
    run: Run,
) -> Result<T>
where
    Run: SelectedOperation<Fut>,
    Fut: Future<Output = Result<T>>,
{
    let Some(version_id) = version_id else {
        return run(turn.context()?, None).await;
    };
    // A writable transaction can select a version it has not committed yet.
    let provider = turn.context()?.collection_provider();
    let version = provider
        .as_ref()
        .unwrap_or(fallback)
        .get_collection_by_version_id(version_id)
        .await?
        .ok_or_else(|| {
            QueryError::execution(format!("collection version '{version_id}' not found"))
        })?;
    drop(provider);
    turn.pin_collection(Some((*version).clone()))?;
    let result = match turn.context() {
        Ok(context) => run(context, Some(version)).await,
        Err(error) => Err(error),
    };
    turn.pin_collection(None).map_err(|error| {
        QueryError::execution(format!(
            "failed to clear the selected collection version: {error}"
        ))
    })?;
    result
}

pub(crate) trait SelectedOperation<Fut>:
    FnOnce(Arc<dyn TransactionContext>, Selection) -> Fut
{
}

impl<Operation, Fut> SelectedOperation<Fut> for Operation where
    Operation: FnOnce(Arc<dyn TransactionContext>, Selection) -> Fut
{
}

/// The collections transaction `handle` sees, for the request `context`
/// serves, falling back to `fallback` where the transaction has no provider
/// of its own.
pub struct TxnCollections<R> {
    registry: Arc<R>,
    context: RequestContext,
    handle: TransactionHandle,
    fallback: Arc<dyn CollectionProvider>,
}

impl<R> TxnCollections<R>
where
    R: TransactionRegistry,
{
    pub fn new(
        registry: Arc<R>,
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
        let context = self.context.clone();
        let job = txn_job(move |turn| {
            Box::pin(async move {
                with_selected_version(
                    turn,
                    context.collection_version(),
                    &fallback,
                    |txn, selected| {
                        let provider = txn
                            .collection_provider()
                            .unwrap_or_else(|| fallback.clone());
                        lookup(provider, selected)
                    },
                )
                .await
            })
        });
        self.registry
            .run_as(&self.context, &self.handle, None, job)
            .await
            .map_err(|error| QueryError::execution(error.to_string()))?
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl<R> CollectionProvider for TxnCollections<R>
where
    R: TransactionRegistry,
{
    async fn get_collection(&self, name: &str) -> Result<Option<Arc<CollectionVersion>>> {
        let name = name.to_owned();
        self.lookup(move |provider, _| {
            Box::pin(async move { provider.get_collection(&name).await })
        })
        .await
    }

    async fn list_collections(&self) -> Result<Vec<String>> {
        self.lookup(|provider, _| Box::pin(async move { provider.list_collections().await }))
            .await
    }

    async fn get_collection_by_collection_id(
        &self,
        collection_id: &str,
    ) -> Result<Option<Arc<CollectionVersion>>> {
        let collection_id = collection_id.to_owned();
        self.lookup(move |provider, selected| {
            Box::pin(async move {
                // The catalog pin answers names, not collection IDs.
                if let Some(version) = selected.filter(|v| v.collection_id == collection_id) {
                    return Ok(Some(version));
                }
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
        self.lookup(move |provider, _| {
            Box::pin(async move { provider.get_collection_by_version_id(&version_id).await })
        })
        .await
    }

    async fn effective_policy_for_version(
        &self,
        version: &CollectionVersion,
    ) -> Result<Option<PolicyDescription>> {
        let version = version.clone();
        self.lookup(move |provider, _| {
            Box::pin(async move { provider.effective_policy_for_version(&version).await })
        })
        .await
    }
}

trait LookupCallback<T>:
    FnOnce(Arc<dyn CollectionProvider>, Selection) -> MaybeBoxFuture<'static, Result<T>>
where
    T: MaybeSend + 'static,
{
}

impl<CallbackImplementation, T> LookupCallback<T> for CallbackImplementation
where
    T: MaybeSend + 'static,
    CallbackImplementation: FnOnce(Arc<dyn CollectionProvider>, Selection) -> MaybeBoxFuture<'static, Result<T>>
        + ?Sized,
{
}
