//! GraphQL query handlers.

use std::convert::Infallible;

use axum::{
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::{
        sse::{Event, Sse},
        IntoResponse,
    },
    Json,
};
use serde::Deserialize;
use serde_json::Value as JsonValue;

use query::executor::{QueryRequest, QueryResponse, SUBSCRIPTION_NEEDS_SSE_ERROR_CODE};

fn empty_string_as_none<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let opt: Option<String> = Option::deserialize(deserializer)?;
    Ok(opt.filter(|s| !s.is_empty()))
}
use query::subscription::{
    is_subscription_operation_with_limits, response_has_data, subscription_accepts_doc_id,
    subscription_accepts_origin, subscription_doc_ids_with_limits,
    subscription_to_scoped_query_with_limits, validate_subscription_with_limits,
};
use query::{parse_request_with_limits, ParsedOperation, QueryLimits};

use crate::error::{pool_failure, HttpError};
use crate::handlers::closing::next_unless_closing;
use crate::identity_extractor::ExtractIdentity;
use crate::nac_guard::require_permission;
use crate::query_context::{
    execute_in_txn_with_context, execute_with_context, execute_with_resolved_context,
};
use crate::router::{AppState, NodePermission};

use super::TX_HEADER_NAME;

fn record_response_metrics(response: &QueryResponse) {
    if let Some(surface) = escaped_conflict_surface(response) {
        telemetry::record_escaped_conflict(surface);
    }
}

fn escaped_conflict_surface(response: &QueryResponse) -> Option<&'static str> {
    response.is_transaction_conflict().then_some("graphql")
}

/// Check if a query references `encrypted_` fields and P2P is disabled.
///
/// Go DefraDB only generates `encrypted_<Collection>` GraphQL fields when P2P
/// is enabled. Returns a schema validation error matching Go's format if the
/// query references encrypted fields but P2P is not available.
///
/// Parses the query into an AST to avoid false positives from `encrypted_`
/// appearing inside string literals (e.g. filter values).
pub(crate) fn check_encrypted_fields(state: &AppState, query: &str) -> Result<(), HttpError> {
    if state.p2p.is_some() {
        return Ok(());
    }
    let parsed = match parse_request_with_limits(query, None, None, state.query_limits) {
        Ok(p) => p,
        Err(_) => return Ok(()),
    };
    let encrypted_select = match &parsed {
        ParsedOperation::Query { selects, .. } => selects.iter().find(|s| s.is_encrypted),
        ParsedOperation::Subscription { select, .. } => {
            if select.is_encrypted {
                Some(select.as_ref())
            } else {
                None
            }
        }
        _ => None,
    };
    if let Some(select) = encrypted_select {
        return Err(HttpError::BadRequest(format!(
            "Cannot query field \"encrypted_{}\" on type \"Query\".",
            select.collection_name
        )));
    }
    Ok(())
}

/// Fast check for whether a query could be a subscription.
///
/// Returns `false` if the query definitely starts with `mutation` or `query` or `{`,
/// which means it cannot be a subscription. Returns `true` if the query might be a
/// subscription (starts with `subscription` or is ambiguous), requiring a full parse.
fn might_be_subscription(query: &str) -> bool {
    let trimmed = query.trim_start();
    // mutation/query/anonymous queries are definitely not subscriptions
    !(trimmed.starts_with("mutation") || trimmed.starts_with("query") || trimmed.starts_with('{'))
}

/// Check if a request has an `Accept: text/event-stream` header.
fn wants_sse(headers: &HeaderMap) -> bool {
    headers
        .get("accept")
        .and_then(|v| v.to_str().ok())
        .map(|v| v.contains("text/event-stream"))
        .unwrap_or(false)
}

