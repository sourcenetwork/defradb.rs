//! Query execution trait for HTTP/API layer integration.
//!
//! This module defines the interface between the HTTP layer and the query execution engine.
//! The HTTP crate depends on this trait, allowing parallel development of HTTP and query execution.

use std::sync::Arc;

use async_trait::async_trait;
use defra_core::thread_bounds::{MaybeBoxFuture, MaybeSend};
use defra_core::RequestContext;
use identity::Did;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use storage::corekv::MaybeSendSync;

use crate::error::{Result, TransactionError};
use crate::txn::{TransactionHandle, WriteOutcome};

/// Where an asynchronous request's response goes: called once, on the
/// thread that finished the request (see [`QueryExecutor::execute_then`]).
/// `Send` on native targets, not required to be in the browser.
pub trait Respond: FnOnce(QueryResponse) + MaybeSend + 'static {}

impl<F> Respond for F where F: FnOnce(QueryResponse) + MaybeSend + 'static {}

/// A boxed [`Respond`].
pub type ResponseCallback = Box<dyn Respond>;

/// One replayable operation. Run requests sequentially with [`QueryExecutor::execute`]
/// on the supplied executor. Each invocation gets a fresh transaction; rebuild
/// all results there and do not retain the executor or publish any side effects.
#[cfg(not(target_arch = "wasm32"))]
pub type AtomicOperation =
    Arc<dyn Fn(Arc<dyn QueryExecutor>) -> crate::mutator::MutationBatchFuture + Send + Sync>;
#[cfg(target_arch = "wasm32")]
pub type AtomicOperation =
    Arc<dyn Fn(Arc<dyn QueryExecutor>) -> crate::mutator::MutationBatchFuture>;

/// Stable GraphQL extension code for retryable transaction conflicts.
pub const TXN_CONFLICT_ERROR_CODE: &str = "TXN_CONFLICT";
pub const TXN_RETRY_EXHAUSTED_ERROR_CODE: &str = "TXN_RETRY_EXHAUSTED";

/// An explicit authorization refusal, distinct from an empty filtered read.
pub const PERMISSION_DENIED_ERROR_CODE: &str = "PERMISSION_DENIED";

/// A verified write was refused before anything was written: the node cannot
/// act for the write's signer on the document ACP provider.
pub const WRITE_AUTHORITY_UNAVAILABLE_ERROR_CODE: &str = "WRITE_AUTHORITY_UNAVAILABLE";

/// A verified write was refused before anything was written: the delegation
/// it carries does not hold at the document ACP provider's time. The error's
/// `providerTime` extension is that time; a delegation issued at it is taken,
/// so the write may be made again with one.
pub const DELEGATION_OUTSIDE_WINDOW_ERROR_CODE: &str = "DELEGATION_OUTSIDE_WINDOW";

/// The storage operation failed with a typed disk-full cause. A write the WAL
/// latch refused carries `outcome: aborted`, so replaying it is safe; any other
/// disk-full failure leaves the commit outcome unknown, and replaying that one
/// is not safe.
pub const STORAGE_FULL_ERROR_CODE: &str = "STORAGE_FULL";

/// A mutation input named the secondary side of a relation. The collection
/// API reports it in Go's collection words rather than GraphQL's.
pub const SECONDARY_RELATION_ERROR_CODE: &str = "SECONDARY_RELATION_INPUT";
/// A mutation named a collection that does not exist. The collection API
/// reports it in Go's collection words rather than GraphQL's.
pub const UNKNOWN_MUTATION_COLLECTION_ERROR_CODE: &str = "UNKNOWN_MUTATION_COLLECTION";
/// A strict read met a document whose access check the ACP provider did not
/// answer in time (unreachable, stale, busy or overtaken after its waits):
/// it returned nothing, and the same read may answer later.
pub const ACCESS_CHECK_UNAVAILABLE_ERROR_CODE: &str = "ACCESS_CHECK_UNAVAILABLE";
/// A strict read met a document whose access check failed for another reason
/// and returned nothing; reading again does not help until the cause is fixed.
pub const ACCESS_CHECK_FAILED_ERROR_CODE: &str = "ACCESS_CHECK_FAILED";
/// A create's document ID is already stored: its genesis block, and so its
/// ID, is the stored document's (`a document with the given ID already exists`).
pub const DOCUMENT_ALREADY_EXISTS_ERROR_CODE: &str = "DOCUMENT_ALREADY_EXISTS";
/// A create or save named a document that has been deleted; it is not added
/// again (`a document with the given ID has been deleted`).
pub const DOCUMENT_DELETED_ERROR_CODE: &str = "DOCUMENT_DELETED";
/// A subscription sent without `Accept: text/event-stream`; HTTP answers it with 406.
pub const SUBSCRIPTION_NEEDS_SSE_ERROR_CODE: &str = "SUBSCRIPTION_NEEDS_SSE";
/// A write a unique index refused: another document holds the value. The
/// write changed nothing, and writing the value again fails the same way
/// until it is free.
pub const UNIQUE_CONSTRAINT_VIOLATION_ERROR_CODE: &str = "UNIQUE_CONSTRAINT_VIOLATION";
/// A write that gave a field that cannot be null a null value, or none at all.
/// The write changed nothing.
pub const NOT_NULL_VIOLATION_ERROR_CODE: &str = "NOT_NULL_VIOLATION";
/// A write a deferred vector index refused because the pending set it saw
/// holds the index's `pendingLimit`. The write changed nothing, and the same
/// write can succeed once the drain has applied pending writes.
pub const VECTOR_PENDING_LIMIT_ERROR_CODE: &str = "VECTOR_PENDING_LIMIT";

/// Stable conflict message recognized by the remote DefraDB client.
pub const TXN_CONFLICT_MESSAGE: &str = "transaction conflict. Please retry";

/// Deserialize a string that may be empty as None.
/// Go sends `"operationName": ""` for anonymous operations.
fn deserialize_empty_string_as_none<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let opt: Option<String> = Option::deserialize(deserializer)?;
    Ok(opt.filter(|s| !s.is_empty()))
}

/// A GraphQL query request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryRequest {
    /// The GraphQL query string.
    pub query: String,

    /// Optional operation name (for multi-operation documents).
    #[serde(
        skip_serializing_if = "Option::is_none",
        default,
        deserialize_with = "deserialize_empty_string_as_none"
    )]
    pub operation_name: Option<String>,

    /// Optional variables for the query.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variables: Option<JsonValue>,

    /// Identity for ACP permission checks (None = anonymous).
    /// This is set by the HTTP layer from the Authorization header.
    #[serde(skip)]
    pub identity: Option<Did>,

    /// The request's context, built by the boundary that received it.
    #[serde(skip)]
    pub context: RequestContext,

    /// The operation as typed structs, for a core caller that builds it
    /// instead of writing GraphQL text: it is run as parsed, and `query` is
    /// not read.
    #[serde(skip)]
    pub parsed: Option<std::sync::Arc<crate::query_parse::ParsedOperation>>,

    /// Who wrote the request's filters. Never read from the wire, so a
    /// client cannot turn filter input validation off.
    #[serde(skip)]
    pub filter_origin: FilterOrigin,
}

