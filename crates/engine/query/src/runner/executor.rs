//! QueryExecutor trait implementation for QueryRunner.
use std::sync::Arc;

use async_trait::async_trait;
use rapidhash::RapidHashMap;
use serde_json::Value as JsonValue;
use std::future::Future;
use tracing::instrument;

use acp::nac::NodePermission;
use defra_core::RequestContext;
use identity::Did;

use crate::error::{QueryError, Result, TransactionError};
use crate::executor::{
    AtomicOperation, GqlWarning, QueryExecutor, QueryRequest, QueryResponse, QueryResponseError,
};
use crate::query_parse::{validate_operation, ParsedOperation};
use crate::txn::TransactionHandle;

use super::turn::{answered, Start};
use super::QueryRunner;

/// `future`'s output, or why its deadline ended it first: `limit` passed, or
/// the deadline could not be kept. A worker runs its timer locally; an
/// off-worker caller uses the process default. A browser keeps no deadline:
/// the future runs to its end.
pub async fn within_deadline<F>(
    limit: Option<std::time::Duration>,
    future: F,
) -> crate::Result<F::Output>
where
    F: Future,
{
    within_deadline_on(limit, std::time::Duration::ZERO, None, future)
        .await
        .map_err(crate::error::QueryError::Deadline)
}

/// [`within_deadline`] using an explicit owner for off-worker timers, for
/// what is left of `limit` once `spent` of it is used. With none left,
/// `future` is not polled.
async fn within_deadline_on<F>(
    limit: Option<std::time::Duration>,
    spent: std::time::Duration,
    deadline_pool: Option<&workers::Pool>,
    future: F,
) -> std::result::Result<F::Output, String>
where
    F: Future,
{
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(limit) = limit {
        // The timer is polled after the future, so one that is ready at once
        // would answer past the limit.
        if !spent.is_zero() && spent >= limit {
            return Err(timed_out(limit));
        }
        return workers::timeout_on(deadline_pool, limit.saturating_sub(spent), future)
            .await
            .map_err(|error| match error {
                workers::Error::TimedOut => timed_out(limit),
                error => format!("the query's deadline could not be kept: {error}"),
            });
    }
    #[cfg(target_arch = "wasm32")]
    let _ = (limit, spent, deadline_pool);
    Ok(future.await)
}

/// Names every place the limit is set, since the runner cannot tell which
/// surface configured it.
#[cfg(not(target_arch = "wasm32"))]
fn timed_out(limit: std::time::Duration) -> String {
    let seconds = limit.as_secs();
    let unit = if seconds == 1 { "second" } else { "seconds" };
    format!(
        "query execution timed out after {seconds} {unit}; raise or turn off the node's query \
         timeout: api.query_timeout in its config, with_query_timeout on its NodeBuilder, or \
         query_timeout_secs in its C options"
    )
}

/// [`within_deadline`] for a query's own result.
pub(super) async fn await_with_timeout<T, F>(
    future: F,
    limit: Option<std::time::Duration>,
    deadline_pool: Option<&workers::Pool>,
) -> Result<T>
where
    F: Future<Output = Result<T>>,
{
    within_deadline_on(limit, std::time::Duration::ZERO, deadline_pool, future)
        .await
        .map_err(crate::error::QueryError::execution)?
}

/// The node permission an operation needs, if any. A read needs
/// `get-collection`, which Go checks when its planner looks up the
/// collection; a write its own permission, after `get-collection` (see
/// [`NodePermission::go_order`]). Introspection reads no collection, so,
/// as in Go, it needs none.
#[cfg(test)]
pub(super) fn permission_for_operation(parsed: &ParsedOperation) -> Option<NodePermission> {
    match parsed {
        ParsedOperation::Introspection { .. } => None,
        ParsedOperation::Query { .. } | ParsedOperation::Subscription { .. } => {
            Some(NodePermission::CollectionGet)
        }
        ParsedOperation::Export(plan) if plan.is_mutation() => Some(if plan.deletes_documents() {
            NodePermission::DocumentDelete
        } else {
            NodePermission::DocumentUpdate
        }),
        ParsedOperation::Export(_) => Some(NodePermission::CollectionGet),
        ParsedOperation::Mutation { mutations, .. } => Some(
            if mutations
                .iter()
                .any(|m| m.mutation_type == crate::mapper::MutationType::Truncate)
            {
                NodePermission::CollectionTruncate
            } else if mutations
                .iter()
                .any(|m| m.mutation_type == crate::mapper::MutationType::Delete)
            {
                NodePermission::DocumentDelete
            } else {
                NodePermission::DocumentUpdate
            },
        ),
    }
}

/// Go's refusal of a request whose caller lacks `permission`. Nothing ran,
/// and the same request fails the same way until the caller is granted
/// `permission`, so a subscription's stream sends it and ends, as Go's does.
pub(super) fn not_authorized(permission: NodePermission) -> QueryResponse {
    QueryResponse::error(
        QueryResponseError::new(format!(
            "not authorized to perform operation. Permission: {}",
            permission.as_str()
        ))
        .with_invalid_request(true),
    )
}

/// What node access control decided for one request: its refusal when it has
/// one, and the walk's decided set, when the backstop can add anything to it
/// ([`super::scoped_fetcher::ScopedFetcher`]).
pub(super) struct ScopedDecision {
    pub refusal: Option<QueryResponse>,
    /// The walk's decided set, installed only when node access control is on,
    /// the walk decided at least one collection, it refused nothing and the
    /// caller holds no node-wide `get-collection`, so no read the node arm
    /// allows can be refused here.
    pub backstop: Option<Arc<super::scoped_fetcher::DecidedCollections>>,
}

impl ScopedDecision {
    fn refused(response: QueryResponse) -> Self {
        Self {
            refusal: Some(response),
            backstop: None,
        }
    }

    /// The walk could not finish: the provider's error is the request's
    /// answer, not a refusal the node arm decided.
    fn failed(error: crate::error::QueryError) -> Self {
        Self::refused(QueryResponse::from_query_error(error))
    }

