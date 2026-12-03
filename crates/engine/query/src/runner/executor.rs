//! QueryExecutor trait implementation for QueryRunner.

use async_trait::async_trait;
use rapidhash::RapidHashMap;
use serde_json::Value as JsonValue;
use std::future::Future;
use tracing::instrument;

use acp::nac::NodePermission;
use defra_core::RequestContext;
use identity::Did;

use crate::error::{QueryError, Result, TransactionError};
use crate::executor::{GqlWarning, QueryExecutor, QueryRequest, QueryResponse, QueryResponseError};
use crate::query_parse::{validate_operation, ParsedOperation};
use crate::txn::{TransactionHandle, TransactionRegistry};

use super::turn::answered;
use super::{DocFetcher, QueryRunner};

/// `future`'s output, or why its deadline ended it first: `limit` passed, or
/// the deadline could not be kept. A worker runs its timer locally; an
/// off-worker caller uses the process default. A browser keeps no deadline:
/// the future runs to its end.
pub async fn within_deadline<F: Future>(
    limit: Option<std::time::Duration>,
    future: F,
) -> std::result::Result<F::Output, String> {
    within_deadline_on(limit, None, future).await
}

/// [`within_deadline`] using an explicit owner for off-worker timers.
async fn within_deadline_on<F: Future>(
    limit: Option<std::time::Duration>,
    deadline_pool: Option<&workers::Pool>,
    future: F,
) -> std::result::Result<F::Output, String> {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(limit) = limit {
        return workers::timeout_on(deadline_pool, limit, future)
            .await
            .map_err(|error| match error {
                workers::Error::TimedOut => timed_out(limit),
                error => format!("the query's deadline could not be kept: {error}"),
            });
    }
    #[cfg(target_arch = "wasm32")]
    let _ = (limit, deadline_pool);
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
async fn await_with_timeout<T, F: Future<Output = Result<T>>>(
    future: F,
    limit: Option<std::time::Duration>,
    deadline_pool: Option<&workers::Pool>,
) -> Result<T> {
    within_deadline_on(limit, deadline_pool, future)
        .await
        .map_err(crate::error::QueryError::execution)?
}

/// Map a parsed operation to the required NAC permission.
pub(super) fn permission_for_operation(parsed: &ParsedOperation) -> NodePermission {
    match parsed {
        ParsedOperation::Query { .. } => NodePermission::DocumentRead,
        ParsedOperation::Subscription { .. } => NodePermission::DocumentRead,
        ParsedOperation::Introspection { .. } => NodePermission::DocumentRead,
        ParsedOperation::Mutation { mutations, .. } => {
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
            }
        }
    }
}

/// Check NAC permission and return a denial response if not authorized.
///
/// Go enforces NAC at the data layer — denied queries return HTTP 200 with
/// empty data (not a GraphQL error). We match that by returning an empty
/// JSON object as data when NAC denies a request.
pub(super) async fn check_nac<F: DocFetcher + 'static, R: crate::txn::TransactionRegistry>(
    runner: &QueryRunner<F, R>,
    identity: &Option<Did>,
    parsed: &ParsedOperation,
) -> Option<QueryResponse> {
    let did = match identity {
        Some(d) => d.clone(),
        None => Did::wildcard(),
    };
    let permission = permission_for_operation(parsed);
    if !runner.nac.check_permission(&did, permission).await {
        return Some(QueryResponse::success(serde_json::json!({})));
    }
    None
}

