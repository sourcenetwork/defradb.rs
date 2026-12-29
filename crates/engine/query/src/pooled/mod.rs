//! The boundary between the network edge and the worker pool for GraphQL:
//! a [`QueryExecutor`] that runs each request on the worker its routing
//! names and hands the response back. Every boundary that
//! executes GraphQL (HTTP, Postgres wire, the embedded API, the C FFI)
//! holds the database's executor through one of these, so each request
//! crosses into the pool once and its result crosses back once.
//!
//! What a request does stays as the inner executor does it; only where it
//! runs changes:
//! - a write naming one document runs on that document's worker, one such
//!   task per document at a time;
//! - reads and everything else run on the least-loaded worker;
//! - an explicit transaction's requests go to the inner executor as they
//!   come: its transaction registry sends each to the worker that owns the
//!   transaction, so routing them here would add a hop;
//! - preparing a request's remote inputs (embeddings, keys) is network
//!   work: it runs where the caller is, before the request enters the pool;
//! - a request whose caller is called back ([`QueryExecutor::execute_then`],
//!   the C FFI's asynchronous calls) is admitted and left running: its
//!   response goes to the callback on the worker that ran it, so it crosses
//!   back no thread at all.
//!
//! A request carries its [`RequestContext`] into the pool, and the
//! transaction calls that take one pass it through to the inner executor.

mod route;

use std::sync::Arc;

use async_trait::async_trait;

pub use route::{document_key, request_target};

use defra_core::thread_bounds::MaybeBoxFuture;
use defra_core::RequestContext;

use crate::error::{QueryError, Result};
use crate::executor::{
    AtomicOperation, QueryExecutor, QueryRequest, QueryResponse, ResponseCallback,
};
use crate::prepared::{PreparedInputRequest, PreparedMutations};
use crate::txn::TransactionHandle;

/// A [`QueryExecutor`] whose requests run on `pool`.
pub struct PooledExecutor {
    inner: Arc<dyn QueryExecutor>,
    pool: workers::Pool,
}

impl PooledExecutor {
    /// Runs `inner`'s requests on `pool`.
    pub fn new(inner: Arc<dyn QueryExecutor>, pool: workers::Pool) -> Self {
        Self { inner, pool }
    }

    /// `inner` as the boundary holds it: on `pool` when the database has one,
    /// as it is otherwise (a test, a one-shot tool).
    pub fn wrap(
        inner: Arc<dyn QueryExecutor>,
        pool: Option<&workers::Pool>,
    ) -> Arc<dyn QueryExecutor> {
        match pool {
            Some(pool) => Arc::new(Self::new(inner, pool.clone())),
            None => inner,
        }
    }
}

/// `request` as it leaves its caller's thread for the pool: with the context
/// its caller set up taken along (see [`RequestContext::or_ambient`]; outside
/// tests this is `request` itself).
fn leaving_the_caller(mut request: QueryRequest) -> QueryRequest {
    request.context = std::mem::take(&mut request.context).or_ambient();
    request
}

/// A request the pool could not run: it was shutting down, or the task
/// panicked.
fn unavailable(error: workers::Error) -> QueryError {
    QueryError::execution(error.report("GraphQL request"))
}

#[async_trait]
impl QueryExecutor for PooledExecutor {
    async fn prepare_request(
        &self,
        request: &QueryRequest,
    ) -> Result<Option<Arc<PreparedMutations>>> {
        self.inner.prepare_request(request).await
    }

    async fn execute_prepared(
        &self,
        request: QueryRequest,
        prepared: Option<Arc<PreparedMutations>>,
    ) -> QueryResponse {
        // Already on a worker (its routed task): no hop, no routing.
        if workers::on_worker() {
            return self.inner.execute_prepared(request, prepared).await;
        }
        let target = route::request_target(&request);
        let request = leaving_the_caller(request);
        let inner = Arc::clone(&self.inner);
        workers::run_on(Some(&self.pool), target, move || async move {
            inner.execute_prepared(request, prepared).await
        })
        .await
        .map_err(unavailable)
        .unwrap_or_else(|error| QueryResponse::error(error.to_string()))
    }

    async fn resolve_retry_input(
        &self,
        request: &QueryRequest,
        prepared: Option<Arc<PreparedMutations>>,
        input: &PreparedInputRequest,
    ) -> Result<Option<Arc<PreparedMutations>>> {
        self.inner
            .resolve_retry_input(request, prepared, input)
            .await
    }