    fn allowed(backstop: Option<Arc<super::scoped_fetcher::DecidedCollections>>) -> Self {
        Self {
            refusal: None,
            backstop,
        }
    }

    /// A decision with no backstop, from a node-only check.
    pub(super) fn of(refusal: Option<QueryResponse>) -> Self {
        Self {
            refusal,
            backstop: None,
        }
    }
}

/// The core's node access decision for `parsed`, outside any transaction,
/// as `identity`: Go's refusal, a GraphQL error naming the first permission,
/// in Go's order, the caller lacks (HTTP answers it with `200`, as Go's
/// handler does). Every surface's runner asks the same registry, so the
/// node's own identity and an anonymous caller are decided as everywhere.
pub(super) async fn check_nac(
    runner: &QueryRunner,
    identity: &Option<Did>,
    parsed: &ParsedOperation,
) -> ScopedDecision {
    // With node access control off there is nothing to decide, and no need to
    // resolve the collections a request reads through.
    if !runner.registry.nac_enabled() {
        return ScopedDecision::of(None);
    }
    let walked =
        match super::nac_scope::checks_for_operation(parsed, runner.effective_provider().as_ref())
            .await
        {
            Ok(walked) => walked,
            // A collection the provider could not be asked about fails the
            // request with the provider's error, never as a refusal, and
            // never with a backstop built from a walk that did not finish.
            Err(error) => return ScopedDecision::failed(error),
        };
    for check in walked.checks() {
        if let Some(refusal) = check_nac_scoped(runner, identity, check).await {
            return ScopedDecision::refused(refusal);
        }
    }
    ScopedDecision::allowed(backstop_for(runner, identity, &walked).await)
}

/// [`check_nac`] for mutations a caller runs itself, through the direct
/// mutation API: the same decision over the same walk, entered with the
/// mutations rather than the parsed operation, so the helper that executes
/// them installs the decided set on the runner its reads go through.
pub(super) async fn check_nac_for_mutations(
    runner: &QueryRunner,
    identity: &Option<Did>,
    mutations: &[crate::mapper::Mutation],
) -> ScopedDecision {
    if !runner.registry.nac_enabled() {
        return ScopedDecision::of(None);
    }
    let walked = match super::nac_scope::checks_for_mutations(
        mutations,
        runner.effective_provider().as_ref(),
    )
    .await
    {
        Ok(walked) => walked,
        Err(error) => return ScopedDecision::failed(error),
    };
    for check in walked.checks() {
        if let Some(refusal) = check_nac_scoped(runner, identity, check).await {
            return ScopedDecision::refused(refusal);
        }
    }
    ScopedDecision::allowed(backstop_for(runner, identity, &walked).await)
}

/// The set a request whose checks all passed installs: the walk's own, unless
/// the caller holds a node-wide `get-collection`, which allows every
/// collection. Nothing is probed when the walk left no set to enforce.
async fn backstop_for(
    runner: &QueryRunner,
    identity: &Option<Did>,
    walked: &super::nac_scope::WalkedTargets,
) -> Option<Arc<super::scoped_fetcher::DecidedCollections>> {
    // Read in the same context as the checks above.
    match runner.installable_backstop(walked) {
        Some(decided) if !node_wide_get_collection(runner, identity).await => Some(decided),
        _ => None,
    }
}

/// Whether the request's caller holds `get-collection` node-wide, which allows
/// every collection; the backstop then has nothing to enforce. A refused node
/// arm leaves it on: the scoped checks already union that arm, so a provider
/// that cannot decide failed there first.
async fn node_wide_get_collection(runner: &QueryRunner, identity: &Option<Did>) -> bool {
    let context = runner
        .context()
        .into_owned()
        .with_txn(None)
        .with_identity(runner.acting_identity(identity.as_ref()));
    runner
        .registry
        .check_node_access_as(&context, NodePermission::CollectionGet)
        .await
        .is_ok()
}

/// [`check_nac`] for one [`ScopedCheck`](super::nac_scope::ScopedCheck).
pub(super) async fn check_nac_scoped(
    runner: &QueryRunner,
    identity: &Option<Did>,
    check: &super::nac_scope::ScopedCheck,
) -> Option<QueryResponse> {
    // The request's caller, or the one its context names when it names none.
    let context = runner
        .context()
        .into_owned()
        .with_txn(None)
        .with_identity(runner.acting_identity(identity.as_ref()));
    let result = match &check.scope {
        super::nac_scope::CheckScope::Collection(collection_id) => {
            runner
                .registry
                .check_collection_access_as(&context, collection_id, check.permission)
                .await
        }
        super::nac_scope::CheckScope::Node => {
            runner
                .registry
                .check_node_access_as(&context, check.permission)
                .await
        }
    };
    let refusal = result.err()?;
    // A refusal stands until the caller is granted the permission, so a
    // subscription sends it and ends; a failure to decide may pass.
    let message = refusal.to_string();
    let refused = message.starts_with("not authorized to perform operation");
    Some(QueryResponse::error(
        QueryResponseError::new(message).with_invalid_request(refused),
    ))
}

