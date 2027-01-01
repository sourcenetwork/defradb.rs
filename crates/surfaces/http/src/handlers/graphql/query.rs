//! GraphQL query handlers.

use std::convert::Infallible;

use axum::{
    extract::{Query, State},
    http::HeaderMap,
    response::{
        sse::{Event, Sse},
        IntoResponse, Response,
    },
    Json,
};
use futures::future::Either;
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
use db::stream::delivery::{self, DeliveryQuery, SubscriptionRequest};
use defra_core::thread_bounds::MaybeBoxFuture;
use query::subscription::{
    selected_operation_is_subscription_with_limits, subscription_collection_filter,
    subscription_collection_name_with_limits,
};
use query::{parse_request_with_limits, ParsedOperation, QueryLimits};

use crate::error::http_error_from_backend_message;
use crate::error::{pool_failure, HttpError};
use crate::handlers::delivery::sse;
use crate::identity_extractor::ExtractIdentity;
use crate::query_context::{
    execute_in_txn_with_context, execute_with_context, execute_with_resolved_context,
};
use crate::router::AppState;

use super::streamed::json_response;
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
pub(crate) fn check_encrypted_fields(state: &AppState, query: &str) -> crate::Result<()> {
    if state.p2p.is_some() {
        return Ok(());
    }
    let parsed = match parse_request_with_limits(query, None, None, state.query_limits) {
        Ok(p) => p,
        Err(_) => return Ok(()),
    };
    let encrypted_collection = match &parsed {
        ParsedOperation::Query { selects, .. } => selects
            .iter()
            .find(|s| s.is_encrypted)
            .map(|select| select.collection_name.as_str()),
        ParsedOperation::Export(plan) => plan.encrypted_collection(),
        _ => None,
    };
    if let Some(collection) = encrypted_collection {
        return Err(HttpError::BadRequest(format!(
            "Cannot query field \"encrypted_{collection}\" on type \"Query\"."
        )));
    }
    Ok(())
}

/// Fast check for whether a query could be a subscription.
///
/// Without an operation name, leading mutation/query/anonymous forms take the
/// plain request path. Named requests must inspect the whole document instead.
fn might_be_subscription(query: &str) -> bool {
    let trimmed = query.trim_start();
    !(trimmed.starts_with("mutation") || trimmed.starts_with("query") || trimmed.starts_with('{'))
}

/// A subscription needs an explicit, acceptable event-stream range. Accept
/// can be a single list or several field lines (RFC 9110 sections 5.2, 12.5.1).
fn wants_sse(headers: &HeaderMap) -> bool {
    headers
        .get_all(axum::http::header::ACCEPT)
        .iter()
        .filter_map(|field| field.to_str().ok())
        .flat_map(|field| split_unquoted(field, ','))
        .any(accepts_event_stream)
}

// A comma or semicolon in a quoted parameter is data, not a separator.
fn split_unquoted(value: &str, separator: char) -> impl Iterator<Item = &str> {
    let mut quoted = false;
    let mut escaped = false;
    value.split(move |c| {
        if escaped {
            escaped = false;
        } else if c == '"' {
            quoted = !quoted;
        } else if quoted && c == '\\' {
            escaped = true;
        } else if !quoted && c == separator {
            return true;
        }
        false
    })
}

fn accepts_event_stream(range: &str) -> bool {
    let mut parts = split_unquoted(range, ';').map(str::trim);
    if !parts
        .next()
        .is_some_and(|media| media.eq_ignore_ascii_case("text/event-stream"))
    {
        return false;
    }
    let mut weighted = false;
    for param in parts {
        let (name, value) = param.split_once('=').unwrap_or((param, ""));
        if name.trim().eq_ignore_ascii_case("q") {
            if weighted || !positive_quality(value.trim()) {
                return false;
            }
            weighted = true;
        }
    }
    true
}