/// Who wrote a request's filters, which decides whether they are checked
/// against the generated filter input types.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FilterOrigin {
    /// The client wrote the GraphQL: its filters are checked, as graphql-go
    /// checks them.
    #[default]
    Request,
    /// The collection API built the GraphQL from a filter value, which Go's
    /// collection API takes unchecked.
    CollectionApi,
}

impl QueryRequest {
    /// Create a new query request with just a query string.
    pub fn new(query: impl Into<String>) -> Self {
        Self {
            query: query.into(),
            operation_name: None,
            variables: None,
            identity: None,
            context: RequestContext::default(),
            parsed: None,
            filter_origin: FilterOrigin::Request,
        }
    }

    /// Set who wrote the request's filters.
    pub fn with_filter_origin(mut self, origin: FilterOrigin) -> Self {
        self.filter_origin = origin;
        self
    }

    /// Whether the request's filters are checked against their input types:
    /// GraphQL text a client wrote.
    pub(crate) fn checks_filter_shapes(&self) -> bool {
        self.parsed.is_none() && self.filter_origin == FilterOrigin::Request
    }

    /// A request for an operation already built as typed structs. It takes
    /// the same preparation, checks and write path as one parsed from text.
    pub fn parsed(operation: crate::query_parse::ParsedOperation) -> Self {
        Self {
            parsed: Some(std::sync::Arc::new(operation)),
            ..Self::new(String::new())
        }
    }

    /// The operation this request names: the typed one it carries, or its
    /// text parsed under `limits`.
    pub(crate) fn operation(
        &self,
        variables: Option<&rapidhash::RapidHashMap<String, JsonValue>>,
        limits: crate::QueryLimits,
    ) -> Result<crate::query_parse::ParsedOperation> {
        match &self.parsed {
            Some(parsed) => Ok((**parsed).clone()),
            None => crate::query_parse::parse_request_with_limits(
                &self.query,
                variables,
                self.operation_name.as_deref(),
                limits,
            ),
        }
    }

    /// Set the operation name.
    pub fn with_operation_name(mut self, name: impl Into<String>) -> Self {
        self.operation_name = Some(name.into());
        self
    }

    /// Set variables.
    pub fn with_variables(mut self, vars: JsonValue) -> Self {
        self.variables = Some(vars);
        self
    }

    /// Set the identity for ACP permission checks.
    pub fn with_identity(mut self, identity: Option<Did>) -> Self {
        self.identity = identity;
        self
    }

    /// Set the request's context.
    pub fn with_context(mut self, context: RequestContext) -> Self {
        self.context = context;
        self
    }
}

/// A GraphQL query response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryResponse {
    /// Query result data (null if errors occurred).
    pub data: Option<JsonValue>,

    /// Errors that occurred during execution.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub errors: Vec<QueryResponseError>,

    /// Extra information about a request that worked, such as warnings.
    /// Absent when there is nothing to report, so existing responses do not change.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub extensions: Option<GqlExtensions>,
}

impl QueryResponse {
    /// Create a successful response with data.
    pub fn success(data: JsonValue) -> Self {
        Self {
            data: Some(data),
            errors: Vec::new(),
            extensions: None,
        }
    }

    /// Internal control request for an autocommit retry, omitted from JSON.
    pub fn retry_input(&self) -> Option<&crate::prepared::PreparedInputRequest> {
        self.errors.iter().find_map(QueryResponseError::retry_input)
    }

    /// The response a failed request gets, from the error that failed it.
    /// Every response the runner makes of a [`QueryError`](crate::error::QueryError)
    /// is made here, so it keeps what the error says of itself: its code, the
    /// request being invalid, a refusal, and what REST answers for it.
    pub fn from_query_error(error: crate::error::QueryError) -> Self {
        Self::error(QueryResponseError::from_query_error(error))
    }

    /// Create an error response.
    pub fn error(err: impl Into<QueryResponseError>) -> Self {
        Self {
            data: None,
            errors: vec![err.into()],
            extensions: None,
        }
    }

    /// Create a response with both data and errors (partial success).
    pub fn partial(data: JsonValue, errors: Vec<QueryResponseError>) -> Self {
        Self {
            data: Some(data),
            errors,
            extensions: None,
        }
    }

    /// Check if the response contains errors.
    pub fn has_errors(&self) -> bool {
        !self.errors.is_empty()
    }

    /// Create a retryable transaction conflict response.
    pub fn transaction_conflict(message: impl Into<String>) -> Self {
        Self::error(QueryResponseError::new(message).with_code(TXN_CONFLICT_ERROR_CODE))
    }

    /// Check whether this response is a retryable transaction conflict.
    pub fn is_transaction_conflict(&self) -> bool {
        self.data.is_none()
            && self.errors.len() == 1
            && self.errors[0].code() == Some(TXN_CONFLICT_ERROR_CODE)
    }

    /// Whether engine-owned transaction retries reached their limit. This is
    /// final and must not be retried by the HTTP conflict loop.
    pub fn is_transaction_retry_exhausted(&self) -> bool {
        self.data.is_none()
            && self.errors.len() == 1
            && self.errors[0].code() == Some(TXN_RETRY_EXHAUSTED_ERROR_CODE)
    }

    /// Attach warnings, dropping the member entirely when there are none so an
    /// empty `extensions` is never serialized.
    pub fn with_warnings(mut self, warnings: Vec<GqlWarning>) -> Self {
        if !warnings.is_empty() {
            self.extensions = Some(GqlExtensions { warnings });
        }
        self
    }
}

/// Sits next to `data` and `errors` in a response. Holds anything that is
/// neither a result nor an error. A client skips what it does not recognise.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GqlExtensions {
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub warnings: Vec<GqlWarning>,
}

/// Something that happened during a request that still worked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GqlWarning {
    /// Names the warning. Clients match on this, so it does not change once released.
    pub code: String,
    /// Explains the warning to a person. The wording can change, so do not read it in code.
    pub message: String,
    /// Values belonging to this warning. Sent to the client and possibly logged,
    /// so no secrets, keys, or counts that reveal documents the caller cannot see.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub detail: Option<serde_json::Map<String, JsonValue>>,
}

/// A similarity query did not use the vector index on the field it scored.
/// The results are correct, but the query may cost more as the collection grows.
/// The `reason` detail says which part of the query shape ruled the index out.
pub const WARNING_CODE_VECTOR_INDEX_UNUSED: &str = "VECTOR_INDEX_UNUSED";