/// Convert JSON variables from request format to parser format.
/// Variables in requests are `Option<JsonValue>` (a JSON object), but the
/// parser expects `Option<RapidHashMap<String, JsonValue>>`.
pub(super) fn convert_variables(
    variables: &Option<JsonValue>,
) -> Option<RapidHashMap<String, JsonValue>> {
    crate::subscription::variables_to_map(variables.as_ref())
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl QueryExecutor for QueryRunner {
    async fn prepare_request(
        &self,
        request: &QueryRequest,
    ) -> Result<Option<std::sync::Arc<crate::prepared::PreparedMutations>>> {
        let runner = self.for_query(request);
        await_with_timeout(
            runner.prepare_mutations(request),
            self.deadline(),
            self.deadline_pool.as_ref(),
        )
        .await
    }

    async fn execute_prepared(
        &self,
        request: QueryRequest,
        prepared: Option<std::sync::Arc<crate::prepared::PreparedMutations>>,
    ) -> QueryResponse {
        self.for_query(&request)
            .run_prepared(request, prepared)
            .await
    }

    async fn resolve_retry_input(
        &self,
        request: &QueryRequest,
        prepared: Option<std::sync::Arc<crate::prepared::PreparedMutations>>,
        input: &crate::prepared::PreparedInputRequest,
    ) -> Result<Option<std::sync::Arc<crate::prepared::PreparedMutations>>> {
        // Inputs are fetched as the identity acting in the request, the one
        // its attempts act as.
        let runner = self.for_query(request);
        let Some(prepared) = prepared else {
            return Err(crate::error::QueryError::execution(
                "retry input has no request preparation capsule",
            ));
        };
        // An attempt decided the other DAC bypass than the write's documents
        // were chosen under: they are chosen again under the attempt's.
        if let Some(bypassed) = crate::prepared::PreparedDacBypass::decided(input) {
            let again = await_with_timeout(
                runner.prepare_mutations_again(request, &prepared, bypassed),
                self.deadline(),
                self.deadline_pool.as_ref(),
            )
            .await?;
            return again.map(Some).ok_or_else(|| {
                crate::error::QueryError::permission_denied(
                    "node access control refused the write while its documents were chosen again",
                )
            });
        }
        let runner = runner.for_caller(request.identity.as_ref());
        prepared
            .inputs
            .answer_wave(input, |wave| runner.resolve_wave(&prepared.inputs, wave))
            .await?;
        Ok(Some(prepared))
    }

    #[instrument(name = "query.execute_request", skip(self, request), fields(query_len = request.query.len() as i64))]
    async fn execute(&self, request: QueryRequest) -> QueryResponse {
        let mut prepared = match self.prepare_request(&request).await {
            Ok(prepared) => prepared,
            Err(error) => return QueryResponse::from_query_error(error),
        };
        loop {
            let response = self
                .execute_prepared(request.clone(), prepared.clone())
                .await;
            let Some(input) = response.retry_input().cloned() else {
                return response;
            };
            match self
                .resolve_retry_input(&request, prepared.clone(), &input)
                .await
            {
                Ok(Some(updated)) => prepared = Some(updated),
                Ok(None) => {
                    return QueryResponse::error(
                        "retry input resolution returned no preparation capsule",
                    )
                }
                Err(error) => return QueryResponse::from_query_error(error),
            }
        }
    }

    async fn execute_atomic(
        &self,
        context: RequestContext,
        operation: AtomicOperation,
    ) -> Result<JsonValue> {
        super::atomic::drive_atomic(self, context, operation).await
    }

    async fn execute_atomic_prepared(
        &self,
        context: RequestContext,
        operation: AtomicOperation,
        prepared: Arc<crate::prepared::PreparedMutations>,
    ) -> Result<JsonValue> {
        await_with_timeout(
            self.run_atomic_batch(context, operation, prepared),
            self.deadline(),
            self.deadline_pool.as_ref(),
        )
        .await
    }

    #[instrument(
        name = "query.execute_in_txn",
        skip(self, request),
        fields(query_len = request.query.len() as i64, txn_id = %handle)
    )]
    async fn execute_in_txn(
        &self,
        request: QueryRequest,
        handle: &TransactionHandle,
    ) -> QueryResponse {
        let mut runner = self.for_query(&request);
        runner.in_explicit_txn = true;
        let (context, deadline) = (runner.context(), runner.deadline());
        let outcome = runner
            .drive(&request, Start::Text, |job| {
                runner
                    .registry
                    .run_as_erased(&context, handle, deadline, job)
            })
            .await;
        answered(outcome)
    }

    fn collections_in_txn(
        &self,
        context: RequestContext,
        handle: &TransactionHandle,
    ) -> Result<Arc<dyn crate::CollectionProvider>> {
        self.for_request(context)
            .transaction_collection_provider(handle)
    }

    async fn on_commit_in_txn(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
        callback: storage::corekv::OnCommit,
    ) -> Result<()> {
        let job = crate::txn::txn_job(move |turn| {
            Box::pin(async move {
                let registered: Result<()> = turn
                    .context()
                    .and_then(|transaction| transaction.on_commit(callback));
                crate::txn::TxnOutput::from_value(registered)
            })
        });
        self.registry
            .run_as_erased(context, handle, None, job)
            .await?
            .into_value()
    }

    async fn on_abort_in_txn(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
        callback: storage::corekv::OnAbort,
    ) -> Result<()> {
        let job = crate::txn::txn_job(move |turn| {
            Box::pin(async move {
                let registered: Result<()> = turn
                    .context()
                    .and_then(|transaction| transaction.on_abort(callback));
                crate::txn::TxnOutput::from_value(registered)
            })
        });
        self.registry
            .run_as_erased(context, handle, None, job)
            .await?
            .into_value()
    }

    async fn observe_document_owners_in_txn(
        &self,
        context: RequestContext,
        handle: &TransactionHandle,
        collection: &str,
        doc_ids: &[String],
        identity: Option<identity::Did>,
    ) -> Result<Vec<crate::owners::DocumentOwnerObservation>> {
        self.observe_owners(context, handle, collection, doc_ids, identity, false)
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
        self.observe_access(context, handle, collection, doc_ids, actor, mode)
            .await
    }

    async fn begin_txn(&self, readonly: bool) -> crate::Result<TransactionHandle> {
        self.registry.begin(readonly).await
    }

    async fn begin_txn_as(
        &self,
        context: &RequestContext,
        readonly: bool,
    ) -> crate::Result<TransactionHandle> {
        self.registry.begin_as(context, readonly).await
    }

    async fn commit_txn(&self, handle: &TransactionHandle) -> crate::Result<()> {
        self.commit_confirming(&RequestContext::ambient(), handle)
            .await
    }

    async fn commit_txn_as(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
    ) -> crate::Result<()> {
        self.commit_confirming(context, handle).await
    }

    async fn discard_txn(&self, handle: &TransactionHandle) -> crate::Result<()> {
        self.registry.discard(handle).await
    }

    async fn discard_txn_as(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
    ) -> crate::Result<()> {
        self.registry.discard_as(context, handle).await
    }

    async fn txn_outcome_as(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
    ) -> crate::Result<crate::txn::TransactionOutcome> {
        self.registry.outcome_as(context, handle).await
    }

    async fn add_collection_as(
        &self,
        context: &RequestContext,
        sdl: &str,
        if_exists: schema::IfExists,
    ) -> crate::Result<Vec<schema::CollectionVersion>> {
        self.registry
            .add_collection_as(context, sdl, if_exists)
            .await
    }

    async fn get_collections_as(
        &self,
        context: &RequestContext,
        selector: &schema::CollectionSelector,
    ) -> crate::Result<Vec<schema::CollectionVersion>> {
        self.registry.get_collections_as(context, selector).await
    }

    async fn patch_collection_as(
        &self,
        context: &RequestContext,
        patch: &str,
        migration: Option<lens::LensConfig>,
    ) -> crate::Result<()> {
        self.registry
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
        self.registry
            .create_index_in_txn_as(context, collection, name, fields, kind)
            .await
    }

    async fn drop_index_in_txn_as(
        &self,
        context: &RequestContext,
        collection: &str,
        name: &str,
    ) -> crate::Result<()> {
        self.registry
            .drop_index_in_txn_as(context, collection, name)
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
        self.registry.indexes_in_txn_as(context, collection).await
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
        self.registry.all_indexes_in_txn_as(context).await
    }

    async fn set_active_collection_version_as(
        &self,
        context: &RequestContext,
        version_id: &str,
    ) -> crate::Result<()> {
        self.registry
            .set_active_collection_version_as(context, version_id)
            .await
    }

    async fn truncate_collection_as(
        &self,
        context: &RequestContext,
        name: &str,
        filter: Option<&crate::documents::Filter>,
    ) -> crate::Result<()> {
        self.registry
            .truncate_collection_as(context, name, filter)
            .await
    }

    async fn purge_by_doc_ids_as(
        &self,
        context: &RequestContext,
        name: &str,
        doc_ids: &[document::DocID],
    ) -> crate::Result<usize> {
        self.registry
            .purge_by_doc_ids_as(context, name, doc_ids)
            .await
    }

    async fn add_dac_policy_as(
        &self,
        context: &RequestContext,
        policy: &str,
        nonce: Option<acp::PolicyNonce>,
    ) -> crate::Result<String> {
        self.registry
            .add_dac_policy_as(context, policy, nonce)
            .await
    }

    async fn list_dac_policies_as(
        &self,
        context: &RequestContext,
    ) -> crate::Result<Vec<acp::Policy>> {
        self.registry.list_dac_policies_as(context).await
    }

    async fn get_dac_policy_as(
        &self,
        context: &RequestContext,
        policy_id: &str,
    ) -> crate::Result<Option<acp::Policy>> {
        self.registry.get_dac_policy_as(context, policy_id).await
    }

    async fn acp_light_client_status_as(
        &self,
        context: &RequestContext,
    ) -> crate::Result<acp::LightClientStatus> {
        self.registry.acp_light_client_status_as(context).await
    }

    async fn check_node_access_as(
        &self,
        context: &RequestContext,
        permission: acp::nac::NodePermission,
    ) -> crate::Result<()> {
        self.registry
            .check_node_access_as(context, permission)
            .await
    }

    async fn check_collection_access_as(
        &self,
        context: &RequestContext,
        collection_id: &str,
        permission: acp::nac::NodePermission,
    ) -> crate::Result<()> {
        self.registry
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
        let vars = crate::subscription::variables_to_map(variables);
        let checks = match crate::query_parse::parse_request_with_limits(
            query,
            vars.as_ref(),
            operation_name,
            self.query_limits,
        ) {
            Ok(parsed) => {
                super::nac_scope::checks_for_operation(&parsed, self.effective_provider().as_ref())
                    .await?
                    .checks()
                    .to_vec()
            }
            Err(_) => vec![super::nac_scope::ScopedCheck::node(
                NodePermission::CollectionGet,
            )],
        };
        for check in checks {
            match check.scope {
                super::nac_scope::CheckScope::Collection(collection_id) => {
                    self.registry
                        .check_collection_access_as(context, &collection_id, check.permission)
                        .await?;
                }
                super::nac_scope::CheckScope::Node => {
                    self.registry
                        .check_node_access_as(context, check.permission)
                        .await?;
                }
            }
        }
        Ok(())
    }

    async fn nac_status_as(&self, context: &RequestContext) -> crate::Result<acp::nac::NacStatus> {
        self.registry.nac_status_as(context).await
    }

    async fn explain_nac_subject_as(
        &self,
        context: &RequestContext,
        subject: &str,
    ) -> crate::Result<Vec<acp::nac::PermissionProvenance>> {
        self.registry.explain_nac_subject_as(context, subject).await
    }

    async fn disable_nac_as(&self, context: &RequestContext) -> crate::Result<()> {
        self.registry.disable_nac_as(context).await
    }

    async fn re_enable_nac_as(&self, context: &RequestContext) -> crate::Result<()> {
        self.registry.re_enable_nac_as(context).await
    }

    async fn add_nac_actor_relationship_as(
        &self,
        context: &RequestContext,
        relation: &str,
        target_actor: &str,
    ) -> crate::Result<bool> {
        self.registry
            .add_nac_actor_relationship_as(context, relation, target_actor)
            .await
    }

    async fn change_nac_source_permission_as(
        &self,
        context: &RequestContext,
        edge: &crate::txn::SourcePermission,
    ) -> crate::Result<bool> {
        self.registry
            .change_nac_source_permission_as(context, edge)
            .await
    }

    async fn delete_nac_actor_relationship_as(
        &self,
        context: &RequestContext,
        relation: &str,
        target_actor: &str,
    ) -> crate::Result<bool> {
        self.registry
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
        self.registry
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
        self.registry
            .delete_nac_collection_relationship_as(context, collection, relation, target_actor)
            .await
    }

    async fn set_migration_as(
        &self,
        context: &RequestContext,
        config: &str,
    ) -> crate::Result<String> {
        self.registry.set_migration_as(context, config).await
    }

    async fn add_lens_as(
        &self,
        context: &RequestContext,
        config: lens::LensConfig,
    ) -> crate::Result<String> {
        self.registry.add_lens_as(context, config).await
    }

    async fn list_lenses_as(&self, context: &RequestContext) -> crate::Result<String> {
        self.registry.list_lenses_as(context).await
    }

    async fn delete_collections_as(
        &self,
        context: &RequestContext,
        targets: Vec<String>,
        active_only: bool,
    ) -> crate::Result<()> {
        self.registry
            .delete_collections_as(context, targets, active_only)
            .await
    }

    async fn set_collection_active_as(
        &self,
        context: &RequestContext,
        version_id: &str,
        is_active: bool,
    ) -> crate::Result<schema::CollectionVersion> {
        self.registry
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
        self.registry
            .verify_block_signature_as(context, document_acp, cid, public_key, key_type, caller)
            .await
    }

    fn abandon_txn(&self, handle: &TransactionHandle) {
        self.registry.abandon(handle);
    }

    async fn schema(&self) -> Result<String> {
        let collections = self.collections_map().await?;
        let mut schema_str = String::new();
        for collection in collections.values() {
            schema_str.push_str(&format!("type {} {{\n", collection.name));
            for field in &collection.fields {
                let gql_type = field.kind.graphql_type_name();
                schema_str.push_str(&format!("  {}: {}\n", field.name, gql_type));
            }
            schema_str.push_str("}\n\n");
        }
        Ok(schema_str)
    }
}