/// Convert JSON variables from request format to parser format.
/// Variables in requests are `Option<JsonValue>` (a JSON object), but the
/// parser expects `Option<RapidHashMap<String, JsonValue>>`.
pub(super) fn convert_variables(
    variables: &Option<JsonValue>,
) -> Option<RapidHashMap<String, JsonValue>> {
    variables.as_ref().and_then(|v| {
        if let JsonValue::Object(map) = v {
            Some(map.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        } else {
            None // Non-object variables are ignored (invalid per GraphQL spec)
        }
    })
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl<F: DocFetcher + 'static, R: TransactionRegistry> QueryExecutor for QueryRunner<F, R> {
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
        let runner = runner.for_caller(runner.resolve_identity(request.identity.clone()).as_ref());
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
            Err(error) => return QueryResponse::error(QueryResponseError::from_query_error(error)),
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
                Err(error) => {
                    return QueryResponse::error(QueryResponseError::from_query_error(error))
                }
            }
        }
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
        let runner = self.for_query(&request);
        let (context, deadline) = (runner.context(), runner.deadline());
        let outcome = runner
            .drive(&request, None, |job| {
                runner.registry.run_as(&context, handle, deadline, job)
            })
            .await;
        answered(outcome)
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

    async fn begin_txn(
        &self,
        readonly: bool,
    ) -> std::result::Result<TransactionHandle, TransactionError> {
        self.registry.begin(readonly).await
    }

    async fn begin_txn_as(
        &self,
        context: &RequestContext,
        readonly: bool,
    ) -> std::result::Result<TransactionHandle, TransactionError> {
        self.registry.begin_as(context, readonly).await
    }

    async fn commit_txn(
        &self,
        handle: &TransactionHandle,
    ) -> std::result::Result<(), TransactionError> {
        self.commit_confirming(&RequestContext::ambient(), handle)
            .await
    }

    async fn commit_txn_as(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
    ) -> std::result::Result<(), TransactionError> {
        self.commit_confirming(context, handle).await
    }

    async fn discard_txn(
        &self,
        handle: &TransactionHandle,
    ) -> std::result::Result<(), TransactionError> {
        self.registry.discard(handle).await
    }

    async fn discard_txn_as(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
    ) -> std::result::Result<(), TransactionError> {
        self.registry.discard_as(context, handle).await
    }

    async fn txn_outcome_as(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
    ) -> std::result::Result<crate::txn::TransactionOutcome, TransactionError> {
        self.registry.outcome_as(context, handle).await
    }

    async fn add_collection_as(
        &self,
        context: &RequestContext,
        sdl: &str,
        if_exists: schema::IfExists,
    ) -> std::result::Result<Vec<schema::CollectionVersion>, TransactionError> {
        self.registry
            .add_collection_as(context, sdl, if_exists)
            .await
    }

    async fn get_collections_as(
        &self,
        context: &RequestContext,
        selector: &schema::CollectionSelector,
    ) -> std::result::Result<Vec<schema::CollectionVersion>, TransactionError> {
        self.registry.get_collections_as(context, selector).await
    }

    async fn patch_collection_as(
        &self,
        context: &RequestContext,
        patch: &str,
        migration: Option<lens::LensConfig>,
    ) -> std::result::Result<(), TransactionError> {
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
    ) -> std::result::Result<schema::IndexDescription, TransactionError> {
        self.registry
            .create_index_in_txn_as(context, collection, name, fields, kind)
            .await
    }

    async fn drop_index_in_txn_as(
        &self,
        context: &RequestContext,
        collection: &str,
        name: &str,
    ) -> std::result::Result<(), TransactionError> {
        self.registry
            .drop_index_in_txn_as(context, collection, name)
            .await
    }

    async fn indexes_in_txn_as(
        &self,
        context: &RequestContext,
        collection: &str,
    ) -> std::result::Result<
        (
            schema::CollectionVersion,
            rapidhash::RapidHashMap<u32, defra_core::ActionExecution>,
        ),
        TransactionError,
    > {
        self.registry.indexes_in_txn_as(context, collection).await
    }

    async fn set_active_collection_version_as(
        &self,
        context: &RequestContext,
        version_id: &str,
    ) -> std::result::Result<(), TransactionError> {
        self.registry
            .set_active_collection_version_as(context, version_id)
            .await
    }

    async fn truncate_collection_as(
        &self,
        context: &RequestContext,
        name: &str,
        filter: Option<&crate::documents::Filter>,
    ) -> std::result::Result<(), TransactionError> {
        self.registry
            .truncate_collection_as(context, name, filter)
            .await
    }

    async fn purge_by_doc_ids_as(
        &self,
        context: &RequestContext,
        name: &str,
        doc_ids: &[document::DocID],
    ) -> std::result::Result<usize, TransactionError> {
        self.registry
            .purge_by_doc_ids_as(context, name, doc_ids)
            .await
    }

    async fn add_dac_policy_as(
        &self,
        context: &RequestContext,
        policy: &str,
        nonce: Option<acp::PolicyNonce>,
    ) -> std::result::Result<String, TransactionError> {
        self.registry
            .add_dac_policy_as(context, policy, nonce)
            .await
    }

    async fn list_dac_policies_as(
        &self,
        context: &RequestContext,
    ) -> std::result::Result<Vec<acp::Policy>, TransactionError> {
        self.registry.list_dac_policies_as(context).await
    }

    async fn get_dac_policy_as(
        &self,
        context: &RequestContext,
        policy_id: &str,
    ) -> std::result::Result<Option<acp::Policy>, TransactionError> {
        self.registry.get_dac_policy_as(context, policy_id).await
    }

    async fn acp_light_client_status_as(
        &self,
        context: &RequestContext,
    ) -> std::result::Result<acp::LightClientStatus, TransactionError> {
        self.registry.acp_light_client_status_as(context).await
    }

    async fn nac_status_as(
        &self,
        context: &RequestContext,
    ) -> std::result::Result<acp::nac::NacStatus, TransactionError> {
        self.registry.nac_status_as(context).await
    }

    async fn explain_nac_subject_as(
        &self,
        context: &RequestContext,
        subject: &str,
    ) -> std::result::Result<Vec<acp::nac::PermissionProvenance>, TransactionError> {
        self.registry.explain_nac_subject_as(context, subject).await
    }

    async fn disable_nac_as(
        &self,
        context: &RequestContext,
    ) -> std::result::Result<(), TransactionError> {
        self.registry.disable_nac_as(context).await
    }

    async fn re_enable_nac_as(
        &self,
        context: &RequestContext,
    ) -> std::result::Result<(), TransactionError> {
        self.registry.re_enable_nac_as(context).await
    }

    async fn add_nac_actor_relationship_as(
        &self,
        context: &RequestContext,
        relation: &str,
        target_actor: &str,
    ) -> std::result::Result<bool, TransactionError> {
        self.registry
            .add_nac_actor_relationship_as(context, relation, target_actor)
            .await
    }

    async fn change_nac_source_permission_as(
        &self,
        context: &RequestContext,
        edge: &crate::txn::SourcePermission,
    ) -> std::result::Result<bool, TransactionError> {
        self.registry
            .change_nac_source_permission_as(context, edge)
            .await
    }

    async fn delete_nac_actor_relationship_as(
        &self,
        context: &RequestContext,
        relation: &str,
        target_actor: &str,
    ) -> std::result::Result<bool, TransactionError> {
        self.registry
            .delete_nac_actor_relationship_as(context, relation, target_actor)
            .await
    }

    async fn set_migration_as(
        &self,
        context: &RequestContext,
        config: &str,
    ) -> std::result::Result<String, TransactionError> {
        self.registry.set_migration_as(context, config).await
    }

    async fn add_lens_as(
        &self,
        context: &RequestContext,
        config: lens::LensConfig,
    ) -> std::result::Result<String, TransactionError> {
        self.registry.add_lens_as(context, config).await
    }

    async fn list_lenses_as(
        &self,
        context: &RequestContext,
    ) -> std::result::Result<String, TransactionError> {
        self.registry.list_lenses_as(context).await
    }

    async fn delete_collections_as(
        &self,
        context: &RequestContext,
        targets: Vec<String>,
        active_only: bool,
    ) -> std::result::Result<(), TransactionError> {
        self.registry
            .delete_collections_as(context, targets, active_only)
            .await
    }

    async fn set_collection_active_as(
        &self,
        context: &RequestContext,
        version_id: &str,
        is_active: bool,
    ) -> std::result::Result<schema::CollectionVersion, TransactionError> {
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
    ) -> std::result::Result<(), TransactionError> {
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

impl<F: DocFetcher + 'static, R: TransactionRegistry> QueryRunner<F, R> {
    /// [`QueryExecutor::execute_prepared`] on a runner bound to the request.
    async fn run_prepared(
        &self,
        request: QueryRequest,
        prepared: Option<std::sync::Arc<crate::prepared::PreparedMutations>>,
    ) -> QueryResponse {
        // Convert variables from JSON to RapidHashMap format for the parser
        let variables = convert_variables(&request.variables);

        // Fast path: check `sagax` GraphQL text cache for repeated parameterless root selects.
        let mut cached_gql_hit: Option<std::sync::Arc<crate::sagax_bridge::CachedGraphQlEntry>> =
            None;
        let parsed = if prepared.is_none()
            && request.variables.is_none()
            && request.parsed.is_none()
            && !request.checks_filter_shapes()
        {
            if let Some(ref sagax) = self.sagax {
                if sagax.config().enable_graphql_cache {
                    cached_gql_hit = sagax.graphql_cache.get(&request.query);
                }
            }
            if let Some(ref cached) = cached_gql_hit {
                Ok(cached.parsed.clone())
            } else {
                await_with_timeout(
                    self.checked_operation(&request, variables.as_ref()),
                    self.deadline(),
                    self.deadline_pool.as_ref(),
                )
                .await
            }
        } else {
            match prepared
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
            }
        };
        let parsed = match parsed {
            Ok(parsed) => parsed,
            Err(error) => return QueryResponse::error(QueryResponseError::from_query_error(error)),
        };

        if matches!(&parsed, ParsedOperation::Query { .. }) {
            // A standalone query reads a snapshot of its own on a worker,
            // which nothing registers. Its first run takes a copy of this
            // parse; a registry that runs none leaves the query to the path
            // below, which still holds it.
            let (context, deadline) = (self.context(), self.deadline());
            match self
                .drive(&request, Some(parsed.clone()), |job| {
                    self.registry.read_as(&context, deadline, job)
                })
                .await
            {
                Err(TransactionError::NotSupported(_)) => {}
                Err(error @ (TransactionError::Execution(_) | TransactionError::Storage(_))) => {
                    return answered(Err(error));
                }
                Err(error) => {
                    return QueryResponse::error(format!(
                        "failed to create implicit read-only transaction: {}",
                        error
                    ));
                }
                outcome => return answered(outcome),
            }
        }

        // Fast-path cache execution when transaction registry is NoOp (standalone/embedded).
        if let Some(ref cached) = cached_gql_hit {
            if let Some(denial) = check_nac(self, &request.identity, &parsed).await {
                return denial;
            }
            if let Ok(collection) = self.get_collection(&cached.collection_name).await {
                if collection.version_id == cached.version_id
                    && collection.policy.is_none()
                    && self.read_validator.is_none()
                    && collection.query.is_none()
                    && collection.chunk_of.is_none()
                {
                    let exec_fut = Box::pin(async {
                        match crate::sagax_bridge::exec::execute_lowered(
                            &cached.lowered,
                            self.fetcher.as_ref(),
                        )
                        .await
                        {
                            Ok(Some(val)) => {
                                let mut map = serde_json::Map::with_capacity(1);
                                map.insert(cached.output_key.clone(), val);
                                Ok(JsonValue::Object(map))
                            }
                            Ok(None) => Err(QueryError::execution("sagax cache miss")),
                            Err(e) => Err(e),
                        }
                    });
                    if let Ok(Ok(data)) =
                        await_with_timeout(exec_fut, self.deadline(), self.deadline_pool.as_ref())
                            .await
                            .map(Ok::<_, QueryError>)
                    {
                        return QueryResponse::success(data);
                    }
                }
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
            return QueryResponse::error(
                QueryResponseError::new(e.to_string()).with_invalid_request(e.is_invalid_request()),
            );
        }

        // NAC check uses the raw request identity (not default fallback).
        // The default_identity is for document ACP, not node access control.
        if let Some(denial) = check_nac(self, &request.identity, &parsed).await {
            return denial;
        }

        let cacheable_gql = prepared.is_none()
            && request.variables.is_none()
            && request.parsed.is_none()
            && !request.checks_filter_shapes();

        // Resolve effective identity: request identity takes precedence over default
        let identity = self.resolve_identity(request.identity);
        // What this request writes is created by its caller.
        let runner = self.for_caller(identity.as_ref());

        let mut warnings: Vec<GqlWarning> = Vec::new();

        // Route to appropriate handler based on operation type
        // Pass identity and variables through for ACP permission checks and variable substitution
        let execution = Box::pin(async {
            match parsed {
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
                        // Populate `sagax` GraphQL fast-path cache lazily for clean parameterless selects.
                        if cacheable_gql
                            && selects.len() == 1
                            && !exhaustive
                            && runner.read_validator.is_none()
                        {
                            if let Some(ref sagax) = runner.sagax {
                                if sagax.config().enable_graphql_cache
                                    && sagax.graphql_cache.get(&request.query).is_none()
                                {
                                    let sel = &selects[0];
                                    if let Ok(col) = runner.get_collection(&sel.collection_name).await {
                                        if col.policy.is_none()
                                            && col.query.is_none()
                                            && col.chunk_of.is_none()
                                        {
                                            if let Ok(engine) = sagax.collection_engine(&col) {
                                                if let Ok(Some(lowered)) =
                                                    crate::sagax_bridge::lower::lower_select(
                                                        sel,
                                                        &col,
                                                        &engine,
                                                        runner.fetcher.supports_index_queries(),
                                                    )
                                                {
                                                    let output_key = sel.field.output_name().to_owned();
                                                    let entry = std::sync::Arc::new(
                                                        crate::sagax_bridge::CachedGraphQlEntry {
                                                            version_id: col.version_id.clone(),
                                                            collection_name: sel.collection_name.clone(),
                                                            output_key,
                                                            parsed: ParsedOperation::Query {
                                                                selects: selects.clone(),
                                                                explain: None,
                                                                exhaustive: false,
                                                            },
                                                            lowered: std::sync::Arc::new(lowered),
                                                        },
                                                    );
                                                    sagax.graphql_cache.insert(request.query.clone(), entry);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        runner
                            .execute_selects_internal(
                                selects,
                                runner.fetcher.as_ref(),
                                identity,
                                &mut warnings,
                            )
                            .await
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
            .await
            .map_err(crate::error::QueryError::execution)?;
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
            let response = if field(1)? == "registered" {
                let registered = acp
                    .is_doc_registered(field(2)?, field(3)?, field(4)?)
                    .await
                    .map_err(crate::error::QueryError::from_acp)?;
                serde_json::to_vec(&registered)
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

    #[test]
    fn truncate_uses_collection_truncate_permission() {
        let parsed = ParsedOperation::Mutation {
            mutations: vec![crate::mapper::Mutation::truncate("Users")],
            excluded: Vec::new(),
            explain: None,
        };

        assert_eq!(
            permission_for_operation(&parsed),
            NodePermission::CollectionTruncate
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