/// GraphQL error extensions exposed to clients.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QueryResponseErrorExtensions {
    /// Stable machine-readable error code.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub code: String,
    /// Whether a write was aborted, committed, or left indeterminate.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub outcome: Option<WriteOutcome>,
    /// The document ACP provider's time, in Unix seconds, for
    /// [`DELEGATION_OUTSIDE_WINDOW_ERROR_CODE`].
    #[serde(
        default,
        rename = "providerTime",
        skip_serializing_if = "Option::is_none"
    )]
    pub provider_time: Option<u64>,
}

/// A GraphQL error in the response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryResponseError {
    /// Error message.
    pub message: String,

    /// Optional path to the field that caused the error.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<Vec<String>>,

    /// Optional locations in the query where the error occurred.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locations: Option<Vec<ErrorLocation>>,

    /// Machine-readable GraphQL error metadata.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extensions: Option<QueryResponseErrorExtensions>,

    /// Internal retry control. Never serialized to client responses.
    #[serde(skip)]
    pub(crate) retry_input: Option<crate::prepared::PreparedInputRequest>,

    /// Whether the request itself is invalid. Never serialized.
    #[serde(skip)]
    pub(crate) invalid_request: bool,

    /// Preserve a typed node-access refusal without changing GraphQL's
    /// uncoded error response or conflating it with a validation error.
    #[serde(skip)]
    access_refused: bool,

    /// What REST answers for the error this was made from. Never serialized.
    #[serde(skip)]
    rest: Option<Arc<crate::rest::RestError>>,
}

impl QueryResponseError {
    /// Create a new error with just a message.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            path: None,
            locations: None,
            extensions: None,
            retry_input: None,
            invalid_request: false,
            access_refused: false,
            rest: None,
        }
    }

    /// Set the path.
    pub fn with_path(mut self, path: Vec<String>) -> Self {
        self.path = Some(path);
        self
    }

    /// Set locations.
    pub fn with_locations(mut self, locations: Vec<ErrorLocation>) -> Self {
        self.locations = Some(locations);
        self
    }

    /// Set a stable machine-readable error code.
    pub fn with_code(mut self, code: impl Into<String>) -> Self {
        self.extensions = Some(QueryResponseErrorExtensions {
            code: code.into(),
            outcome: None,
            provider_time: None,
        });
        self
    }

    /// Whether the engine already decided what this error's write did, so
    /// that a later pass over the response cannot replace it.
    pub fn has_commit_outcome(&self) -> bool {
        self.extensions
            .as_ref()
            .is_some_and(|extensions| extensions.outcome.is_some())
    }

    /// Record whether a write was applied. Only `aborted` is safe for a
    /// client to resend unchanged.
    pub fn with_outcome(mut self, outcome: WriteOutcome) -> Self {
        self.extensions
            .get_or_insert_with(QueryResponseErrorExtensions::default)
            .outcome = Some(outcome);
        self
    }

    /// Set the provider time a delegation refusal names.
    pub fn with_provider_time(mut self, provider_time: u64) -> Self {
        if let Some(extensions) = self.extensions.as_mut() {
            extensions.provider_time = Some(provider_time);
        }
        self
    }

    /// The provider time a delegation refusal names, if any.
    pub fn provider_time(&self) -> Option<u64> {
        self.extensions
            .as_ref()
            .and_then(|extensions| extensions.provider_time)
    }

    /// Mark whether the request itself is invalid.
    pub(crate) fn with_invalid_request(mut self, invalid_request: bool) -> Self {
        self.invalid_request = invalid_request;
        self
    }

    /// Whether the request itself is invalid, so running it again unchanged
    /// can only fail the same way. An error made from a string, without its
    /// [`QueryError`](crate::error::QueryError), is not known to be.
    pub fn is_invalid_request(&self) -> bool {
        self.invalid_request
    }

    /// Whether the node refused access, including the uncoded refusal
    /// returned by the permission walk. Failure to decide is not a refusal.
    pub fn is_access_refused(&self) -> bool {
        self.access_refused
            || (self.code().is_none()
                && (self.message == "not authorized to perform operation"
                    || self
                        .message
                        .starts_with("not authorized to perform operation. Permission: ")))
    }

    /// Return the machine-readable error code, if present.
    pub fn code(&self) -> Option<&str> {
        self.extensions
            .as_ref()
            .map(|extensions| extensions.code.as_str())
            .filter(|code| !code.is_empty())
    }

    /// Convert a query error while retaining machine-readable failure metadata.
    pub fn from_query_error(error: crate::error::QueryError) -> Self {
        let is_transaction_conflict =
            matches!(&error, crate::error::QueryError::TransactionConflict(_));
        let is_transaction_retry_exhausted = matches!(
            &error,
            crate::error::QueryError::TransactionRetryExhausted(_)
        );
        let is_permission_denied = matches!(&error, crate::error::QueryError::PermissionDenied(_));
        let access_refused = matches!(&error, crate::error::QueryError::AccessRefused(_));
        let lacks_write_authority = matches!(
            &error,
            crate::error::QueryError::WriteAuthorityUnavailable(_)
        );
        let refused_window = match &error {
            crate::error::QueryError::DelegationOutsideWindow { window, .. } => Some(*window),
            _ => None,
        };
        let is_storage_full = matches!(
            &error,
            crate::error::QueryError::Storage(cause) if cause.is_storage_full()
        );
        let is_secondary_relation =
            matches!(&error, crate::error::QueryError::SecondaryRelationInput(_));
        let is_unknown_mutation_collection = matches!(
            &error,
            crate::error::QueryError::UnknownMutationCollection(_)
        );
        let needs_sse = matches!(&error, crate::error::QueryError::SubscriptionNeedsSse);
        let is_unique_violation = matches!(&error, crate::error::QueryError::UniqueViolation(_));
        let access_check = match &error {
            crate::error::QueryError::AccessCheckUnavailable { retryable } => Some(*retryable),
            _ => None,
        };
        let retry_input = match &error {
            crate::error::QueryError::NeedsInput(request) => Some(request.clone()),
            _ => None,
        };
        let invalid_request = error.is_invalid_request();
        let commit_outcome = error.commit_outcome();
        let document_code = error.code();
        let response_error = Self::new(error.to_string());
        let mut response_error = if let Some(code) = document_code {
            response_error.with_code(code)
        } else if is_transaction_conflict {
            response_error.with_code(TXN_CONFLICT_ERROR_CODE)
        } else if is_transaction_retry_exhausted {
            response_error.with_code(TXN_RETRY_EXHAUSTED_ERROR_CODE)
        } else if is_storage_full {
            response_error.with_code(STORAGE_FULL_ERROR_CODE)
        } else if is_permission_denied {
            response_error.with_code(PERMISSION_DENIED_ERROR_CODE)
        } else if let Some(window) = refused_window {
            response_error
                .with_code(DELEGATION_OUTSIDE_WINDOW_ERROR_CODE)
                .with_provider_time(window.provider_time)
        } else if lacks_write_authority {
            response_error.with_code(WRITE_AUTHORITY_UNAVAILABLE_ERROR_CODE)
        } else if is_secondary_relation {
            response_error.with_code(SECONDARY_RELATION_ERROR_CODE)
        } else if is_unknown_mutation_collection {
            response_error.with_code(UNKNOWN_MUTATION_COLLECTION_ERROR_CODE)
        } else if needs_sse {
            response_error.with_code(SUBSCRIPTION_NEEDS_SSE_ERROR_CODE)
        } else if is_unique_violation {
            response_error.with_code(UNIQUE_CONSTRAINT_VIOLATION_ERROR_CODE)
        } else if let Some(retryable) = access_check {
            response_error.with_code(match retryable {
                true => ACCESS_CHECK_UNAVAILABLE_ERROR_CODE,
                false => ACCESS_CHECK_FAILED_ERROR_CODE,
            })
        } else {
            response_error
        };
        response_error.retry_input = retry_input;
        response_error.invalid_request = invalid_request;
        response_error.access_refused = access_refused;
        response_error.rest = Some(Arc::new(crate::rest::RestError::from(error)));
        response_error = match commit_outcome.and_then(WriteOutcome::of_commit) {
            Some(outcome) => response_error.with_outcome(outcome),
            None => response_error,
        };
        response_error
    }

    /// What REST answers for the error this was made from, when it was made
    /// from one.
    pub(crate) fn rest_error(&self) -> Option<&crate::rest::RestError> {
        self.rest.as_deref()
    }

    /// Internal retry control, omitted from serialized GraphQL errors.
    pub fn retry_input(&self) -> Option<&crate::prepared::PreparedInputRequest> {
        self.retry_input.as_ref()
    }
}