/// The response a standalone query's run on a worker ends with, or `None`
/// when the registry runs no such jobs and the query runs on this thread.
fn read_outcome(outcome: crate::Result<QueryResponse>) -> Option<QueryResponse> {
    match outcome {
        Err(QueryError::Transaction(TransactionError::NotSupported(_))) => None,
        Err(
            error @ QueryError::Transaction(
                TransactionError::Execution(_) | TransactionError::Storage(_),
            ),
        ) => Some(answered(Err(error))),
        Err(error) => Some(QueryResponse::error(format!(
            "failed to create implicit read-only transaction: {error}"
        ))),
        outcome => Some(answered(outcome)),
    }
}

impl QueryRunner {
    /// [`QueryExecutor::execute_prepared`] on a runner bound to the request.
    async fn run_prepared(
        &self,
        request: QueryRequest,
        prepared: Option<std::sync::Arc<crate::prepared::PreparedMutations>>,
    ) -> QueryResponse {
        let remembered = (prepared.is_none()
            && request.operation_name.is_none()
            && request.variables.is_none()
            && request.parsed.is_none()
            && request.context.collection_version().is_none())
        .then(|| {
            self.compiled_queries()
                .and_then(|sagax| sagax.remembered(&request.query))
        })
        .flatten();
        if let Some(remembered) = remembered {
            let (context, deadline) = (self.context(), self.deadline());
            let outcome = self
                .drive(&request, Start::Remembered(remembered.clone()), |job| {
                    self.registry.read_as_erased(&context, deadline, job)
                })
                .await;
            if let Some(response) = read_outcome(outcome) {
                return response;
            }
            let began = web_time::Instant::now();
            if let Some(response) = self.answer_remembered_embedded(&request, &remembered).await {
                return response;
            }
            // Here no transaction's deadline spans the request, so what a
            // failed compiled run spent comes out of what follows it.
            if self.compiled_run_failed() {
                let rest = Box::pin(self.run_parsed(request, prepared));
                return within_deadline_on(
                    self.deadline(),
                    began.elapsed(),
                    self.deadline_pool.as_ref(),
                    rest,
                )
                .await
                .unwrap_or_else(|message| {
                    QueryResponse::error(QueryResponseError::from_query_error(
                        crate::error::QueryError::execution(message),
                    ))
                });
            }
        }
        self.run_parsed(request, prepared).await
    }