/// Determine the NAC permission required for a GraphQL query string.
///
/// - Query operations → `DocumentRead`
/// - Delete mutations → `DocumentDelete`
/// - Other mutations → `DocumentUpdate`
/// - Subscriptions → `DocumentRead`
/// - Introspection → `DocumentRead`
pub(crate) fn graphql_required_permission(
    query: &str,
    operation_name: Option<&str>,
    limits: QueryLimits,
) -> NodePermission {
    graphql_operation(query, operation_name, limits).0
}

/// The refusal a GraphQL GET whose operation is a mutation answers.
const GET_MUTATION_REFUSED: &str =
    "mutations are not allowed over GET /graphql: send them with POST";

/// Whether a GraphQL GET would run a mutation: any operation of the document
/// `operationName` names, or of the whole document without one, as the
/// executor considers them. A document this cannot parse the executor cannot
/// parse either, so nothing it holds runs.
fn selects_mutation(query: &str, operation_name: Option<&str>) -> bool {
    use graphql_parser::query::{Definition, OperationDefinition};

    let Ok(document) = graphql_parser::parse_query::<String>(query) else {
        return false;
    };
    document.definitions.iter().any(|definition| {
        let Definition::Operation(OperationDefinition::Mutation(mutation)) = definition else {
            return false;
        };
        operation_name.is_none_or(|name| mutation.name.as_deref() == Some(name))
    })
}

/// The permission and write flag of the operation the request selects: a
/// document holding several operations runs the one `operationName` names.
fn graphql_operation(
    query: &str,
    operation_name: Option<&str>,
    limits: QueryLimits,
) -> (NodePermission, bool) {
    match parse_request_with_limits(query, None, operation_name, limits) {
        Ok(ParsedOperation::Mutation { mutations, .. }) => {
            if mutations
                .iter()
                .any(|m| m.mutation_type == query::MutationType::Delete)
            {
                (NodePermission::DocumentDelete, true)
            } else {
                (NodePermission::DocumentUpdate, true)
            }
        }
        Err(_) if query.trim_start().starts_with("mutation") => {
            (NodePermission::DocumentRead, true)
        }
        _ => (NodePermission::DocumentRead, false),
    }
}

pub(crate) fn mark_write_error_outcome(response: &mut QueryResponse, is_write: bool) {
    if !is_write {
        return;
    }
    for error in &mut response.errors {
        let outcome = match error.code() {
            Some(
                query::executor::TXN_CONFLICT_ERROR_CODE
                | query::executor::TXN_RETRY_EXHAUSTED_ERROR_CODE
                | query::executor::PERMISSION_DENIED_ERROR_CODE
                | query::executor::DELEGATION_OUTSIDE_WINDOW_ERROR_CODE
                | query::executor::WRITE_AUTHORITY_UNAVAILABLE_ERROR_CODE
                | query::executor::SECONDARY_RELATION_ERROR_CODE
                | query::executor::UNKNOWN_MUTATION_COLLECTION_ERROR_CODE
                | query::executor::DOCUMENT_ALREADY_EXISTS_ERROR_CODE
                | query::executor::DOCUMENT_DELETED_ERROR_CODE
                | query::executor::UNIQUE_CONSTRAINT_VIOLATION_ERROR_CODE,
            ) => Some(query::txn::WriteOutcome::Aborted),
            Some(query::executor::STORAGE_FULL_ERROR_CODE) => {
                Some(query::txn::WriteOutcome::Indeterminate)
            }
            Some(_) => None,
            None if error.is_invalid_request() => Some(query::txn::WriteOutcome::Aborted),
            None => None,
        };
        let Some(outcome) = outcome else {
            continue;
        };
        let extensions = error.extensions.take().unwrap_or_default();
        error.extensions = Some(query::executor::QueryResponseErrorExtensions {
            outcome: Some(outcome),
            ..extensions
        });
    }
}