// RFC 9110 section 12.4.2: at most three fractional digits, no exponent.
fn positive_quality(value: &str) -> bool {
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    if fraction.len() > 3 || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let nonzero = fraction.bytes().any(|b| b != b'0');
    matches!((whole, nonzero), ("0", true) | ("1", false))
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

/// Whether the operation a GraphQL request selects is a mutation, which may
/// commit; a malformed one that starts as a mutation counts as one. A
/// document holding several operations runs the one `operationName` names.
pub(crate) fn graphql_is_write(
    query: &str,
    operation_name: Option<&str>,
    limits: QueryLimits,
) -> bool {
    match parse_request_with_limits(query, None, operation_name, limits) {
        Ok(ParsedOperation::Export(plan)) if plan.is_mutation() => true,
        Ok(ParsedOperation::Mutation { .. }) => true,
        Ok(_) => false,
        Err(_) => query.trim_start().starts_with("mutation"),
    }
}

pub(crate) fn mark_write_error_outcome(response: &mut QueryResponse, is_write: bool) {
    if !is_write {
        return;
    }
    for error in &mut response.errors {
        // An outcome the engine already decided wins over the code's default:
        // a latched refusal keeps `STORAGE_FULL` and reports `aborted`, since
        // it applies nothing (`defra.txn.commit_outcome.not_committed`).
        if error.has_commit_outcome() {
            continue;
        }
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
/// # Node access
///
/// The query engine decides node access for the operation, as Go's database
/// does: a refusal is a GraphQL error in a `200` response, as Go answers.
pub async fn graphql(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    Json(mut request): Json<QueryRequest>,
) -> crate::Result<Response> {
    // Validate encrypted field queries require P2P
    check_encrypted_fields(&state, &request.query)?;

    let is_write = graphql_is_write(
        &request.query,
        request.operation_name.as_deref(),
        state.query_limits,
    );

    // Wire identity from Authorization header into the request
    request.identity = identity.did().cloned();
    let mut response = execute_with_context(&state, &identity, request).await;
    mark_write_error_outcome(&mut response, is_write);
    record_response_metrics(&response);
    if response.has_errors() {
        tracing::warn!(errors = ?response.errors, "GraphQL POST query returned errors");
    }
    Ok(json_response(response))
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
/// mutations go through `POST /graphql`. The query engine decides node
/// access, as for [`graphql`].
pub async fn graphql_get(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    Query(params): Query<GraphqlQueryParams>,
) -> crate::Result<Response> {
    if selects_mutation(&params.query, params.operation_name.as_deref()) {
        return Err(HttpError::BadRequest(GET_MUTATION_REFUSED.to_owned()).write_aborted());
    }

    // Validate encrypted field queries require P2P
    check_encrypted_fields(&state, &params.query)?;

    let variables: Option<JsonValue> = match params.variables {
        Some(v) => match serde_json::from_str(&v) {
            Ok(parsed) => Some(parsed),
            Err(e) => {
                tracing::warn!(error = %e, "Invalid JSON in variables query parameter");
                return Ok(json_response(QueryResponse::error(format!(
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
    };

    let response = execute_with_context(&state, &identity, request).await;
    record_response_metrics(&response);
    if response.has_errors() {
        tracing::warn!(errors = ?response.errors, "GraphQL GET query returned errors");
    }
    Ok(json_response(response))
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
/// # Node access
///
/// The query engine decides node access, as for [`graphql`]. Opening an SSE
/// subscription asks the core for `get-collection`, the permission Go's
/// read checks, before the stream starts.
pub async fn graphql_transactional(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Json(request): Json<TransactionalQueryRequest>,
) -> crate::Result<Response> {
    let is_write = graphql_is_write(
        &request.query,
        request.operation_name.as_deref(),
        state.query_limits,
    );

    // Named selection can choose a subscription after a query in the document.
    // A subscription sent without SSE runs as a plain request, as Go's does,
    // so an invalid one reports its GraphQL errors; a valid one is refused
    // after it, below.
    let subscription = (request.operation_name.is_some() || might_be_subscription(&request.query))
        && selected_operation_is_subscription_with_limits(
            &request.query,
            request.operation_name.as_deref(),
            state.query_limits,
        );
    if subscription && wants_sse(&headers) {
        return graphql_sse(state, identity, request)
            .await
            .map(|sse| sse.into_response());
    }

    // SSE validates against Subscription, not the query-only encrypted fields.
    check_encrypted_fields(&state, &request.query)?;

    let query_request = QueryRequest {
        query: request.query,
        operation_name: request.operation_name,
        variables: request.variables,
        identity: identity.did().cloned(),
        context: Default::default(),
        parsed: None,
        filter_origin: Default::default(),
    };

    // Check for transaction ID in header first (Go-compatible), then body
    let txn_id = headers
        .get(TX_HEADER_NAME)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string())
        .or(request.txn_id);

    let mut response = match txn_id {
        Some(txn_id_str) => {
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
                    return Ok(json_response(response));
                }
            };
            execute_in_txn_with_context(&state, &identity, query_request, handle).await
        }
        None => {
            let target = query::pooled::request_target(&query_request);
            let pool = state.pool.clone();
            let ran = workers::run_on(pool.as_ref(), target, move || async move {
                execute_with_context(&state, &identity, query_request).await
            })
            .await;
            ran.map_err(|error| pool_failure("graphql", error))?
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
    Ok(json_response(response))
}

/// SSE subscription handler.
///
/// Streams subscription results as Server-Sent Events, matching Go DefraDB's
/// `/graphql` SSE behavior. Each update event triggers the subscription query
/// to be re-executed against the current database state. A subscription sent
/// with the `x-defradb-origin` header skips, before any query, the updates
/// made by requests sent with the same tag (Go has no such header). A plain
/// collection selection skips, before any query, another collection's
/// updates, as Go's does.
///
/// SSE event format:
/// - `event: next` + `data: {json}` for each result
/// - `event: complete` + `data: {}` when the stream ends, which it also does
///   once the server's edge stops admitting requests
async fn graphql_sse(
    state: AppState,
    identity: ExtractIdentity,
    request: TransactionalQueryRequest,
) -> crate::Result<Sse<impl futures::Stream<Item = Result<Event, Infallible>>>> {
    // The text's refusal is a fact of the schema, not of the caller's access
    // or the node's state, so it is answered first, as Go does: before the
    // access check, which has no root to scope for an unsupported one, and
    // before anything subscribes.
    if let Some(refusal) = delivery::refused_open(
        &request.query,
        request.variables.as_ref(),
        request.operation_name.as_deref(),
        state.query_limits,
    ) {
        return Ok(sse(Either::Left(refusal)));
    }
    state
        .executor
        .check_subscription_access_as(
            &identity.context(),
            &request.query,
            request.variables.as_ref(),
            request.operation_name.as_deref(),
        )
        .await
        .map_err(|error| http_error_from_backend_message(error.to_string()))?;
    // Validate before opening the stream. The per-event path enforces the
    // same rules, but by then the only place left to report a failure is
    // the log -- the caller would hold a healthy stream that never fires.
    let mut subscription_check = query::QueryRequest::new(request.query.clone());
    if let Some(op_name) = request.operation_name.clone() {
        subscription_check = subscription_check.with_operation_name(op_name);
    }
    if let Some(ref variables) = request.variables {
        subscription_check = subscription_check.with_variables(variables.clone());
    }
    query::QueryExecutor::validate_subscription_request(
        state.executor.as_ref(),
        &subscription_check,
    )
    .await
    .map_err(|error| HttpError::BadRequest(error.to_string()))?;
    let event_bus = state.event_bus.as_ref().ok_or_else(|| {
        HttpError::ServiceUnavailable("event bus is not available for subscriptions".to_string())
    })?;

    let did = identity.did().cloned();
    let acting_did = did.as_ref().map(|d| d.as_str().to_string());
    // Every per-event query presents the subscriber's bearer; the delivery
    // skips the updates the subscriber's own tagged requests made.
    let context = defra_core::RequestContext::default()
        .with_bearer(
            acting_did.clone(),
            did.as_ref()
                .and_then(|did| identity.context().bearer_token_for(did.as_str())),
        )
        .with_origin(identity.context().origin().map(str::to_owned));
    let collection_id = subscription_collection_id(
        &state,
        &request.query,
        request.variables.as_ref(),
        request.operation_name.as_deref(),
    )
    .await;
    let subscriber = SubscriptionRequest {
        query: request.query,
        operation_name: request.operation_name,
        variables: request.variables,
        identity: did,
        context,
        limits: state.query_limits,
        collection_id,
    };
    // Subscribed only now: the stream owns the handle, so a refusal by the
    // open query or a client that goes away drops it and leaves the bus.
    let subscription = event_bus.subscribe_closing_on_overflow(&[events::EventName::Update]);
    let closing = state.edge.closing();
    // Signing configuration is fixed; authorization is resolved for each event.
    let queries = SubscriberQueries {
        signing_config: crate::query_context::resolve_signing_config(&state, &identity),
        acting_did,
        state,
        identity,
    };
    Ok(sse(Either::Right(delivery::graphql(
        subscription,
        subscriber,
        closing,
        queries,
    ))))
}

/// The stable ID of the collection a subscription's plain root selection
/// reads, resolved once when the stream opens, so the delivery skips another
/// collection's update before its query. `None`, for every other shape, a
/// view, or a name the lookup cannot resolve, skips nothing: a lookup that
/// fails is traced, and the stream keeps every update rather than going
/// silent.
async fn subscription_collection_id(
    state: &AppState,
    query: &str,
    variables: Option<&serde_json::Value>,
    operation_name: Option<&str>,
) -> Option<String> {
    let name = subscription_collection_name_with_limits(
        query,
        variables,
        operation_name,
        state.query_limits,
    )?;
    match state
        .collection_lookup
        .as_ref()?
        .find_collection_by_name(&name)
        .await
    {
        Ok(found) => found.as_ref().and_then(subscription_collection_filter),
        Err(error) => {
            tracing::warn!(%error, %name, "GraphQL subscription could not resolve its collection; handling every update");
            None
        }
    }
}

/// The queries a GraphQL subscription runs, in its subscriber's context.
struct SubscriberQueries {
    state: AppState,
    identity: ExtractIdentity,
    signing_config: Option<defra_core::signing::SigningConfig>,
    acting_did: Option<String>,
}

impl DeliveryQuery for SubscriberQueries {
    fn run(&self, request: QueryRequest) -> MaybeBoxFuture<'_, QueryResponse> {
        Box::pin(async move {
            let dac_bypass =
                crate::query_context::resolve_dac_bypass(&self.state, &self.identity).await;
            execute_with_resolved_context(
                &self.state.edge,
                self.state.executor.clone(),
                request,
                self.signing_config.clone(),
                dac_bypass,
                self.acting_did.clone(),
            )
            .await
        })
    }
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

    /// A node without P2P refuses an `@export` block that reads an
    /// `encrypted_` root here, with a bad request, also when a fragment
    /// reaches the root.
    #[test]
    fn an_export_block_reading_an_encrypted_root_is_a_bad_request() {
        let state = state_with_limits(QueryLimits::default());
        for query in [
            r#"query { encrypted_Book { docIDs @export(as: "ids") } }"#,
            r#"query { ... on Query { encrypted_Book { docIDs @export(as: "ids") } } }"#,
            r#"query { ...Read } fragment Read on Query { encrypted_Book { docIDs @export(as: "ids") } }"#,
            r#"query { _cursor { encrypted_Book { docIDs @export(as: "ids") } } }"#,
            r#"query { _cursor { ...Read } } fragment Read on Book { encrypted_Book { docIDs @export(as: "ids") } }"#,
        ] {
            match check_encrypted_fields(&state, query) {
                Err(HttpError::BadRequest(message)) => assert_eq!(
                    message, "Cannot query field \"encrypted_Book\" on type \"Query\".",
                    "{query}"
                ),
                other => panic!("expected a bad request for {query}, got {other:?}"),
            }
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

    /// The engine's typed outcome survives the code-based pass. A latched
    /// refusal keeps `STORAGE_FULL` yet reports `aborted`, because it applies
    /// nothing; before, the code alone made it `indeterminate`
    /// (`defra.txn.commit_outcome.not_committed`).
    #[test]
    fn a_latched_refusal_keeps_the_aborted_outcome_the_engine_decided() {
        let latched =
            query::error::QueryError::Storage(storage::Error::from(regolith::Error::WalLatched {
                source: std::io::Error::new(
                    std::io::ErrorKind::StorageFull,
                    "injected full storage",
                ),
            }));
        let mut response = QueryResponse {
            data: None,
            errors: vec![query::executor::QueryResponseError::from_query_error(
                latched,
            )],
            extensions: None,
        };

        mark_write_error_outcome(&mut response, true);

        assert_eq!(
            response.errors[0].code(),
            Some(query::executor::STORAGE_FULL_ERROR_CODE)
        );
        assert_eq!(
            response.errors[0]
                .extensions
                .as_ref()
                .and_then(|extensions| extensions.outcome),
            Some(query::txn::WriteOutcome::Aborted)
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
        assert!(graphql_is_write(
            "mutation { add_User(",
            None,
            QueryLimits::default()
        ));
    }

    #[test]
    fn the_operation_a_request_names_decides_whether_it_writes() {
        let document =
            "query Read { User { name } } mutation Write { add_User(input: {}) { _docID } }";
        assert!(graphql_is_write(
            document,
            Some("Write"),
            QueryLimits::default()
        ));
        assert!(!graphql_is_write(
            document,
            Some("Read"),
            QueryLimits::default()
        ));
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