    /// The rest of [`Self::run_prepared`] for a request no remembered query
    /// answered: parse it and run what it asks for.
    async fn run_parsed(
        &self,
        request: QueryRequest,
        prepared: Option<std::sync::Arc<crate::prepared::PreparedMutations>>,
    ) -> QueryResponse {
        // Convert variables from JSON to RapidHashMap format for the parser
        let variables = convert_variables(&request.variables);

        let parsed = match prepared
            .as_ref()
            .and_then(|prepared| prepared.parsed.as_deref())
        {
            Some(parsed) => Ok(parsed.clone()),
            None if prepared.is_none() => {
                await_with_timeout(
                    self.checked_operation(&request, variables.as_ref()),
                    self.deadline(),
                    self.deadline_pool.as_ref(),
                )
                .await
            }
            None => request.operation(variables.as_ref(), self.query_limits),
        };
        let parsed = match parsed {
            Ok(parsed) => parsed,
            Err(error) => return QueryResponse::from_query_error(error),
        };

        let read = matches!(&parsed, ParsedOperation::Query { .. })
            || matches!(&parsed, ParsedOperation::Export(plan) if !plan.is_mutation());
        if read {
            // A standalone query reads a snapshot of its own on a worker,
            // which nothing registers. Its first run takes a copy of this
            // parse; a registry that runs none leaves the query to the path
            // below, which still holds it.
            let (context, deadline) = (self.context(), self.deadline());
            let outcome = self
                .drive(&request, Start::Parsed(parsed.clone()), |job| {
                    self.registry.read_as_erased(&context, deadline, job)
                })
                .await;
            if let Some(response) = read_outcome(outcome) {
                return response;
            }
        }

        // Validate that all referenced collections exist before execution
        let graphql_text = request.parsed.is_none();
        if let Err(e) = validate_operation(
            &parsed,
            self.effective_provider().as_ref(),
            graphql_text,
            request.checks_filter_shapes(),
        )
        .await
        {
            return QueryResponse::from_query_error(e);
        }

        let decision = check_nac(self, &request.identity, &parsed).await;
        if let Some(denial) = decision.refusal {
            return denial;
        }

        let identity = request.identity.clone();
        // What this request writes is created by its caller.
        let runner = self.for_caller(identity.as_ref());
        // The walk's decided set, installed on the runner every read below
        // goes through: a document, index, full-text or estimate read of a
        // collection it did not decide is refused instead of reaching storage.
        let runner = match decision.backstop {
            Some(decided) => runner.with_backstop(decided),
            None => runner,
        };

        let mut warnings: Vec<GqlWarning> = Vec::new();

        // Route to appropriate handler based on operation type
        // Pass identity and variables through for ACP permission checks and variable substitution
        let execution = Box::pin(async {
            match parsed {
                ParsedOperation::Export(plan) if plan.is_mutation() => {
                    let prepared = prepared.as_deref().ok_or_else(|| {
                        crate::error::QueryError::execution(
                            "@export mutation has no request preparation capsule",
                        )
                    })?;
                    runner
                        .execute_export_batch(plan, request.clone(), identity, prepared)
                        .await
                }
                ParsedOperation::Export(plan) => {
                    runner
                        .execute_export_query(
                            plan,
                            &request,
                            runner.read_fetcher(),
                            identity,
                            &mut warnings,
                        )
                        .await
                }
                ParsedOperation::Query {
                    mut selects,
                    explain,
                    exhaustive,
                } => {
                    if exhaustive {
                        for s in &mut selects {
                            s.exhaustive = true;
                        }
                    }
                    if let Some(explain_type) = explain {
                        runner
                            .explain_query_with_identity_and_vars(
                                &request.query,
                                identity,
                                explain_type,
                                variables.as_ref(),
                                &mut warnings,
                            )
                            .await
                    } else {
                        let result = runner
                            .execute_selects_internal(
                                &selects,
                                runner.read_fetcher().as_ref(),
                                identity,
                                &mut warnings,
                            )
                            .await?;
                        // `run_prepared` serves one request outside any explicit
                        // transaction; a transaction's turn skips remembering
                        // itself (see `run_turn_with_delegation`).
                        if prepared.is_none() {
                            runner
                                .remember(
                                    &request,
                                    &selects,
                                    exhaustive,
                                    runner.effective_provider().as_ref(),
                                    runner.fetcher.as_ref(),
                                )
                                .await;
                        }
                        Ok(result)
                    }
                }
                ParsedOperation::Mutation {
                    mutations, explain, ..
                } => {
                    if let Some(explain_type) = explain {
                        if explain_type == crate::query_parse::ExplainType::Execute {
                            match runner
                                .execute_mutations_explain(
                                    &mutations,
                                    prepared.as_deref(),
                                    identity.clone(),
                                )
                                .await
                            {
                                Ok(explain) => Ok(explain),
                                Err(QueryError::NeedsInput(input)) => {
                                    Err(QueryError::NeedsInput(input))
                                }
                                Err(error) => Ok(Self::mutation_explain_value(
                                    Vec::new(),
                                    vec![error.to_string()],
                                )),
                            }
                        } else {
                            // Return mutation plan instead of executing
                            runner
                                .explain_mutation_with_identity(
                                    &request.query,
                                    identity,
                                    explain_type,
                                )
                                .await
                        }
                    } else {
                        // Use pre-parsed mutations to avoid redundant re-parsing
                        match runner.mutator.as_ref() {
                            Some(mutator) => {
                                let mutator = prepared
                                    .as_ref()
                                    .and_then(|prepared| {
                                        mutator.with_prepared_inputs(prepared.inputs.clone())
                                    })
                                    .unwrap_or_else(|| mutator.clone());
                                runner
                                    .execute_parsed_mutations(
                                        mutations,
                                        mutator,
                                        identity,
                                        None,
                                        prepared.as_deref(),
                                    )
                                    .await
                            }
                            None => Err(crate::error::QueryError::execution(
                                "mutations require a mutator; call with_mutator() first",
                            )),
                        }
                    }
                }
                ParsedOperation::Subscription { .. } => {
                    // Subscriptions require SSE transport - they cannot be executed via regular request/response
                    Err(crate::error::QueryError::SubscriptionNeedsSse)
                }
                ParsedOperation::Introspection { query } => {
                    // Introspection queries are executed against the GraphQL schema
                    runner.execute_introspection(&query).await
                }
            }
        });

        let result =
            await_with_timeout(execution, self.deadline(), self.deadline_pool.as_ref()).await;

        match result {
            Ok(data) => QueryResponse {
                data: Some(data),
                errors: vec![],
                extensions: None,
            }
            .with_warnings(warnings),
            Err(e) => {
                // The caller resolves the input and runs the request again.
                if matches!(e, crate::error::QueryError::NeedsInput(_)) {
                    tracing::debug!(query = %request.query, "Query needs an external input");
                } else if matches!(e, crate::error::QueryError::SubscriptionNeedsSse) {
                    // A subscription without SSE is the caller's mistake, answered with 406.
                    tracing::debug!(query = %request.query, "subscription sent without SSE");
                } else {
                    tracing::error!(
                        query = %request.query,
                        error = %e,
                        "Query execution failed"
                    );
                }
                QueryResponse {
                    data: None,
                    errors: vec![QueryResponseError::from_query_error(e)],
                    extensions: None,
                }
                .with_warnings(warnings)
            }
        }
    }