#[cfg(test)]
mod prepared_retry_tests {
    use super::*;

    #[test]
    fn needs_input_is_internal_and_wire_bytes_are_not_serialized() {
        let request = crate::prepared::PreparedInputRequest::new(
            crate::prepared::PreparedInputKind::Embedding,
            b"private source and provider context".as_slice(),
        );
        let error =
            QueryResponseError::from_query_error(crate::error::QueryError::NeedsInput(request));

        assert_eq!(error.message, "external input required");
        assert!(error.retry_input().is_some());
        let serialized = serde_json::to_string(&error).unwrap();
        assert!(!serialized.contains("private source"));
        assert!(!serialized.contains("retry_input"));
    }
}

impl<S> From<S> for QueryResponseError
where
    S: Into<String>,
{
    fn from(msg: S) -> Self {
        Self::new(msg)
    }
}

/// Location in the query document where an error occurred.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorLocation {
    pub line: u32,
    pub column: u32,
}

/// Query executor trait.
///
/// This is the main interface between HTTP/API layer and query execution.
/// Implementors handle parsing, planning, and executing GraphQL queries.
///
/// # Transaction Support
///
/// The executor supports executing queries within transaction contexts:
///
/// 1. Call `begin_txn()` to start a new transaction
/// 2. Execute queries with `execute_in_txn()` using the returned transaction ID
/// 3. Call `commit_txn()` or `discard_txn()` to end the transaction
///
/// # Example
///
/// ```ignore
/// use query::{QueryExecutor, QueryRequest, QueryResponse};
///
/// async fn handle_graphql<E>(
///     executor: &E,
///     request: QueryRequest,
/// ) -> QueryResponse
/// where E: QueryExecutor,
/// {
///     executor.execute(request).await
/// }
///
/// async fn handle_transaction<E>(
///     executor: &E,
///     queries: Vec<QueryRequest>,
/// ) -> query::Result<Vec<QueryResponse>>
/// where E: QueryExecutor,
/// {
///     let context = RequestContext::default();
///     let handle = executor.begin_txn_as(&context, false).await?;
///     let mut responses = Vec::new();
///
///     for query in queries {
///         let resp = executor.execute_in_txn(query, &handle).await;
///         if resp.has_errors() {
///             executor.discard_txn_as(&context, &handle).await.ok();
///             return Err(TransactionError::execution("query failed").into());
///         }
///         responses.push(resp);
///     }
///
///     executor.commit_txn_as(&context, &handle).await?;
///     Ok(responses)
/// }
/// ```
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait QueryExecutor: MaybeSendSync {
    /// Resolve persistent write inputs before retrying request execution.
    async fn prepare_request(
        &self,
        _request: &QueryRequest,
    ) -> Result<Option<std::sync::Arc<crate::prepared::PreparedMutations>>> {
        Ok(None)
    }

    /// Execute with immutable write inputs prepared for this logical request.
    async fn execute_prepared(
        &self,
        request: QueryRequest,
        _prepared: Option<std::sync::Arc<crate::prepared::PreparedMutations>>,
    ) -> QueryResponse {
        self.execute(request).await
    }

    /// Resolve a transaction-dependent input after its attempt has ended.
    /// The returned capsule must memoize the exact response bytes so later
    /// attempts with the same complete request do not call the provider again.
    async fn resolve_retry_input(
        &self,
        _request: &QueryRequest,
        _prepared: Option<std::sync::Arc<crate::prepared::PreparedMutations>>,
        _input: &crate::prepared::PreparedInputRequest,
    ) -> Result<Option<std::sync::Arc<crate::prepared::PreparedMutations>>> {
        Err(crate::error::QueryError::execution(
            "retry input resolution is not supported by this executor",
        ))
    }

    /// Execute a GraphQL query and return the response.
    ///
    /// This handles the full pipeline: parsing → planning → execution → response.
    /// Each query runs in its own implicit transaction that is automatically
    /// committed on success.
    async fn execute(&self, request: QueryRequest) -> QueryResponse;

    /// Execute a logical operation as one implicit transaction under `context`.
    /// The operation may be replayed. A failed request or an error returned by
    /// the operation aborts the whole attempt; only a committed result escapes.
    async fn execute_atomic(
        &self,
        _context: RequestContext,
        _operation: AtomicOperation,
    ) -> Result<JsonValue> {
        Err(
            TransactionError::not_supported("atomic operations are not supported by this executor")
                .into(),
        )
    }

    /// The database side of [`Self::execute_atomic`]. A pooled executor keeps
    /// input resolution on its caller and routes only this part to a worker.
    #[doc(hidden)]
    async fn execute_atomic_prepared(
        &self,
        context: RequestContext,
        operation: AtomicOperation,
        _prepared: Arc<crate::prepared::PreparedMutations>,
    ) -> Result<JsonValue> {
        self.execute_atomic(context, operation).await
    }

    /// Execute a query within an existing transaction context.
    ///
    /// This allows batching multiple operations in a single transaction.
    /// The transaction must have been created with `begin_txn()`.
    ///
    /// Returns an error response if the transaction handle is invalid or
    /// the transaction has already been committed/rolled back.
    async fn execute_in_txn(
        &self,
        request: QueryRequest,
        handle: &TransactionHandle,
    ) -> QueryResponse;

    /// Resolve query inputs against the same snapshot as `execute_in_txn`.
    /// An executor without transactional schema access must not bind against
    /// a newer global schema.
    fn collections_in_txn(
        &self,
        _context: RequestContext,
        _handle: &TransactionHandle,
    ) -> crate::Result<std::sync::Arc<dyn crate::CollectionProvider>> {
        Err(TransactionError::not_supported(
            "transactional schema lookup is not supported by this executor",
        )
        .into())
    }

    /// Observe owners of known documents through the existing transaction's
    /// actor, read gates and actually bound local authorization snapshot.
    /// Missing, hidden or unregistered entries return no owner. Unsupported
    /// transaction-bound authorization is an error, never an empty inventory.
    /// `context` owns the transaction handle; `identity` selects document-read
    /// permissions as in QueryRequest and cannot change that transaction actor.
    async fn observe_document_owners_in_txn(
        &self,
        context: RequestContext,
        handle: &TransactionHandle,
        collection: &str,
        doc_ids: &[String],
        identity: Option<identity::Did>,
    ) -> Result<Vec<crate::owners::DocumentOwnerObservation>> {
        let _ = (context, handle, collection, doc_ids, identity);
        Err(crate::error::QueryError::execution(
            "transaction-bound document owner observations are unsupported",
        ))
    }

    /// Privileged authorization observations in the transaction's snapshot.
    /// The caller authenticates the actor and restricts this API to trusted
    /// native code. Definitive absence requires the local write-authority
    /// scope. Negative results that disclose existence require the actor's
    /// active node DAC bypass permission. No document metadata is returned.
    /// Local ACP and row reads are transaction-bound; application hooks may
    /// consult external state and are not fenced by this transaction.
    async fn observe_document_access_in_txn(
        &self,
        context: RequestContext,
        handle: &TransactionHandle,
        collection: &str,
        doc_ids: &[String],
        actor: identity::Did,
        mode: crate::owners::DocumentAccessMode,
    ) -> Result<Vec<crate::owners::DocumentAccessDecision>> {
        let _ = (context, handle, collection, doc_ids, actor, mode);
        Err(crate::error::QueryError::execution(
            "transaction-bound access observations are unsupported",
        ))
    }

    /// Begin a new transaction.
    ///
    /// Returns a transaction handle that can be used with `execute_in_txn()`.
    /// The transaction remains active until `commit_txn()` or `discard_txn()` is called.
    ///
    /// # Arguments
    /// * `readonly` - If true, the transaction cannot perform write operations
    ///
    /// Cancellation must not leave an entry behind: register the transaction
    /// only when returning its handle, with no intervening await.
    async fn begin_txn(&self, readonly: bool) -> crate::Result<TransactionHandle>;

    /// [`Self::begin_txn`] for the request `context` serves: the transaction
    /// belongs to its identity. The default runs `begin_txn` inside
    /// [`RequestContext::mirror`].
    async fn begin_txn_as(
        &self,
        context: &RequestContext,
        readonly: bool,
    ) -> crate::Result<TransactionHandle> {
        context.mirror(self.begin_txn(readonly)).await
    }

    /// Commit a transaction.
    ///
    /// All operations performed within the transaction become permanent.
    /// After commit, the transaction handle is no longer valid.
    async fn commit_txn(&self, handle: &TransactionHandle) -> crate::Result<()>;

    /// [`Self::commit_txn`] for the request `context` serves. The default runs
    /// `commit_txn` inside [`RequestContext::mirror`].
    async fn commit_txn_as(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
    ) -> crate::Result<()> {
        context.mirror(self.commit_txn(handle)).await
    }

    /// Discard a transaction.
    ///
    /// All operations performed within the transaction are discarded.
    /// After discard, the transaction handle is no longer valid.
    async fn discard_txn(&self, handle: &TransactionHandle) -> crate::Result<()>;

    /// [`Self::discard_txn`] for the request `context` serves. The default
    /// runs `discard_txn` inside [`RequestContext::mirror`].
    async fn discard_txn_as(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
    ) -> crate::Result<()> {
        context.mirror(self.discard_txn(handle)).await
    }

    /// Register `callback` to run if the transaction `handle` names commits,
    /// as [`TransactionContext::on_commit`](crate::TransactionContext::on_commit)
    /// does for work the transaction's own statements owe: it runs once the
    /// commit is durable, and never if the commit fails. An executor without
    /// commit callbacks refuses.
    async fn on_commit_in_txn(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
        callback: storage::corekv::OnCommit,
    ) -> crate::Result<()> {
        let _ = (context, handle, callback);
        Err(
            TransactionError::not_supported("commit callbacks are not supported by this executor")
                .into(),
        )
    }

    /// Register `callback` to run if the transaction `handle` names ends
    /// without committing: a rollback, an abandoned transaction, or a commit
    /// that fails. It never runs if the commit succeeds. An executor without
    /// callbacks refuses.
    async fn on_abort_in_txn(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
        callback: storage::corekv::OnAbort,
    ) -> crate::Result<()> {
        let _ = (context, handle, callback);
        Err(
            TransactionError::not_supported("abort callbacks are not supported by this executor")
                .into(),
        )
    }

    /// Ask whether an explicit transaction's lost commit landed. Only its
    /// owner gets a state; any other caller gets the same `unknown` answer as
    /// an ID that does not exist.
    async fn txn_outcome_as(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
    ) -> crate::Result<crate::txn::TransactionOutcome> {
        let _ = (context, handle);
        Err(TransactionError::not_supported(
            "transaction outcomes are not supported by this executor",
        )
        .into())
    }

    /// [`TransactionRegistry::add_collection_as`](crate::txn::TransactionRegistry::add_collection_as).
    async fn add_collection_as(
        &self,
        context: &RequestContext,
        sdl: &str,
        if_exists: schema::IfExists,
    ) -> crate::Result<Vec<schema::CollectionVersion>> {
        let _ = (context, sdl, if_exists);
        Err(TransactionError::not_supported(
            "transaction-scoped schema changes are not supported by this executor",
        )
        .into())
    }

    /// [`TransactionRegistry::get_collections_as`](crate::txn::TransactionRegistry::get_collections_as).
    async fn get_collections_as(
        &self,
        context: &RequestContext,
        selector: &schema::CollectionSelector,
    ) -> crate::Result<Vec<schema::CollectionVersion>> {
        let _ = (context, selector);
        Err(TransactionError::not_supported(
            "this collection operation is not supported by this executor",
        )
        .into())
    }

    /// [`TransactionRegistry::patch_collection_as`](crate::txn::TransactionRegistry::patch_collection_as).
    async fn patch_collection_as(
        &self,
        context: &RequestContext,
        patch: &str,
        migration: Option<lens::LensConfig>,
    ) -> crate::Result<()> {
        let _ = (context, patch, migration);
        Err(TransactionError::not_supported(
            "this collection operation is not supported by this executor",
        )
        .into())
    }

    /// [`TransactionRegistry::create_index_in_txn_as`](crate::txn::TransactionRegistry::create_index_in_txn_as).
    async fn create_index_in_txn_as(
        &self,
        context: &RequestContext,
        collection: &str,
        name: Option<&str>,
        fields: Vec<schema::IndexedFieldDescription>,
        kind: schema::IndexKind,
    ) -> crate::Result<schema::IndexDescription> {
        let _ = (context, collection, name, fields, kind);
        Err(TransactionError::not_supported(
            "this index operation is not supported by this executor",
        )
        .into())
    }

    /// [`TransactionRegistry::drop_index_in_txn_as`](crate::txn::TransactionRegistry::drop_index_in_txn_as).
    async fn drop_index_in_txn_as(
        &self,
        context: &RequestContext,
        collection: &str,
        name: &str,
    ) -> crate::Result<()> {
        let _ = (context, collection, name);
        Err(TransactionError::not_supported(
            "this index operation is not supported by this executor",
        )
        .into())
    }

    /// [`TransactionRegistry::drop_failed_index_in_txn_as`](crate::txn::TransactionRegistry::drop_failed_index_in_txn_as).
    async fn drop_failed_index_in_txn_as(
        &self,
        context: &RequestContext,
        collection: &str,
        name: &str,
    ) -> crate::Result<()> {
        let _ = (context, collection, name);
        Err(TransactionError::not_supported(
            "this index operation is not supported by this executor",
        )
        .into())
    }

    /// [`TransactionRegistry::indexes_in_txn_as`](crate::txn::TransactionRegistry::indexes_in_txn_as).
    async fn indexes_in_txn_as(
        &self,
        context: &RequestContext,
        collection: &str,
    ) -> crate::Result<(
        schema::CollectionVersion,
        rapidhash::RapidHashMap<u32, defra_core::ActionExecution>,
    )> {
        let _ = (context, collection);
        Err(TransactionError::not_supported(
            "this index operation is not supported by this executor",
        )
        .into())
    }

    /// The definition of every active collection, with every index it
    /// declares and the build state of those that have one, as the
    /// transaction in `context` sees them. No caller's permissions are
    /// applied, so a statement that decides whether a name is free reads
    /// what the node holds. A `validated` read conflicts with the
    /// transaction's commit when a definition changes before it; a read that
    /// decides nothing is not validated.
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
        let _ = (context, validated);
        Err(TransactionError::not_supported(
            "this catalog operation is not supported by this executor",
        )
        .into())
    }

    /// [`TransactionRegistry::all_indexes_in_txn_as`](crate::txn::TransactionRegistry::all_indexes_in_txn_as).
    async fn all_indexes_in_txn_as(
        &self,
        context: &RequestContext,
    ) -> crate::Result<
        Vec<(
            schema::CollectionVersion,
            rapidhash::RapidHashMap<u32, defra_core::ActionExecution>,
        )>,
    > {
        let _ = context;
        Err(TransactionError::not_supported(
            "this index operation is not supported by this executor",
        )
        .into())
    }

    /// [`TransactionRegistry::set_active_collection_version_as`](crate::txn::TransactionRegistry::set_active_collection_version_as).
    async fn set_active_collection_version_as(
        &self,
        context: &RequestContext,
        version_id: &str,
    ) -> crate::Result<()> {
        let _ = (context, version_id);
        Err(TransactionError::not_supported(
            "this collection operation is not supported by this executor",
        )
        .into())
    }

    /// [`TransactionRegistry::truncate_collection_as`](crate::txn::TransactionRegistry::truncate_collection_as).
    async fn truncate_collection_as(
        &self,
        context: &RequestContext,
        name: &str,
        filter: Option<&crate::documents::Filter>,
    ) -> crate::Result<()> {
        let _ = (context, name, filter);
        Err(TransactionError::not_supported(
            "this collection operation is not supported by this executor",
        )
        .into())
    }

    /// [`TransactionRegistry::purge_by_doc_ids_as`](crate::txn::TransactionRegistry::purge_by_doc_ids_as).
    async fn purge_by_doc_ids_as(
        &self,
        context: &RequestContext,
        name: &str,
        doc_ids: &[document::DocID],
    ) -> crate::Result<usize> {
        let _ = (context, name, doc_ids);
        Err(
            TransactionError::not_supported("document purge is not supported by this executor")
                .into(),
        )
    }

    /// [`TransactionRegistry::add_dac_policy_as`](crate::txn::TransactionRegistry::add_dac_policy_as).
    async fn add_dac_policy_as(
        &self,
        context: &RequestContext,
        policy: &str,
        nonce: Option<acp::PolicyNonce>,
    ) -> crate::Result<String> {
        let _ = (context, policy, nonce);
        Err(
            TransactionError::not_supported("DAC policies are not supported by this executor")
                .into(),
        )
    }

    /// [`TransactionRegistry::list_dac_policies_as`](crate::txn::TransactionRegistry::list_dac_policies_as).
    async fn list_dac_policies_as(
        &self,
        context: &RequestContext,
    ) -> crate::Result<Vec<acp::Policy>> {
        let _ = context;
        Err(
            TransactionError::not_supported("DAC policies are not supported by this executor")
                .into(),
        )
    }

    /// [`TransactionRegistry::get_dac_policy_as`](crate::txn::TransactionRegistry::get_dac_policy_as).
    async fn get_dac_policy_as(
        &self,
        context: &RequestContext,
        policy_id: &str,
    ) -> crate::Result<Option<acp::Policy>> {
        let _ = (context, policy_id);
        Err(
            TransactionError::not_supported("DAC policies are not supported by this executor")
                .into(),
        )
    }

    /// [`TransactionRegistry::acp_light_client_status_as`](crate::txn::TransactionRegistry::acp_light_client_status_as).
    async fn acp_light_client_status_as(
        &self,
        context: &RequestContext,
    ) -> crate::Result<acp::LightClientStatus> {
        let _ = context;
        Err(
            TransactionError::not_supported("DAC policies are not supported by this executor")
                .into(),
        )
    }

    /// [`TransactionRegistry::check_node_access_as`](crate::txn::TransactionRegistry::check_node_access_as):
    /// the core's node access decision, for a client operation a surface
    /// composes from several core calls (a subscription it opens, a
    /// document it reads through a query). An executor with no node access
    /// control, as this default, refuses nothing.
    async fn check_node_access_as(
        &self,
        context: &RequestContext,
        permission: acp::nac::NodePermission,
    ) -> crate::Result<()> {
        let _ = (context, permission);
        Ok(())
    }

    /// [`Self::check_node_access_as`] evaluated against
    /// `collection:<collection_id>` (node arm first, then collection relations).
    async fn check_collection_access_as(
        &self,
        context: &RequestContext,
        _collection_id: &str,
        permission: acp::nac::NodePermission,
    ) -> crate::Result<()> {
        self.check_node_access_as(context, permission).await
    }

    /// The core's access check for opening a GraphQL subscription: checks
    /// `get-collection` on every collection the subscription reads (root,
    /// relations, joins and filters), falling back to `node#get-collection`
    /// when the subscription names no single collection (e.g. `_commits`).
    async fn check_subscription_access_as(
        &self,
        context: &RequestContext,
        _query: &str,
        _variables: Option<&serde_json::Value>,
        _operation_name: Option<&str>,
    ) -> crate::Result<()> {
        self.check_node_access_as(context, acp::nac::NodePermission::CollectionGet)
            .await
    }

    /// [`TransactionRegistry::nac_status_as`](crate::txn::TransactionRegistry::nac_status_as).
    async fn nac_status_as(&self, context: &RequestContext) -> crate::Result<acp::nac::NacStatus> {
        let _ = context;
        Err(TransactionError::not_supported(
            "node access control is not supported by this executor",
        )
        .into())
    }

    /// [`TransactionRegistry::explain_nac_subject_as`](crate::txn::TransactionRegistry::explain_nac_subject_as).
    async fn explain_nac_subject_as(
        &self,
        context: &RequestContext,
        subject: &str,
    ) -> crate::Result<Vec<acp::nac::PermissionProvenance>> {
        let _ = (context, subject);
        Err(TransactionError::not_supported(
            "node access control is not supported by this executor",
        )
        .into())
    }

    /// [`TransactionRegistry::disable_nac_as`](crate::txn::TransactionRegistry::disable_nac_as).
    async fn disable_nac_as(&self, context: &RequestContext) -> crate::Result<()> {
        let _ = context;
        Err(TransactionError::not_supported(
            "node access control is not supported by this executor",
        )
        .into())
    }

    /// [`TransactionRegistry::re_enable_nac_as`](crate::txn::TransactionRegistry::re_enable_nac_as).
    async fn re_enable_nac_as(&self, context: &RequestContext) -> crate::Result<()> {
        let _ = context;
        Err(TransactionError::not_supported(
            "node access control is not supported by this executor",
        )
        .into())
    }

    /// [`TransactionRegistry::add_nac_actor_relationship_as`](crate::txn::TransactionRegistry::add_nac_actor_relationship_as).
    async fn add_nac_actor_relationship_as(
        &self,
        context: &RequestContext,
        relation: &str,
        target_actor: &str,
    ) -> crate::Result<bool> {
        let _ = (context, relation, target_actor);
        Err(TransactionError::not_supported(
            "node access control is not supported by this executor",
        )
        .into())
    }

    /// Stage a source-specific node permission in the caller's transaction.
    async fn change_nac_source_permission_as(
        &self,
        context: &RequestContext,
        edge: &crate::txn::SourcePermission,
    ) -> crate::Result<bool> {
        let _ = (context, edge);
        Err(TransactionError::not_supported(
            "transactional node source permissions are unavailable",
        )
        .into())
    }

    /// [`TransactionRegistry::delete_nac_actor_relationship_as`](crate::txn::TransactionRegistry::delete_nac_actor_relationship_as).
    async fn delete_nac_actor_relationship_as(
        &self,
        context: &RequestContext,
        relation: &str,
        target_actor: &str,
    ) -> crate::Result<bool> {
        let _ = (context, relation, target_actor);
        Err(TransactionError::not_supported(
            "node access control is not supported by this executor",
        )
        .into())
    }

    /// [`TransactionRegistry::add_nac_collection_relationship_as`](crate::txn::TransactionRegistry::add_nac_collection_relationship_as).
    async fn add_nac_collection_relationship_as(
        &self,
        context: &RequestContext,
        collection: &str,
        relation: &str,
        target_actor: &str,
    ) -> crate::Result<bool> {
        let _ = (context, collection, relation, target_actor);
        Err(TransactionError::not_supported(
            "node access control is not supported by this executor",
        )
        .into())
    }

    /// [`TransactionRegistry::delete_nac_collection_relationship_as`](crate::txn::TransactionRegistry::delete_nac_collection_relationship_as).
    async fn delete_nac_collection_relationship_as(
        &self,
        context: &RequestContext,
        collection: &str,
        relation: &str,
        target_actor: &str,
    ) -> crate::Result<bool> {
        let _ = (context, collection, relation, target_actor);
        Err(TransactionError::not_supported(
            "node access control is not supported by this executor",
        )
        .into())
    }

    /// [`TransactionRegistry::set_migration_as`](crate::txn::TransactionRegistry::set_migration_as).
    async fn set_migration_as(
        &self,
        context: &RequestContext,
        config: &str,
    ) -> crate::Result<String> {
        let _ = (context, config);
        Err(TransactionError::not_supported(
            "transaction-scoped migrations are not supported by this executor",
        )
        .into())
    }

    /// Register the standalone lens `config` in the transaction `context` carries; the transform ID.
    async fn add_lens_as(
        &self,
        context: &RequestContext,
        config: lens::LensConfig,
    ) -> crate::Result<String> {
        let _ = (context, config);
        Err(TransactionError::not_supported(
            "this transaction operation is not supported by this executor",
        )
        .into())
    }

    /// The lenses the transaction `context` carries sees, as the JSON map from transform ID to module.
    async fn list_lenses_as(&self, context: &RequestContext) -> crate::Result<String> {
        let _ = context;
        Err(TransactionError::not_supported(
            "this transaction operation is not supported by this executor",
        )
        .into())
    }

    /// Delete the collections `targets` names in the transaction `context` carries.
    async fn delete_collections_as(
        &self,
        context: &RequestContext,
        targets: Vec<String>,
        active_only: bool,
    ) -> crate::Result<()> {
        let _ = (context, targets, active_only);
        Err(TransactionError::not_supported(
            "this transaction operation is not supported by this executor",
        )
        .into())
    }

    /// Set whether collection version `version_id` is active, in the transaction `context` carries.
    async fn set_collection_active_as(
        &self,
        context: &RequestContext,
        version_id: &str,
        is_active: bool,
    ) -> crate::Result<schema::CollectionVersion> {
        let _ = (context, version_id, is_active);
        Err(TransactionError::not_supported(
            "this transaction operation is not supported by this executor",
        )
        .into())
    }

    /// Verify the signature of block `cid` against `public_key` in the transaction `context` carries. `key_type` is `ed25519`, `secp256k1` or `secp256r1`.
    async fn verify_block_signature_as(
        &self,
        context: &RequestContext,
        document_acp: std::sync::Arc<dyn acp::DocumentACP>,
        cid: &str,
        public_key: &str,
        key_type: &str,
        caller: &acp::Identity,
    ) -> crate::Result<()> {
        let _ = (context, document_acp, cid, public_key, key_type, caller);
        Err(TransactionError::not_supported(
            "this transaction operation is not supported by this executor",
        )
        .into())
    }

    /// Remove an abandoned transaction without committing or spawning cleanup.
    ///
    /// Called by `TransactionGuard::drop`, including during runtime shutdown.
    /// Already-finalized handles are a no-op. Requests holding a context may
    /// finish, but must not make its uncommitted writes durable.
    fn abandon_txn(&self, handle: &TransactionHandle);

    /// Get the GraphQL schema for introspection.
    async fn schema(&self) -> Result<String>;

    /// [`execute`](Self::execute) for a caller that is called back instead
    /// of waiting: runs `request` and calls `done` with its response. The
    /// returned future completes once the request is under way, so its
    /// caller waits at most for the request to be admitted. An executor
    /// that runs requests elsewhere (a worker pool) calls `done` where the
    /// request ran, and drops it uncalled only when the request never ran
    /// (shutdown, or a panic); this default runs the request in the
    /// returned future itself.
    fn execute_then<'a>(
        &'a self,
        request: QueryRequest,
        done: ResponseCallback,
    ) -> MaybeBoxFuture<'a, ()> {
        Box::pin(async move { done(self.execute(request).await) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_query_request_builder() {
        let req = QueryRequest::new("{ users { name } }")
            .with_operation_name("GetUsers")
            .with_variables(json!({"limit": 10}));

        assert_eq!(req.query, "{ users { name } }");
        assert_eq!(req.operation_name, Some("GetUsers".to_string()));
        assert_eq!(req.variables, Some(json!({"limit": 10})));
    }

    #[test]
    fn test_query_response_success() {
        let resp = QueryResponse::success(json!({"users": []}));
        assert!(!resp.has_errors());
        assert!(resp.data.is_some());
    }

    #[test]
    fn test_query_response_error() {
        let resp = QueryResponse::error("something went wrong");
        assert!(resp.has_errors());
        assert!(resp.data.is_none());
        assert_eq!(resp.errors[0].message, "something went wrong");
        assert!(serde_json::to_value(resp).unwrap()["data"].is_null());
    }

    #[test]
    fn transaction_conflict_response_has_stable_graphql_code() {
        let response = QueryResponse::transaction_conflict("transaction conflict");

        assert!(response.is_transaction_conflict());
        assert_eq!(
            serde_json::to_value(response).unwrap()["errors"][0]["extensions"]["code"],
            TXN_CONFLICT_ERROR_CODE
        );
    }

    #[test]
    fn a_unique_violation_keeps_its_message_and_carries_its_code() {
        let message = "can not index a doc's field(s) that violates unique index. DocID: bae-1";
        let error = QueryResponseError::from_query_error(
            crate::error::QueryError::UniqueViolation(message.into()),
        );

        assert_eq!(error.message, message);
        assert_eq!(error.code(), Some(UNIQUE_CONSTRAINT_VIOLATION_ERROR_CODE));
    }

    #[test]
    fn a_delegation_outside_its_window_names_the_providers_time() {
        let window = acp::DelegationWindow {
            not_before: 1_030,
            expires_at: 1_180,
            provider_time: 1_000,
            refusal: acp::WindowRefusal::NotYetValid {
                ahead_by_at_least: 30,
            },
        };
        let refused = QueryResponseError::from_query_error(
            crate::error::QueryError::DelegationOutsideWindow {
                reason: window.to_string(),
                window,
            },
        );
        assert_eq!(refused.code(), Some(DELEGATION_OUTSIDE_WINDOW_ERROR_CODE));
        assert_eq!(refused.provider_time(), Some(1_000));
        let wire = serde_json::to_value(&refused).unwrap();
        assert_eq!(wire["extensions"]["providerTime"], 1_000);
        assert_eq!(
            serde_json::from_value::<QueryResponseError>(wire)
                .unwrap()
                .provider_time(),
            Some(1_000)
        );

        let unavailable = QueryResponseError::from_query_error(
            crate::error::QueryError::WriteAuthorityUnavailable("no key".into()),
        );
        assert_eq!(unavailable.provider_time(), None);
        assert!(serde_json::to_value(&unavailable).unwrap()["extensions"]
            .get("providerTime")
            .is_none());
    }

    #[test]
    fn engine_retry_exhaustion_has_stable_final_error_code() {
        let response = QueryResponseError::from_query_error(
            crate::error::QueryError::transaction_retry_exhausted("engine retries exhausted"),
        );
        let response = QueryResponse::error(response);

        assert!(response.is_transaction_retry_exhausted());
        assert!(!response.is_transaction_conflict());
        assert_eq!(
            serde_json::to_value(response).unwrap()["errors"][0]["extensions"]["code"],
            TXN_RETRY_EXHAUSTED_ERROR_CODE
        );
    }

    #[test]
    fn explicit_permission_denial_has_stable_graphql_code() {
        let denied = QueryResponse::error(QueryResponseError::from_query_error(
            crate::error::QueryError::permission_denied("opaque"),
        ));
        assert_eq!(
            serde_json::to_value(denied).unwrap()["errors"][0]["extensions"]["code"],
            PERMISSION_DENIED_ERROR_CODE
        );
        let other = QueryResponseError::from_query_error(crate::error::QueryError::execution(
            "permission denied",
        ));
        assert_eq!(other.code(), None);
    }

    #[test]
    fn test_query_response_partial() {
        let resp = QueryResponse::partial(
            json!({"users": []}),
            vec![QueryResponseError::new("warning")],
        );
        assert!(resp.has_errors());
        assert!(resp.data.is_some());
    }

    #[test]
    fn test_request_serialization() {
        let req = QueryRequest::new("{ users { name } }");
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains("users"));

        let parsed: QueryRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.query, req.query);
    }

    #[test]
    fn a_client_cannot_turn_filter_validation_off() {
        for body in [
            r#"{"query":"{ users { name } }","filter_origin":"CollectionApi"}"#,
            r#"{"query":"{ users { name } }","filterOrigin":"CollectionApi"}"#,
        ] {
            let parsed: QueryRequest = serde_json::from_str(body).unwrap();
            assert_eq!(parsed.filter_origin, FilterOrigin::Request);
            assert!(parsed.checks_filter_shapes());
        }
        let api =
            QueryRequest::new("{ users { name } }").with_filter_origin(FilterOrigin::CollectionApi);
        assert!(!serde_json::to_string(&api)
            .unwrap()
            .contains("ollectionApi"));
        assert!(!api.checks_filter_shapes());
    }

    #[test]
    fn test_response_serialization() {
        let resp = QueryResponse::success(json!({"data": "test"}));
        let json = serde_json::to_string(&resp).unwrap();

        // errors should be omitted when empty
        assert!(!json.contains("errors"));
    }
}