    async fn execute(&self, request: QueryRequest) -> QueryResponse {
        if workers::on_worker() {
            return self.inner.execute(request).await;
        }
        let target = route::request_target(&request);
        let request = leaving_the_caller(request);
        let inner = Arc::clone(&self.inner);
        workers::run_on(Some(&self.pool), target, move || async move {
            inner.execute(request).await
        })
        .await
        .map_err(unavailable)
        .unwrap_or_else(|error| QueryResponse::error(error.to_string()))
    }

    async fn execute_atomic(
        &self,
        context: RequestContext,
        operation: AtomicOperation,
    ) -> Result<serde_json::Value> {
        crate::runner::atomic::drive_atomic(self, context, operation).await
    }

    async fn execute_atomic_prepared(
        &self,
        context: RequestContext,
        operation: AtomicOperation,
        prepared: Arc<PreparedMutations>,
    ) -> Result<serde_json::Value> {
        let inner = Arc::clone(&self.inner);
        workers::run_on(
            Some(&self.pool),
            workers::Target::LeastLoaded,
            move || async move {
                inner
                    .execute_atomic_prepared(context, operation, prepared)
                    .await
            },
        )
        .await
        .map_err(unavailable)?
    }

    async fn execute_in_txn(
        &self,
        request: QueryRequest,
        handle: &TransactionHandle,
    ) -> QueryResponse {
        self.inner.execute_in_txn(request, handle).await
    }

    fn collections_in_txn(
        &self,
        context: RequestContext,
        handle: &TransactionHandle,
    ) -> Result<Arc<dyn crate::CollectionProvider>> {
        self.inner.collections_in_txn(context, handle)
    }

    async fn observe_document_owners_in_txn(
        &self,
        context: RequestContext,
        handle: &TransactionHandle,
        collection: &str,
        doc_ids: &[String],
        identity: Option<identity::Did>,
    ) -> Result<Vec<crate::owners::DocumentOwnerObservation>> {
        self.inner
            .observe_document_owners_in_txn(
                context.or_ambient(),
                handle,
                collection,
                doc_ids,
                identity,
            )
            .await
    }

    async fn observe_document_access_in_txn(
        &self,
        context: RequestContext,
        handle: &TransactionHandle,
        collection: &str,
        doc_ids: &[String],
        actor: identity::Did,
        mode: crate::owners::DocumentAccessMode,
    ) -> Result<Vec<crate::owners::DocumentAccessDecision>> {
        self.inner
            .observe_document_access_in_txn(context, handle, collection, doc_ids, actor, mode)
            .await
    }

    async fn begin_txn(&self, readonly: bool) -> crate::Result<TransactionHandle> {
        self.inner.begin_txn(readonly).await
    }

    async fn begin_txn_as(
        &self,
        context: &RequestContext,
        readonly: bool,
    ) -> crate::Result<TransactionHandle> {
        self.inner.begin_txn_as(context, readonly).await
    }

    async fn commit_txn(&self, handle: &TransactionHandle) -> crate::Result<()> {
        self.inner.commit_txn(handle).await
    }

    async fn commit_txn_as(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
    ) -> crate::Result<()> {
        self.inner.commit_txn_as(context, handle).await
    }

    async fn discard_txn(&self, handle: &TransactionHandle) -> crate::Result<()> {
        self.inner.discard_txn(handle).await
    }

    async fn discard_txn_as(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
    ) -> crate::Result<()> {
        self.inner.discard_txn_as(context, handle).await
    }

    async fn on_commit_in_txn(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
        callback: storage::corekv::OnCommit,
    ) -> crate::Result<()> {
        self.inner.on_commit_in_txn(context, handle, callback).await
    }

    async fn on_abort_in_txn(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
        callback: storage::corekv::OnAbort,
    ) -> crate::Result<()> {
        self.inner.on_abort_in_txn(context, handle, callback).await
    }

    async fn txn_outcome_as(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
    ) -> crate::Result<crate::txn::TransactionOutcome> {
        self.inner.txn_outcome_as(context, handle).await
    }

    async fn add_collection_as(
        &self,
        context: &RequestContext,
        sdl: &str,
        if_exists: schema::IfExists,
    ) -> crate::Result<Vec<schema::CollectionVersion>> {
        self.inner.add_collection_as(context, sdl, if_exists).await
    }

    async fn get_collections_as(
        &self,
        context: &RequestContext,
        selector: &schema::CollectionSelector,
    ) -> crate::Result<Vec<schema::CollectionVersion>> {
        self.inner.get_collections_as(context, selector).await
    }