    /// One wave of a request's external inputs, each by the resolver of its
    /// kind: the runner's own concurrently, the mutator's as one batch, all
    /// in the context of the request this runner serves.
    pub(super) async fn resolve_wave(
        &self,
        inputs: &crate::prepared::PreparedInputMemo,
        wave: Vec<crate::prepared::PreparedInputRequest>,
    ) -> Result<Vec<std::sync::Arc<[u8]>>> {
        let (own, delegated): (Vec<_>, Vec<_>) =
            wave.iter().enumerate().partition(|(_, request)| {
                matches!(
                    request.kind(),
                    crate::prepared::PreparedInputKind::AcpDecision
                        | crate::prepared::PreparedInputKind::WriteValidation
                        | crate::prepared::PreparedInputKind::ReadValidation
                        | crate::prepared::PreparedInputKind::EncryptedSearch
                )
            });
        let own_answers =
            futures::future::try_join_all(own.iter().map(|(_, request)| async move {
                match request.kind() {
                    crate::prepared::PreparedInputKind::AcpDecision => {
                        self.resolve_acp_decision_input(request).await
                    }
                    crate::prepared::PreparedInputKind::WriteValidation => {
                        self.resolve_write_validation_input(request).await
                    }
                    crate::prepared::PreparedInputKind::ReadValidation => {
                        self.resolve_read_validation_input(request).await
                    }
                    _ => self.resolve_encrypted_search_input(request).await,
                }
            }));
        let delegated_answers = async {
            if delegated.is_empty() {
                return Ok(Vec::new());
            }
            let mutator = self.mutator.as_ref().ok_or_else(|| {
                crate::error::QueryError::execution("retry input has no document mutator")
            })?;
            let mutator = mutator
                .with_prepared_inputs(inputs.clone())
                .unwrap_or_else(|| mutator.clone());
            mutator
                .resolve_prepared_inputs_as(
                    &self.context(),
                    delegated
                        .iter()
                        .map(|(_, request)| (*request).clone())
                        .collect(),
                )
                .await
        };
        let (own_answers, delegated_answers) =
            futures::future::try_join(own_answers, delegated_answers).await?;
        let mut answers: Vec<Option<std::sync::Arc<[u8]>>> = vec![None; wave.len()];
        for ((index, _), answer) in own
            .iter()
            .chain(delegated.iter())
            .zip(own_answers.into_iter().chain(delegated_answers))
        {
            answers[*index] = Some(answer);
        }
        answers
            .into_iter()
            .map(|answer| {
                answer.ok_or_else(|| {
                    crate::error::QueryError::execution("an external input went unanswered")
                })
            })
            .collect()
    }