/// GraphQL POST request handler.
///
/// Accepts JSON body: { query, operationName?, variables? }
/// Identity is extracted from the Authorization header and used for ACP checks.
///
/// # NAC Permission Model
///
/// Permission is determined by parsing the query:
/// - Query operations require `DocumentRead` permission
/// - Delete mutations require `DocumentDelete` permission
/// - Other mutations require `DocumentUpdate` permission
///
/// This matches Go DefraDB's per-operation permission model where each
/// operation type has its own permission requirement.
pub async fn graphql(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    Json(mut request): Json<QueryRequest>,
) -> Result<Json<QueryResponse>, HttpError> {
    // Validate encrypted field queries require P2P
    check_encrypted_fields(&state, &request.query)?;

    // Enforce NAC permission before executing the query
    let (permission, is_write) = graphql_operation(
        &request.query,
        request.operation_name.as_deref(),
        state.query_limits,
    );
    require_permission(&state, &identity, permission)
        .await
        .map_err(|error| match is_write {
            true => error.write_aborted(),
            false => error,
        })?;

    // Wire identity from Authorization header into the request
    request.identity = identity.did().cloned();
    let mut response = execute_with_context(&state, &identity, request).await;
    mark_write_error_outcome(&mut response, is_write);
    record_response_metrics(&response);
    if response.has_errors() {
        tracing::warn!(errors = ?response.errors, "GraphQL POST query returned errors");
    }
    Ok(Json(response))
}

/// GraphQL GET request query parameters.
#[derive(Debug, Clone, Deserialize)]
pub struct GraphqlQueryParams {
    pub query: String,
    #[serde(rename = "operationName")]
    pub operation_name: Option<String>,
    pub variables: Option<String>,
}

/// GraphQL GET request handler.
///
/// Accepts query parameters: ?query=...&operationName=...&variables=...
/// Identity is extracted from the Authorization header and used for ACP checks.
///
/// GET runs reads only: a request that could run a mutation (a mutation the
/// document holds, or the one `operationName` names) is refused with a 400
/// before anything runs (`defra.http.graphql_get_read_only`). Go runs it;
/// mutations go through `POST /graphql`, which checks write permission. The
/// rest requires `DocumentRead` permission when NAC is enabled.
pub async fn graphql_get(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    Query(params): Query<GraphqlQueryParams>,
) -> Result<Json<QueryResponse>, HttpError> {
    if selects_mutation(&params.query, params.operation_name.as_deref()) {
        return Err(HttpError::BadRequest(GET_MUTATION_REFUSED.to_owned()).write_aborted());
    }

    // Validate encrypted field queries require P2P
    check_encrypted_fields(&state, &params.query)?;

    require_permission(&state, &identity, NodePermission::DocumentRead).await?;

    let variables: Option<JsonValue> = match params.variables {
        Some(v) => match serde_json::from_str(&v) {
            Ok(parsed) => Some(parsed),
            Err(e) => {
                tracing::warn!(error = %e, "Invalid JSON in variables query parameter");
                return Ok(Json(QueryResponse::error(format!(
                    "invalid JSON in 'variables' parameter: {}",
                    e
                ))));
            }
        },
        None => None,
    };

    let request = QueryRequest {
        query: params.query,
        operation_name: params.operation_name,
        variables,
        identity: identity.did().cloned(),
        context: Default::default(),
        parsed: None,
        filter_origin: Default::default(),
        known_inputs: None,
    };

    let response = execute_with_context(&state, &identity, request).await;
    record_response_metrics(&response);
    if response.has_errors() {
        tracing::warn!(errors = ?response.errors, "GraphQL GET query returned errors");
    }
    Ok(Json(response))
}

/// Extended GraphQL request with optional transaction ID.
#[derive(Debug, Clone, Deserialize)]
pub struct TransactionalQueryRequest {
    pub query: String,
    #[serde(
        rename = "operationName",
        default,
        deserialize_with = "empty_string_as_none"
    )]
    pub operation_name: Option<String>,
    pub variables: Option<JsonValue>,
    pub txn_id: Option<String>,
}