    async fn patch_collection_as(
        &self,
        context: &RequestContext,
        patch: &str,
        migration: Option<lens::LensConfig>,
    ) -> crate::Result<()> {
        self.inner
            .patch_collection_as(context, patch, migration)
            .await
    }

    async fn create_index_in_txn_as(
        &self,
        context: &RequestContext,
        collection: &str,
        name: Option<&str>,
        fields: Vec<schema::IndexedFieldDescription>,
        kind: schema::IndexKind,
    ) -> crate::Result<schema::IndexDescription> {
        self.inner
            .create_index_in_txn_as(context, collection, name, fields, kind)
            .await
    }

    async fn drop_index_in_txn_as(
        &self,
        context: &RequestContext,
        collection: &str,
        name: &str,
    ) -> crate::Result<()> {
        self.inner
            .drop_index_in_txn_as(context, collection, name)
            .await
    }

    async fn drop_failed_index_in_txn_as(
        &self,
        context: &RequestContext,
        collection: &str,
        name: &str,
    ) -> crate::Result<()> {
        self.inner
            .drop_failed_index_in_txn_as(context, collection, name)
            .await
    }

    async fn indexes_in_txn_as(
        &self,
        context: &RequestContext,
        collection: &str,
    ) -> crate::Result<(
        schema::CollectionVersion,
        rapidhash::RapidHashMap<u32, defra_core::ActionExecution>,
    )> {
        self.inner.indexes_in_txn_as(context, collection).await
    }

    async fn catalog_in_txn_as(
        &self,
        context: &RequestContext,
        validated: bool,
    ) -> crate::Result<
        Vec<(
            schema::CollectionVersion,
            rapidhash::RapidHashMap<u32, defra_core::ActionExecution>,
        )>,
    > {
        self.inner.catalog_in_txn_as(context, validated).await
    }

    async fn all_indexes_in_txn_as(
        &self,
        context: &RequestContext,
    ) -> crate::Result<
        Vec<(
            schema::CollectionVersion,
            rapidhash::RapidHashMap<u32, defra_core::ActionExecution>,
        )>,
    > {
        self.inner.all_indexes_in_txn_as(context).await
    }

    async fn set_active_collection_version_as(
        &self,
        context: &RequestContext,
        version_id: &str,
    ) -> crate::Result<()> {
        self.inner
            .set_active_collection_version_as(context, version_id)
            .await
    }

    async fn truncate_collection_as(
        &self,
        context: &RequestContext,
        name: &str,
        filter: Option<&crate::documents::Filter>,
    ) -> crate::Result<()> {
        self.inner
            .truncate_collection_as(context, name, filter)
            .await
    }

    async fn purge_by_doc_ids_as(
        &self,
        context: &RequestContext,
        name: &str,
        doc_ids: &[document::DocID],
    ) -> crate::Result<usize> {
        self.inner.purge_by_doc_ids_as(context, name, doc_ids).await
    }

    async fn add_dac_policy_as(
        &self,
        context: &RequestContext,
        policy: &str,
        nonce: Option<acp::PolicyNonce>,
    ) -> crate::Result<String> {
        self.inner.add_dac_policy_as(context, policy, nonce).await
    }

    async fn list_dac_policies_as(
        &self,
        context: &RequestContext,
    ) -> crate::Result<Vec<acp::Policy>> {
        self.inner.list_dac_policies_as(context).await
    }

    async fn get_dac_policy_as(
        &self,
        context: &RequestContext,
        policy_id: &str,
    ) -> crate::Result<Option<acp::Policy>> {
        self.inner.get_dac_policy_as(context, policy_id).await
    }

    async fn acp_light_client_status_as(
        &self,
        context: &RequestContext,
    ) -> crate::Result<acp::LightClientStatus> {
        self.inner.acp_light_client_status_as(context).await
    }

    async fn check_node_access_as(
        &self,
        context: &RequestContext,
        permission: acp::nac::NodePermission,
    ) -> crate::Result<()> {
        self.inner.check_node_access_as(context, permission).await
    }

    async fn check_collection_access_as(
        &self,
        context: &RequestContext,
        collection_id: &str,
        permission: acp::nac::NodePermission,
    ) -> crate::Result<()> {
        self.inner
            .check_collection_access_as(context, collection_id, permission)
            .await
    }

    async fn check_subscription_access_as(
        &self,
        context: &RequestContext,
        query: &str,
        variables: Option<&serde_json::Value>,
        operation_name: Option<&str>,
    ) -> crate::Result<()> {
        self.inner
            .check_subscription_access_as(context, query, variables, operation_name)
            .await
    }