    async fn resolve_write_validation_input(
        &self,
        input: &crate::prepared::PreparedInputRequest,
    ) -> Result<std::sync::Arc<[u8]>> {
        let request: crate::access_hooks::write::WriteValidationInput =
            serde_json::from_slice(input.exact_request()).map_err(|_| {
                crate::error::QueryError::execution("invalid prepared write validation request")
            })?;
        let validator = self.write_validator.as_ref().ok_or_else(|| {
            crate::error::QueryError::execution("write validator changed during retry preparation")
        })?;
        if std::sync::Arc::as_ptr(validator) as *const () as usize != request.validator {
            return Err(crate::error::QueryError::execution(
                "write validator changed during retry preparation",
            ));
        }
        let kind = crate::mapper::MutationType::from_prefix(&request.kind)
            .ok_or_else(|| crate::error::QueryError::execution("invalid prepared mutation kind"))?;
        let identity = request
            .identity
            .as_deref()
            .map(Did::new)
            .transpose()
            .map_err(|_| {
                crate::error::QueryError::execution("invalid identity in write validation request")
            })?;
        let truncate_filter = request.truncate_filter.map(|(conditions, max_depth)| {
            crate::mapper::Filter::from_conditions_with_max_depth(conditions, max_depth)
        });
        validator
            .validate_write(&crate::access_hooks::WriteRequest {
                identity: identity.as_ref(),
                collection: &request.collection,
                kind,
                truncate_filter: truncate_filter.as_ref(),
                doc_ids: &request.doc_ids,
                create_input: &request.create_input,
                update_input: &request.update_input,
                update_ops: &request.update_ops,
            })
            .await?;
        Ok(std::sync::Arc::from(b"ok".as_slice()))
    }