/// GraphQL POST request handler with optional transaction and SSE subscription support.
/// Identity is extracted from the Authorization header and used for ACP checks.
///
/// # Subscription Support (Go-compatible)
///
/// If the query is a subscription and the request has `Accept: text/event-stream`,
/// the handler streams results as SSE events (matching Go DefraDB's `/graphql` handler).
/// If the query is a subscription without SSE Accept header, returns 406 Not Acceptable.
///
/// # Transaction ID
///
/// Transaction ID can be provided in two ways (Go-compatible):
/// 1. `x-defradb-tx` header (preferred by Go DefraDB clients)
/// 2. `txn_id` field in request body
///
/// Header takes precedence if both are provided.
///
/// # NAC Permission Model
///
/// Permission is determined by parsing the query:
/// - Query operations require `DocumentRead` permission
/// - Delete mutations require `DocumentDelete` permission
/// - Other mutations require `DocumentUpdate` permission
///
/// This matches Go DefraDB's per-operation permission model.
pub async fn graphql_transactional(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Json(request): Json<TransactionalQueryRequest>,
) -> Result<axum::response::Response, HttpError> {
    // Validate encrypted field queries require P2P
    check_encrypted_fields(&state, &request.query)?;

    // Enforce NAC permission before executing the query
    let (permission, is_write) = graphql_operation(
        &request.query,
        request.operation_name.as_deref(),
        state.query_limits,
    );

    // Check if this is a subscription query.
    // Fast path: skip the full GraphQL parse for mutations/queries (the common case).
    // Only do the full parse when the query might be a subscription.
    // A subscription sent without SSE runs as a plain request, as Go's does,
    // so an invalid one reports its GraphQL errors; a valid one is refused
    // after it, below.
    let subscription = might_be_subscription(&request.query)
        && is_subscription_operation_with_limits(
            &request.query,
            request.variables.as_ref(),
            request.operation_name.as_deref(),
            state.query_limits,
        );
    if subscription && wants_sse(&headers) {
        require_permission(&state, &identity, permission).await?;
        // Validate before opening the stream. The per-event path enforces the
        // same rules, but by then the only place left to report a failure is
        // the log -- the caller would hold a healthy stream that never fires.
        validate_subscription_with_limits(
            &request.query,
            request.operation_name.as_deref(),
            state.query_limits,
        )
        .map_err(|error| HttpError::BadRequest(error.to_string()))?;
        return graphql_sse(state, identity, request)
            .await
            .map(|sse| sse.into_response());
    }

    let query_request = QueryRequest {
        query: request.query,
        operation_name: request.operation_name,
        variables: request.variables,
        identity: identity.did().cloned(),
        context: Default::default(),
        parsed: None,
        filter_origin: Default::default(),
        known_inputs: None,
    };

    // Check for transaction ID in header first (Go-compatible), then body
    let txn_id = headers
        .get(TX_HEADER_NAME)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string())
        .or(request.txn_id);

    let mut response = match txn_id {
        Some(txn_id_str) => {
            require_permission(&state, &identity, permission)
                .await
                .map_err(|error| match is_write {
                    true => error.write_aborted(),
                    false => error,
                })?;
            let handle = match txn_id_str.parse() {
                Ok(h) => h,
                Err(_) => {
                    let error = query::executor::QueryResponseError::new(format!(
                        "Invalid transaction ID: {txn_id_str}"
                    ));
                    let error = match is_write {
                        true => error.with_outcome(query::txn::WriteOutcome::Aborted),
                        false => error,
                    };
                    let response = QueryResponse::error(error);
                    return Ok(Json(response).into_response());
                }
            };
            execute_in_txn_with_context(&state, &identity, query_request, handle).await
        }
        // The permission check and the query run as one task on the query's
        // worker, its storage reads with it.
        None => {
            let target = query::pooled::request_target(&query_request);
            let pool = state.pool.clone();
            let ran = workers::run_on(pool.as_ref(), target, move || async move {
                require_permission(&state, &identity, permission).await?;
                Ok::<_, HttpError>(execute_with_context(&state, &identity, query_request).await)
            })
            .await;
            ran.map_err(|error| pool_failure("graphql", error))??
        }
    };
    mark_write_error_outcome(&mut response, is_write);

    if subscription
        && response
            .errors
            .iter()
            .any(|error| error.code() == Some(SUBSCRIPTION_NEEDS_SSE_ERROR_CODE))
    {
        return Err(HttpError::NotAcceptable(
            "invalid subscription transport".to_string(),
        ));
    }

    record_response_metrics(&response);
    if response.has_errors() {
        tracing::warn!(errors = ?response.errors, "GraphQL query returned errors");
    }
    Ok(Json(response).into_response())
}