    async fn nac_status_as(&self, context: &RequestContext) -> crate::Result<acp::nac::NacStatus> {
        self.inner.nac_status_as(context).await
    }

    async fn explain_nac_subject_as(
        &self,
        context: &RequestContext,
        subject: &str,
    ) -> crate::Result<Vec<acp::nac::PermissionProvenance>> {
        self.inner.explain_nac_subject_as(context, subject).await
    }

    async fn disable_nac_as(&self, context: &RequestContext) -> crate::Result<()> {
        self.inner.disable_nac_as(context).await
    }

    async fn re_enable_nac_as(&self, context: &RequestContext) -> crate::Result<()> {
        self.inner.re_enable_nac_as(context).await
    }

    async fn add_nac_actor_relationship_as(
        &self,
        context: &RequestContext,
        relation: &str,
        target_actor: &str,
    ) -> crate::Result<bool> {
        self.inner
            .add_nac_actor_relationship_as(context, relation, target_actor)
            .await
    }

    async fn change_nac_source_permission_as(
        &self,
        context: &RequestContext,
        edge: &crate::txn::SourcePermission,
    ) -> crate::Result<bool> {
        self.inner
            .change_nac_source_permission_as(context, edge)
            .await
    }

    async fn delete_nac_actor_relationship_as(
        &self,
        context: &RequestContext,
        relation: &str,
        target_actor: &str,
    ) -> crate::Result<bool> {
        self.inner
            .delete_nac_actor_relationship_as(context, relation, target_actor)
            .await
    }

    async fn add_nac_collection_relationship_as(
        &self,
        context: &RequestContext,
        collection: &str,
        relation: &str,
        target_actor: &str,
    ) -> crate::Result<bool> {
        self.inner
            .add_nac_collection_relationship_as(context, collection, relation, target_actor)
            .await
    }

    async fn delete_nac_collection_relationship_as(
        &self,
        context: &RequestContext,
        collection: &str,
        relation: &str,
        target_actor: &str,
    ) -> crate::Result<bool> {
        self.inner
            .delete_nac_collection_relationship_as(context, collection, relation, target_actor)
            .await
    }

    async fn set_migration_as(
        &self,
        context: &RequestContext,
        config: &str,
    ) -> crate::Result<String> {
        self.inner.set_migration_as(context, config).await
    }

    async fn add_lens_as(
        &self,
        context: &RequestContext,
        config: lens::LensConfig,
    ) -> crate::Result<String> {
        self.inner.add_lens_as(context, config).await
    }

    async fn list_lenses_as(&self, context: &RequestContext) -> crate::Result<String> {
        self.inner.list_lenses_as(context).await
    }

    async fn delete_collections_as(
        &self,
        context: &RequestContext,
        targets: Vec<String>,
        active_only: bool,
    ) -> crate::Result<()> {
        self.inner
            .delete_collections_as(context, targets, active_only)
            .await
    }

    async fn set_collection_active_as(
        &self,
        context: &RequestContext,
        version_id: &str,
        is_active: bool,
    ) -> crate::Result<schema::CollectionVersion> {
        self.inner
            .set_collection_active_as(context, version_id, is_active)
            .await
    }

    async fn verify_block_signature_as(
        &self,
        context: &RequestContext,
        document_acp: std::sync::Arc<dyn acp::DocumentACP>,
        cid: &str,
        public_key: &str,
        key_type: &str,
        caller: &acp::Identity,
    ) -> crate::Result<()> {
        self.inner
            .verify_block_signature_as(context, document_acp, cid, public_key, key_type, caller)
            .await
    }

    fn abandon_txn(&self, handle: &TransactionHandle) {
        self.inner.abandon_txn(handle);
    }

    async fn schema(&self) -> Result<String> {
        let inner = Arc::clone(&self.inner);
        workers::run_on(
            Some(&self.pool),
            workers::Target::LeastLoaded,
            move || async move { inner.schema().await },
        )
        .await
        .map_err(unavailable)?
    }

    fn execute_then<'a>(
        &'a self,
        request: QueryRequest,
        done: ResponseCallback,
    ) -> MaybeBoxFuture<'a, ()> {
        let target = route::request_target(&request);
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            // The completion is dropped: the task runs on and answers `done`
            // itself. A pool that refuses the request drops the task, and
            // `done` with it, uncalled.
            if let Err(error) = self
                .pool
                .submit(
                    target,
                    move || async move { done(inner.execute(request).await) },
                )
                .await
            {
                tracing::debug!(%error, "an asynchronous request was not admitted");
            }
        })
    }
}

#[cfg(test)]
mod tests;