    pub(super) async fn resolve_acp_decision_input(
        &self,
        input: &crate::prepared::PreparedInputRequest,
    ) -> Result<std::sync::Arc<[u8]>> {
        use acp::{DocumentPermission, Identity};
        use serde_json::Value;

        let fields: Vec<Value> = serde_json::from_slice(input.exact_request())
            .map_err(|_| crate::error::QueryError::execution("invalid prepared ACP request"))?;
        let field = |index: usize| -> Result<&str> {
            fields
                .get(index)
                .and_then(Value::as_str)
                .ok_or_else(|| crate::error::QueryError::execution("invalid prepared ACP request"))
        };
        let did = if field(0)? == "anonymous" {
            None
        } else {
            Some(Did::new(field(0)?).map_err(|_| {
                crate::error::QueryError::execution("invalid identity in prepared ACP request")
            })?)
        };
        let bearer = fields.get(5).and_then(Value::as_str).map(str::to_owned);
        let bearer_did = did.as_ref().map(ToString::to_string);
        let acp_identity = did.map(Identity::from).unwrap_or(Identity::Anonymous);
        let response = acp::with_request_bearer(&self.acp, bearer_did, bearer, |acp| async move {
            let response = if field(1)? == "registration" {
                let registration = acp
                    .document_registration(field(2)?, field(3)?, field(4)?)
                    .await
                    .map_err(crate::error::QueryError::from_acp)?;
                serde_json::to_vec(&registration)
            } else if field(1)? == "owner" {
                let owner = acp
                    .get_doc_owner(field(2)?, field(3)?, field(4)?)
                    .await
                    .map_err(crate::error::QueryError::from_acp)?;
                serde_json::to_vec(&owner)
            } else if field(4)? == "writer" {
                let decision = acp
                    .create_access_decision(
                        &acp_identity,
                        field(1)?,
                        field(2)?,
                        field(3)?,
                        "writer",
                    )
                    .await
                    .map_err(|error| {
                        crate::error::QueryError::permission_denied(format!(
                            "create authorization failed: {error}"
                        ))
                    })?;
                serde_json::to_vec(&decision)
            } else {
                let permission = match field(1)? {
                    "read" => DocumentPermission::Read,
                    "update" => DocumentPermission::Update,
                    "delete" => DocumentPermission::Delete,
                    _ => {
                        return Err(crate::error::QueryError::execution(
                            "invalid prepared ACP permission",
                        ))
                    }
                };
                let allowed = acp
                    .check_doc_access(&acp_identity, permission, field(2)?, field(3)?, field(4)?)
                    .await
                    .map_err(crate::error::QueryError::from_acp)?;
                serde_json::to_vec(&allowed)
            }
            .map_err(|error| crate::error::QueryError::execution(error.to_string()))?;
            Ok::<_, crate::error::QueryError>(response)
        })
        .await
        .map_err(|error| match error {
            // A refused create is the provider's answer, not a missing one.
            error @ crate::error::QueryError::PermissionDenied(_) => error,
            // A strict request names nothing about the document it could not
            // check; any other keeps the provider's words, as before.
            error => self.access_check_failure(error, |error| match error {
                crate::error::QueryError::AcpProviderUnavailable(message) => {
                    crate::error::QueryError::Execution(message)
                }
                other => other,
            }),
        })?;
        Ok(std::sync::Arc::from(response))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use async_trait::async_trait;
    use document::Document;
    use serde_json::json;

    use crate::fetcher::{DocFetcher, FetchByIdsResult};
    use crate::test_utils::{MockFetcher, MockTxnRegistry};

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn caller_deadline_uses_its_configured_node_pool() {
        workers::block_on(async {
            let pool = workers::Pool::start(workers::Config::unplaced(1)).unwrap();
            pool.shutdown_blocking().unwrap();
            let runner =
                QueryRunner::new(MockFetcher::new(), vec![]).with_deadline_pool(Some(pool));

            let result = runner
                .prepare_request(&QueryRequest::new("{ probe }"))
                .await;

            let error = result.unwrap_err().to_string();
            assert!(
                error.contains("deadline could not be kept: the worker pool is shut down"),
                "{error}"
            );
        })
        .unwrap();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_run_with_no_time_left_does_not_start() {
        workers::block_on(async {
            let limit = std::time::Duration::from_secs(2);
            for spent in [limit, limit + std::time::Duration::from_millis(1)] {
                let ready = std::future::ready(());
                let outcome = within_deadline_on(Some(limit), spent, None, ready).await;
                assert_eq!(outcome, Err(timed_out(limit)), "spent {spent:?}");
            }
        })
        .unwrap();
    }

    #[test]
    fn truncate_uses_collection_truncate_permission() {
        let parsed = ParsedOperation::Mutation {
            mutations: vec![crate::mapper::Mutation::truncate("Users")],
            excluded: Vec::new(),
            explain: None,
        };

        assert_eq!(
            permission_for_operation(&parsed),
            Some(NodePermission::CollectionTruncate)
        );
    }

    struct ChangingFetcher {
        call_count: std::sync::atomic::AtomicUsize,
    }

    impl ChangingFetcher {
        fn new() -> Self {
            Self {
                call_count: std::sync::atomic::AtomicUsize::new(0),
            }
        }

        fn make_doc(&self, name: String) -> Document {
            let mut doc = crate::test_utils::test_doc(&["name"]);
            doc.set_id(document::DocID::new_v0_from_seed(&name));
            doc.set("name", serde_json::Value::String(name)).unwrap();
            doc
        }
    }

    #[cfg_attr(not(target_arch = "wasm32"), async_trait)]
    #[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
    impl DocFetcher for ChangingFetcher {
        /// A mock has no storage, so a document's short id is its 1-based position
        /// in the collection, mirroring how the real allocator hands them out.
        async fn stream_by_doc_short_ids(
            &self,
            collection_name: &str,
            doc_short_ids: &[u64],
            show_deleted: bool,
        ) -> Result<Box<dyn crate::doc_stream::DocStream>> {
            let all = self
                .get_all_with_deleted(collection_name, show_deleted)
                .await?;
            let picked = doc_short_ids
                .iter()
                .filter_map(|id| all.get(id.checked_sub(1)? as usize).cloned())
                .collect();
            Ok(Box::new(crate::doc_stream::VecStream::new(picked)))
        }
        async fn get_all(&self, _collection_name: &str) -> Result<Vec<Document>> {
            let call = self
                .call_count
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                + 1;
            Ok(vec![self.make_doc(format!("auto-{call}"))])
        }

        /// In-memory mock: there is no storage to stream from.
        async fn stream_all_with_deleted(
            &self,
            collection_name: &str,
            show_deleted: bool,
        ) -> Result<Box<dyn crate::doc_stream::DocStream>> {
            Ok(Box::new(crate::doc_stream::VecStream::new(
                self.get_all_with_deleted(collection_name, show_deleted)
                    .await?,
            )))
        }

        async fn get_by_ids(
            &self,
            collection_name: &str,
            _doc_ids: &[String],
        ) -> Result<FetchByIdsResult> {
            let docs = self.get_all(collection_name).await?;
            Ok(FetchByIdsResult::all_found(docs))
        }

        async fn get_by_field_value(
            &self,
            collection_name: &str,
            _field_name: &str,
            _value: &str,
        ) -> Result<Vec<Document>> {
            self.get_all(collection_name).await
        }
    }

    fn make_users_doc(name: &str) -> Document {
        let mut doc = crate::test_utils::test_doc(&["name"]);
        doc.set_id(document::DocID::new_v0_from_seed(name));
        doc.set("name", serde_json::Value::String(name.to_string()))
            .unwrap();
        doc
    }

    #[test]
    fn execute_uses_implicit_read_txn_when_registry_is_available() {
        workers::block_on(async {
            let collections = crate::parse_sdl("type Users { name: String }").expect("schema");

            let txn_fetcher = MockFetcher::new();
            txn_fetcher.add_doc("Users", make_users_doc("txn-snapshot"));

            let runner = QueryRunner::with_registry(
                ChangingFetcher::new(),
                collections,
                MockTxnRegistry::new(txn_fetcher),
            );

            let response = runner
                .execute(QueryRequest::new(
                    "{ first: Users { name } second: Users { name } }",
                ))
                .await;

            assert!(
                !response.has_errors(),
                "unexpected errors: {:?}",
                response.errors
            );
            assert_eq!(
                response.data,
                Some(json!({
                    "first": [{"name": "txn-snapshot"}],
                    "second": [{"name": "txn-snapshot"}],
                }))
            );
        })
        .unwrap()
    }
}