/// SSE subscription handler.
///
/// Streams subscription results as Server-Sent Events, matching Go DefraDB's
/// `/graphql` SSE behavior. Each update event triggers the subscription query
/// to be re-executed against the current database state. A subscription sent
/// with the `x-defradb-origin` header skips, before any query, the updates
/// made by requests sent with the same tag (Go has no such header).
///
/// SSE event format:
/// - `event: next` + `data: {json}` for each result
/// - `event: complete` + `data: {}` when the stream ends, which it also does
///   once the server's edge stops admitting requests
async fn graphql_sse(
    state: AppState,
    identity: ExtractIdentity,
    request: TransactionalQueryRequest,
) -> Result<Sse<impl futures::Stream<Item = Result<Event, Infallible>>>, HttpError> {
    let event_bus = state.event_bus.as_ref().ok_or_else(|| {
        HttpError::ServiceUnavailable("event bus is not available for subscriptions".to_string())
    })?;

    let mut subscription = event_bus.subscribe_closing_on_overflow(&[events::EventName::Update]);
    let query_str = request.query;
    let operation_name = request.operation_name;
    let variables = request.variables;
    let did = identity.did().cloned();
    // Updates the subscriber's own tagged requests made are skipped.
    let origin = identity.context().origin().map(str::to_owned);
    let acting_did = did.as_ref().map(|d| d.as_str().to_string());
    // Every per-event query presents the subscriber's bearer.
    let bearer = defra_core::RequestContext::default().with_bearer(
        acting_did.clone(),
        did.as_ref()
            .and_then(|did| identity.context().bearer_token_for(did.as_str())),
    );

    // Signing configuration is fixed; authorization is resolved for each event.
    let signing_config = crate::query_context::resolve_signing_config(&state, &identity);

    let subscription_doc_ids_filter = subscription_doc_ids_with_limits(
        &query_str,
        variables.as_ref(),
        operation_name.as_deref(),
        state.query_limits,
    );

    let query_limits = state.query_limits;
    let executor = state.executor.clone();
    let closing = state.edge.closing();

    let stream = async_stream::stream! {
        let mut closing = std::pin::pin!(closing);
        // Subscribed above; now the request runs once as a plain request,
        // raced with closing. An invalid request the plain path refuses (a
        // filter naming an unknown field) is this stream's only result, as
        // Go's is.
        let mut open = QueryRequest::new(query_str.clone()).with_context(bearer.clone());
        if did.is_some() {
            open = open.with_identity(did.clone());
        }
        if let Some(ref op_name) = operation_name {
            open = open.with_operation_name(op_name.clone());
        }
        if let Some(ref vars) = variables {
            open = open.with_variables(vars.clone());
        }
        let check = async {
            let dac_bypass = crate::query_context::resolve_dac_bypass(&state, &identity).await;
            Some(execute_with_resolved_context(
                &state.edge, executor.clone(), open, signing_config.clone(), dac_bypass, acting_did.clone(),
            ).await)
        };
        let refused = match next_unless_closing(closing.as_mut(), check).await {
            None => true,
            Some(response) => match query::subscription::open_failure(&response) {
                None => false,
                // A check that may pass later does not end the stream, unlike
                // Go's: the next update runs the query again.
                Some(query::subscription::OpenFailure::Transient(error)) => {
                    tracing::warn!(%error, "GraphQL subscription open check failed transiently; keeping the stream");
                    false
                }
                Some(query::subscription::OpenFailure::Invalid(_)) => {
                    if let Ok(json) = serde_json::to_string(&QueryResponse { data: None, ..response }) {
                        yield Ok(Event::default().event("next").data(json));
                    }
                    true
                }
            },
        };
        while let Some(message) = match refused {
            true => None,
            false => next_unless_closing(closing.as_mut(), subscription.recv()).await,
        } {
            let dropped = subscription.check_and_reset_dropped();
            if dropped != 0 {
                tracing::warn!(dropped, "GraphQL subscription lost updates; ending stream for resynchronization");
                break;
            }
            if let Some(update) = message.as_update() {
                if !subscription_accepts_origin(origin.as_deref(), update.origin.as_deref()) {
                    continue;
                }
                let event_doc_id = update.doc_id.clone();

                if !subscription_accepts_doc_id(
                    subscription_doc_ids_filter.as_deref(),
                    &event_doc_id,
                ) {
                    continue;
                }

                let cid_str = update.cid.to_string();
                let query_text = match subscription_to_scoped_query_with_limits(
                    &query_str,
                    &event_doc_id,
                    &cid_str,
                    operation_name.as_deref(),
                    query_limits,
                ) {
                    Ok(query) => query,
                    Err(error) => {
                        tracing::warn!(error = %error, "failed to scope subscription query");
                        break;
                    }
                };

                let mut req = QueryRequest::new(query_text).with_context(bearer.clone());
                if did.is_some() {
                    req = req.with_identity(did.clone());
                }
                if let Some(ref op_name) = operation_name {
                    req = req.with_operation_name(op_name.clone());
                }
                if let Some(ref vars) = variables {
                    req = req.with_variables(vars.clone());
                }
                let dac_bypass = crate::query_context::resolve_dac_bypass(&state, &identity).await;
                let response = execute_with_resolved_context(
                    &state.edge, executor.clone(), req, signing_config.clone(), dac_bypass, acting_did.clone(),
                ).await;

                // Empty successful results may be filtered by document authorization.
                if !response.has_errors() && !response_has_data(&response) {
                    continue;
                }

                let failed = response.has_errors();
                match serde_json::to_string(&response) {
                    Ok(json) => yield Ok(Event::default().event("next").data(json)),
                    Err(error) => {
                        tracing::warn!(%error, "failed to serialize subscription response");
                        break;
                    }
                };
                if failed { break; }
            }
        }

        // Stream ended — send complete event
        yield Ok(Event::default().event("complete").data("{}"));
    };

    Ok(Sse::new(stream))
}

/// GraphQL WebSocket handler for subscriptions.
///
/// Subscriptions over WebSocket are not yet implemented.
/// This handler returns 501 Not Implemented.
pub async fn graphql_ws_handler() -> impl IntoResponse {
    (
        StatusCode::NOT_IMPLEMENTED,
        "GraphQL subscriptions over WebSocket are not yet implemented",
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use query::executor::QueryExecutor;

    use super::*;
    use crate::{router::AppStateBuilder, MockQueryExecutor};

    fn state_with_limits(query_limits: QueryLimits) -> AppState {
        AppStateBuilder::new(
            Arc::new(MockQueryExecutor::new()) as Arc<dyn QueryExecutor>,
            edge::testing::edge(),
        )
        .with_query_limits(query_limits)
        .build()
    }

    fn deep_encrypted_query(depth: usize) -> String {
        let mut query = "query { encrypted_User ".to_string();
        for level in 0..depth {
            query.push_str(&format!("{{ f{level} "));
        }
        query.push_str("{ leaf }");
        for _ in 0..depth {
            query.push('}');
        }
        query.push_str(" }");
        query
    }

    #[test]
    fn encrypted_field_preparse_uses_configured_query_depth_limit() {
        let query = deep_encrypted_query(30);
        assert!(query::parse_request(&query).is_err());

        let default_state = state_with_limits(QueryLimits::default());
        assert!(check_encrypted_fields(&default_state, &query).is_ok());

        let raised_state = state_with_limits(QueryLimits {
            max_query_depth: 100,
            ..QueryLimits::default()
        });
        let err = check_encrypted_fields(&raised_state, &query).unwrap_err();

        match err {
            HttpError::BadRequest(message) => {
                assert!(message.contains("Cannot query field \"encrypted_User\""));
            }
            other => panic!("expected encrypted field validation error, got {other:?}"),
        }
    }

    #[test]
    fn response_metrics_count_only_typed_conflicts() {
        assert_eq!(
            escaped_conflict_surface(&QueryResponse::error("validation failed")),
            None
        );
        assert_eq!(
            escaped_conflict_surface(&QueryResponse::transaction_conflict("conflict")),
            Some("graphql")
        );
    }

    #[test]
    fn write_errors_carry_only_the_outcome_the_server_knows() {
        let mut response = QueryResponse {
            data: None,
            errors: vec![
                query::executor::QueryResponseError::from_query_error(
                    query::error::QueryError::InvalidMutationInput("x".into()),
                ),
                query::executor::QueryResponseError::new("conflict")
                    .with_code(query::executor::TXN_CONFLICT_ERROR_CODE),
                query::executor::QueryResponseError::new("disk full")
                    .with_code(query::executor::STORAGE_FULL_ERROR_CODE),
                query::executor::QueryResponseError::new("untyped"),
            ],
            extensions: None,
        };

        mark_write_error_outcome(&mut response, true);

        assert_eq!(
            response.errors[0]
                .extensions
                .as_ref()
                .and_then(|extensions| extensions.outcome),
            Some(query::txn::WriteOutcome::Aborted)
        );
        assert_eq!(
            response.errors[1]
                .extensions
                .as_ref()
                .and_then(|extensions| extensions.outcome),
            Some(query::txn::WriteOutcome::Aborted)
        );
        assert_eq!(
            response.errors[2]
                .extensions
                .as_ref()
                .and_then(|extensions| extensions.outcome),
            Some(query::txn::WriteOutcome::Indeterminate)
        );
        assert!(response.errors[3].extensions.is_none());
    }

    #[test]
    fn read_errors_are_not_given_a_write_outcome() {
        let mut response = QueryResponse::transaction_conflict("conflict");
        mark_write_error_outcome(&mut response, false);
        assert_eq!(
            response.errors[0]
                .extensions
                .as_ref()
                .and_then(|extensions| extensions.outcome),
            None
        );
    }

    #[test]
    fn a_malformed_mutation_is_still_a_write() {
        assert_eq!(
            graphql_operation("mutation { add_User(", None, QueryLimits::default()),
            (NodePermission::DocumentRead, true)
        );
    }

    #[test]
    fn the_operation_a_request_names_decides_its_permission() {
        let document =
            "query Read { User { name } } mutation Write { add_User(input: {}) { _docID } }";
        assert_eq!(
            graphql_operation(document, Some("Write"), QueryLimits::default()),
            (NodePermission::DocumentUpdate, true)
        );
        assert_eq!(
            graphql_operation(document, Some("Read"), QueryLimits::default()),
            (NodePermission::DocumentRead, false)
        );
    }

    #[test]
    #[mantra_macros::req_test("defra.http.graphql_get_read_only")]
    fn a_get_refuses_every_mutation_it_could_run() {
        let document =
            "query Read { User { name } } mutation Write($name: String!) { add_User(input: {name: $name}) { _docID } }";
        assert!(selects_mutation(document, Some("Write")));
        assert!(selects_mutation(document, None));
        assert!(!selects_mutation(document, Some("Read")));
        assert!(selects_mutation(
            "mutation { add_User(input: {}) { _docID } }",
            None
        ));
        assert!(!selects_mutation("{ User { name } }", None));
        assert!(!selects_mutation("mutation { add_User(", None));
    }
}
