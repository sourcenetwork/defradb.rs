//! HTTP error types.

#[cfg(feature = "server")]
use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use db::Error as DbError;
use defra_core::CommitOutcome;
use query::error::{QueryError, TransactionError};
use query::executor::TXN_CONFLICT_MESSAGE;
use query::rest::RestError;
use query::txn::WriteOutcome;
use serde::Serialize;
use thiserror::Error;

/// HTTP-layer errors.
#[derive(Debug, Clone, Error)]
#[non_exhaustive]
pub enum HttpError {
    #[error("{0}")]
    Acp(#[source] std::sync::Arc<acp::Error>),
    #[cfg(feature = "server")]
    #[error("{0}")]
    ClientSigning(#[source] std::sync::Arc<crate::client_signed::ClientSignedError>),
    #[cfg(feature = "server")]
    #[error("{0}")]
    Identity(#[source] std::sync::Arc<crate::identity_extractor::IdentityExtractionError>),
    #[error("{0}")]
    InternalOperation(#[source] Box<HttpError>),
    #[cfg(feature = "server")]
    #[error("{}", .0.caller_message())]
    Worker(#[source] workers::Error),
    #[error("{0}")]
    Operation(String),
    #[error("{0}")]
    Database(#[source] std::sync::Arc<DbError>),
    #[error("{}", http_error_from_query_error(.0.as_ref()))]
    Query(#[source] std::sync::Arc<QueryError>),
    // Typed shared causes preserve this error's existing Clone contract.
    #[error("{0}")]
    Io(#[source] std::sync::Arc<std::io::Error>),

    #[cfg(feature = "server")]
    #[error("{0}")]
    Network(#[source] std::sync::Arc<net::Error>),

    #[error("{}", http_error_from_backend_message(.0.to_string()))]
    Peer(#[from] defra_p2p_adapter::Error),

    #[error("{prefix}: {0}", prefix = management_error_prefix(.0))]
    Management(#[source] defra_p2p_adapter::Error),

    #[error("internal error: {0}")]
    P2pInternal(#[source] defra_p2p_adapter::Error),

    #[error("invalid request: {0}")]
    BadRequest(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("conflict: {0}")]
    Conflict(String),

    #[error("{TXN_CONFLICT_MESSAGE}")]
    TransactionConflict,

    /// A unique index refused the write: a 409 carrying the unique code.
    #[error("conflict: {0}")]
    UniqueViolation(String),

    #[error("unprocessable entity: {0}")]
    UnprocessableEntity(String),

    #[error("unauthorized: {0}")]
    Unauthorized(String),

    #[error("forbidden: {0}")]
    Forbidden(String),

    #[error("service unavailable: {0}")]
    ServiceUnavailable(String),

    #[error("storage full: {0}")]
    StorageFull(String),

    #[error("internal error: {0}")]
    Internal(String),

    #[error("not acceptable: {0}")]
    NotAcceptable(String),

    /// An upload larger than the server takes: 413.
    #[error("{0}")]
    PayloadTooLarge(String),

    /// An upload the server bounds that does not declare its length: 411.
    #[error("{0}")]
    LengthRequired(String),

    /// An upload that sent nothing for longer than the server waits: 408.
    #[error("{0}")]
    RequestTimeout(String),

    #[error("not implemented: {0}")]
    NotImplemented(String),

    #[error("query execution failed: {0}")]
    QueryExecution(String),

    /// A bad request whose refusal has a stable code a client classifies it by.
    #[error("{message}")]
    Refused { message: String, code: &'static str },

    /// A create whose document ID is stored: Go's 409, with its code.
    #[error("{0}")]
    DocumentAlreadyExists(String),

    /// A create or upsert of a deleted document: Go's 400, with its code.
    #[error("{0}")]
    DocumentDeleted(String),

    /// A write failure whose commit outcome the server decided: the typed
    /// outcome, not the variant's own mapping, decides the wire value.
    #[error("{0}")]
    Commit(Box<HttpError>, CommitOutcome),
}

impl HttpError {
    /// Mark a write refusal whose commit the server knows did not run. Full
    /// storage and an internal failure may follow a commit, and a failure
    /// whose commit already decided its outcome keeps it.
    pub(crate) fn write_aborted(self) -> Self {
        match self {
            Self::StorageFull(_) | Self::Internal(_) | Self::Commit(..) => self,
            other => other.with_commit_outcome(CommitOutcome::NotCommitted),
        }
    }

    /// Mark a write failure with the outcome its commit decided. A typed
    /// outcome wins over the variant's own mapping, so a commit failure is
    /// classified once, where it was decided.
    pub(crate) fn with_commit_outcome(self, outcome: CommitOutcome) -> Self {
        match (self, outcome) {
            (Self::Commit(inner, _), outcome) => Self::Commit(inner, outcome),
            (other, outcome) => Self::Commit(Box::new(other), outcome),
        }
    }
}

/// Error response body matching Go DefraDB format.
#[derive(Debug, Clone, Serialize)]
pub struct ErrorResponse {
    pub error: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<WriteOutcome>,
}

#[cfg(feature = "server")]
impl IntoResponse for HttpError {
    fn into_response(self) -> Response {
        let (status, message, code, outcome) = self.wire_parts();
        (
            status,
            Json(ErrorResponse {
                error: message,
                code,
                outcome,
            }),
        )
            .into_response()
    }
}

#[cfg(feature = "server")]
impl HttpError {
    fn wire_parts(
        &self,
    ) -> (
        StatusCode,
        String,
        Option<&'static str>,
        Option<WriteOutcome>,
    ) {
        let (status, message) = match self {
            HttpError::ClientSigning(source) => {
                return http_error_from_backend_message(source.to_string()).wire_parts();
            }
            HttpError::Identity(source) => (StatusCode::FORBIDDEN, source.to_string()),
            HttpError::Acp(source) => (StatusCode::INTERNAL_SERVER_ERROR, source.to_string()),
            HttpError::InternalOperation(source) => {
                (StatusCode::INTERNAL_SERVER_ERROR, source.to_string())
            }
            HttpError::Worker(source) => {
                return http_error_from_backend_message(source.caller_message().to_owned())
                    .wire_parts();
            }
            HttpError::Operation(message) => (StatusCode::INTERNAL_SERVER_ERROR, message.clone()),
            HttpError::Database(source) => {
                return http_status_from_db_error(source.as_ref()).wire_parts();
            }
            HttpError::Query(source) => {
                return http_error_from_query_error(source.as_ref()).wire_parts();
            }
            HttpError::Io(source) => (StatusCode::INTERNAL_SERVER_ERROR, source.to_string()),
            HttpError::Network(source) => (StatusCode::INTERNAL_SERVER_ERROR, source.to_string()),
            HttpError::P2pInternal(source) => {
                use defra_p2p_adapter::P2PError;

                match source {
                    P2PError::Peer(cause) => {
                        return http_error_from_backend_message(cause.to_string()).wire_parts();
                    }
                    P2PError::InvalidInput(message) => (StatusCode::BAD_REQUEST, message.clone()),
                    P2PError::NotFound(message) => (StatusCode::NOT_FOUND, message.clone()),
                    P2PError::Unauthorized(message) => (StatusCode::UNAUTHORIZED, message.clone()),
                    P2PError::Unsupported(message) => {
                        (StatusCode::NOT_IMPLEMENTED, message.clone())
                    }
                    P2PError::Transport(message) | P2PError::Internal(message) => {
                        (StatusCode::INTERNAL_SERVER_ERROR, message.clone())
                    }
                    cause => (StatusCode::INTERNAL_SERVER_ERROR, cause.to_string()),
                }
            }
            HttpError::Management(source) => {
                let message = source.to_string();
                let status = if crate::router::management_refused(&message) {
                    StatusCode::FORBIDDEN
                } else {
                    StatusCode::BAD_REQUEST
                };
                (status, message)
            }
            HttpError::Peer(source) => {
                return http_error_from_backend_message(source.to_string()).wire_parts();
            }
            HttpError::BadRequest(msg) => (StatusCode::BAD_REQUEST, msg.clone()),
            HttpError::NotFound(msg) => (StatusCode::NOT_FOUND, msg.clone()),
            HttpError::Conflict(msg) | HttpError::UniqueViolation(msg) => {
                (StatusCode::CONFLICT, msg.clone())
            }
            HttpError::TransactionConflict => {
                (StatusCode::CONFLICT, TXN_CONFLICT_MESSAGE.to_owned())
            }
            HttpError::UnprocessableEntity(msg) => (StatusCode::UNPROCESSABLE_ENTITY, msg.clone()),
            HttpError::Unauthorized(msg) => (StatusCode::UNAUTHORIZED, msg.clone()),
            HttpError::Forbidden(msg) => (StatusCode::FORBIDDEN, msg.clone()),
            HttpError::ServiceUnavailable(msg) => (StatusCode::SERVICE_UNAVAILABLE, msg.clone()),
            HttpError::StorageFull(msg) => (StatusCode::INSUFFICIENT_STORAGE, msg.clone()),
            HttpError::NotAcceptable(msg) => (StatusCode::NOT_ACCEPTABLE, msg.clone()),
            HttpError::PayloadTooLarge(msg) => (StatusCode::PAYLOAD_TOO_LARGE, msg.clone()),
            HttpError::LengthRequired(msg) => (StatusCode::LENGTH_REQUIRED, msg.clone()),
            HttpError::RequestTimeout(msg) => (StatusCode::REQUEST_TIMEOUT, msg.clone()),
            HttpError::Internal(msg) => (StatusCode::INTERNAL_SERVER_ERROR, msg.clone()),
            HttpError::NotImplemented(msg) => (StatusCode::NOT_IMPLEMENTED, msg.clone()),
            HttpError::QueryExecution(msg) => (StatusCode::BAD_REQUEST, msg.clone()),
            HttpError::Refused { message, .. } => (StatusCode::BAD_REQUEST, message.clone()),
            HttpError::DocumentAlreadyExists(msg) => (StatusCode::CONFLICT, msg.clone()),
            HttpError::DocumentDeleted(msg) => (StatusCode::BAD_REQUEST, msg.clone()),
            // A carried outcome wins over the variant's mapping: it was
            // decided where the commit answered
            // (`defra.txn.commit_outcome`).
            HttpError::Commit(inner, outcome) => {
                let (status, message, code, _) = inner.wire_parts();
                return (status, message, code, WriteOutcome::of_commit(*outcome));
            }
        };

        let code = match self {
            Self::StorageFull(_) => Some(query::executor::STORAGE_FULL_ERROR_CODE),
            Self::Refused { code, .. } => Some(*code),
            Self::UniqueViolation(_) => {
                Some(query::executor::UNIQUE_CONSTRAINT_VIOLATION_ERROR_CODE)
            }
            Self::DocumentAlreadyExists(_) => {
                Some(query::executor::DOCUMENT_ALREADY_EXISTS_ERROR_CODE)
            }
            Self::DocumentDeleted(_) => Some(query::executor::DOCUMENT_DELETED_ERROR_CODE),
            _ => None,
        };
        let outcome = match self {
            Self::StorageFull(_) => Some(WriteOutcome::Indeterminate),
            _ => None,
        };
        (status, message, code, outcome)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ErrorStatus {
    Unauthorized,
    Forbidden,
    NotFound,
    Conflict,
    TransactionConflict,
    UnprocessableEntity,
    ServiceUnavailable,
}

fn management_error_prefix(source: &defra_p2p_adapter::Error) -> &'static str {
    if crate::router::management_refused(&source.to_string()) {
        "forbidden"
    } else {
        "invalid request"
    }
}

fn http_error_from_status(status: ErrorStatus, message: String) -> HttpError {
    match status {
        ErrorStatus::Unauthorized => HttpError::Unauthorized(message),
        ErrorStatus::Forbidden => HttpError::Forbidden(message),
        ErrorStatus::NotFound => HttpError::NotFound(message),
        ErrorStatus::Conflict => HttpError::Conflict(message),
        ErrorStatus::TransactionConflict => HttpError::TransactionConflict,
        ErrorStatus::UnprocessableEntity => HttpError::UnprocessableEntity(message),
        ErrorStatus::ServiceUnavailable => HttpError::ServiceUnavailable(message),
    }
}

fn message_contains_any(message: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| message.contains(needle))
}

fn classify_backend_message(message: &str) -> Option<ErrorStatus> {
    let message = message.to_ascii_lowercase();
    if message == "transaction conflict. please retry"
        || message.ends_with(": transaction conflict. please retry")
    {
        return Some(ErrorStatus::TransactionConflict);
    }

    // Fallback precedence is intentional: typed errors should be preferred,
    // and ambiguous auth/not-found messages stay privacy-preserving 404s.
    if message_contains_any(
        &message,
        &[
            "p2p disabled",
            "p2p is disabled",
            "database is closed",
            // a remote ACP provider that did not answer: the same call may be
            // made again
            "acp provider unavailable",
            "while the acp provider is unavailable",
        ],
    ) {
        return Some(ErrorStatus::ServiceUnavailable);
    }

    if message_contains_any(
        &message,
        &[
            "not found",
            "does not exist",
            "does not exists",
            "not registered",
        ],
    ) {
        return Some(ErrorStatus::NotFound);
    }

    if message_contains_any(
        &message,
        &[
            "already exists",
            "already registered",
            // enabling NAC that is temporarily disabled: the node's state, not
            // the request, is what stands in the way
            "re-enable it instead",
            "multiple active collection versions",
            "transaction conflict",
            "unique constraint",
            "violates unique index",
        ],
    ) {
        return Some(ErrorStatus::Conflict);
    }

    if message_contains_any(
        &message,
        &[
            "developer mode",
            // an operation only a node in development mode serves
            "development mode",
            "nac is disabled",
            "missing permission",
            "missing required permission",
            "permission denied",
        ],
    ) {
        return Some(ErrorStatus::Forbidden);
    }

    if message_contains_any(
        &message,
        &[
            "not authorized to perform operation",
            "unauthorized",
            "not authorized",
            // the request carries no credential the node may act under later
            "no authority to submit acp changes",
        ],
    ) {
        return Some(ErrorStatus::Unauthorized);
    }

    if message_contains_any(
        &message,
        &[
            "acp not available",
            "already disabled",
            "already enabled",
            "can not have policy without acp",
            "cannot delete",
            "can not delete",
            "has a policy",
            "invalid collection name",
            "invalid document",
            "invalid entityset",
            "no sets or deletes are allowed in a read-only transaction",
            "invalid lens configuration",
            "invalid patch",
            "invalid policy",
            "invalid relation",
            "materialized view and acp",
            "migration between non-adjacent",
            "not materialized",
            "subject restriction",
            "unsafe policy transition",
        ],
    ) {
        return Some(ErrorStatus::UnprocessableEntity);
    }

    None
}

fn http_error_from_query_error(err: &QueryError) -> HttpError {
    let message = || err.to_string();

    match err {
        QueryError::Rest(source) => HttpError::from(source.as_ref().clone()),
        QueryError::Transaction(source) => http_error_from_transaction_error(source),
        QueryError::Documents(source) => write_refused(source),
        QueryError::UnsupportedFieldType(refusals) => {
            collection_status(Some(refusals.code()), message())
        }
        QueryError::CollectionNotFound(_) | QueryError::DocumentNotFound(_) => {
            HttpError::NotFound(message())
        }
        QueryError::BlobNotLocal { .. } => HttpError::ServiceUnavailable(message()),
        QueryError::Storage(source) if source.is_not_found() => HttpError::NotFound(message()),
        QueryError::Storage(source @ storage::Error::WalLatched(_)) if source.is_storage_full() => {
            HttpError::StorageFull(message()).with_commit_outcome(CommitOutcome::NotCommitted)
        }
        QueryError::Storage(storage::Error::WalLatched(_)) => {
            HttpError::Internal(message()).with_commit_outcome(CommitOutcome::NotCommitted)
        }
        QueryError::Storage(source) if source.is_storage_full() => {
            HttpError::StorageFull(message())
        }
        QueryError::Storage(source) if source.is_txn_conflict() => HttpError::TransactionConflict,
        QueryError::Storage(source) if source.is_unique_constraint_violation() => {
            HttpError::UniqueViolation(message())
        }
        QueryError::TransactionConflict(_) => HttpError::TransactionConflict,
        QueryError::UniqueViolation(_) => HttpError::UniqueViolation(message()),
        QueryError::PermissionDenied(_)
        | QueryError::AcpRegistrationFailed { .. }
        | QueryError::AcpCheckFailed { .. }
        | QueryError::AcpRegistrationCheckFailed { .. } => HttpError::Unauthorized(message()),
        // The walk's words and the backstop's are one refusal: the same
        // status, from the same classifier.
        QueryError::AccessRefused(message) | QueryError::Execution(message) => {
            http_error_from_backend_message(message.clone())
        }
        QueryError::DocumentAlreadyExists(_) => HttpError::DocumentAlreadyExists(message()),
        QueryError::DocumentDeleted(_) => HttpError::DocumentDeleted(message()),
        QueryError::VectorPendingLimit(_) => HttpError::Refused {
            message: message(),
            code: query::executor::VECTOR_PENDING_LIMIT_ERROR_CODE,
        },
        _ => HttpError::BadRequest(message()),
    }
}

/// The status a store backup's refusal or failure answers with
/// (`defra.backup.store`): a backup directory another process holds is a
/// conflict, a node shutting down is unavailable, the engine's failure is
/// the node's, and the rest are the request's.
#[cfg(not(target_arch = "wasm32"))]
fn store_backup_status(cause: &storage::StoreBackupError, message: String) -> HttpError {
    use storage::StoreBackupError;
    match cause {
        StoreBackupError::DirectoryInUse(_) => HttpError::Conflict(message),
        #[cfg(feature = "server")]
        StoreBackupError::Worker(workers::Error::ShutDown) => {
            HttpError::ServiceUnavailable(message)
        }
        StoreBackupError::Engine { .. } | StoreBackupError::Worker(_) => {
            HttpError::Internal(message)
        }
        _ => HttpError::BadRequest(message),
    }
}

fn http_status_from_db_error(err: &DbError) -> HttpError {
    let message = err.to_string();

    match err {
        DbError::Transaction(source) | DbError::QueryBoundary(source) => {
            http_error_from_query_error(source)
        }
        DbError::AddCollection(source) => collection_status(source.code(), message),
        DbError::NotAuthorized { .. } => HttpError::Unauthorized(message),
        // A backup that fills the store is the store's fault, as a write's.
        DbError::Backup(_) if err.is_storage_full() => HttpError::StorageFull(message),
        #[cfg(not(target_arch = "wasm32"))]
        DbError::Backup(db::backup::BackupError::Store(failure)) => {
            store_backup_status(failure.cause(), message)
        }
        // An export names its collections in the request: an unknown one is
        // the request's fault (`defra.backup.car.export.stream`).
        DbError::Backup(db::backup::BackupError::CollectionNotFound(_)) => {
            HttpError::BadRequest(message)
        }
        DbError::View(_)
        | DbError::Backup(_)
        | DbError::Block(_)
        | DbError::DocAcp(_)
        | DbError::DocumentAcp(_)
        | DbError::EncryptedIndex(_)
        | DbError::DacPolicy(_)
        | DbError::NodeAcp(_)
        | DbError::Nac(_) => http_error_from_backend_message(message),
        DbError::CollectionNotFound(_)
        | DbError::CollectionVersionNotFound(_)
        | DbError::DocumentNotFound(_)
        | DbError::EncryptedIndexMissing(_)
        | DbError::TransactionNotFound(_) => HttpError::NotFound(message),
        DbError::Storage(source) if source.is_not_found() => HttpError::NotFound(message),
        // A latched store refuses the commit before it applies anything. The
        // database reaches it through either wrapper: `Storage` on one path
        // and `Datastore(Storage(..))` on the autocommit path a delete takes,
        // so the latch class comes from the accessor
        // (`defra.txn.commit_outcome.not_committed`).
        error if error.is_wal_latched() && error.is_storage_full() => {
            HttpError::StorageFull(message).with_commit_outcome(CommitOutcome::NotCommitted)
        }
        error if error.is_wal_latched() => {
            HttpError::Internal(message).with_commit_outcome(CommitOutcome::NotCommitted)
        }
        error if error.is_storage_full() => HttpError::StorageFull(message),
        DbError::CollectionAlreadyExists(_)
        | DbError::IndexDefinitionExists(_)
        | DbError::EncryptedIndexExists(_) => HttpError::Conflict(message),
        DbError::Storage(source) if source.is_txn_conflict() => HttpError::TransactionConflict,
        error if error.is_unique_constraint_violation() => HttpError::UniqueViolation(message),
        DbError::InvalidPatch(_)
        | DbError::InvalidSchemaPatch(_)
        | DbError::InvalidDocument(_)
        | DbError::VectorDimensionMismatch(_)
        | DbError::InvalidCollectionName(_)
        | DbError::CollectionVersionIDEmpty
        | DbError::ExplicitTxnMustUseForce
        | DbError::UnsafePolicyTransition(_) => HttpError::UnprocessableEntity(message),
        DbError::DatabaseClosed | DbError::NetworkNotSet => HttpError::ServiceUnavailable(message),
        DbError::Query(source) => http_error_from_query_error(source),
        DbError::BlobUpload(error) => match error {
            db::write::blob_upload::BlobUploadError::NotFound(_) => HttpError::NotFound(message),
            db::write::blob_upload::BlobUploadError::Committed(_)
            | db::write::blob_upload::BlobUploadError::WrongStart { .. }
            | db::write::blob_upload::BlobUploadError::Busy(_) => HttpError::Conflict(message),
            db::write::blob_upload::BlobUploadError::TooMany(_) => {
                HttpError::ServiceUnavailable(message)
            }
            db::write::blob_upload::BlobUploadError::OverSize { .. }
            | db::write::blob_upload::BlobUploadError::Incomplete { .. }
            | db::write::blob_upload::BlobUploadError::NotBlob { .. } => {
                HttpError::BadRequest(message)
            }
        },
        DbError::BlobWriterClosed => HttpError::Internal(message),
        DbError::BlobEditOutside { .. } => HttpError::BadRequest(message),
        DbError::Other(message) | DbError::Acp(message) | DbError::Lens(message) => {
            http_error_from_backend_message(message.clone())
        }
        // An operation only a node in development mode serves.
        DbError::DevelopmentModeRequired(_) => HttpError::Forbidden(message),
        DbError::VectorEntryPointNotFound { .. }
        | DbError::DiskAnnCodeLength { .. }
        | DbError::DiskAnnCodeSlots { .. } => http_error_from_backend_message(message),
        _ => HttpError::BadRequest(message),
    }
}

#[cfg(feature = "server")]
/// A peer operation's refusal, with Go's status for it and its text unchanged.
pub(crate) fn peer_refused(error: impl Into<defra_p2p_adapter::Error>) -> HttpError {
    HttpError::Peer(error.into())
}

impl From<std::io::Error> for HttpError {
    fn from(source: std::io::Error) -> Self {
        Self::Io(std::sync::Arc::new(source))
    }
}

#[cfg(feature = "server")]
impl From<net::Error> for HttpError {
    fn from(source: net::Error) -> Self {
        Self::Network(std::sync::Arc::new(source))
    }
}

fn collection_status(code: Option<&'static str>, message: String) -> HttpError {
    match code {
        Some(code) => HttpError::Refused { message, code },
        None => http_error_from_backend_message(message),
    }
}

/// A document write's refusal, with Go's status, code and unmodified text.
pub(crate) fn document_refused(error: &query::documents::Error) -> HttpError {
    use query::documents::Error;

    let message = || error.to_string();
    match error {
        Error::DocumentNotFound => HttpError::NotFound(message()),
        Error::Conflict => HttpError::TransactionConflict,
        Error::UniqueViolation(_) => HttpError::UniqueViolation(message()),
        Error::VectorPendingLimit(_) => HttpError::Refused {
            message: message(),
            code: query::executor::VECTOR_PENDING_LIMIT_ERROR_CODE,
        },
        Error::Request(_)
        | Error::SecondaryRelation(_)
        | Error::CollectionNotFound
        | Error::Backend(_) => http_error_from_backend_message(message()),
        Error::StorageFull(_) => HttpError::StorageFull(message()),
        Error::AlreadyExists(_) => HttpError::DocumentAlreadyExists(message()),
        Error::Deleted(_) => HttpError::DocumentDeleted(message()),
        Error::Commit(error, outcome) => document_refused(error).with_commit_outcome(*outcome),
    }
}

/// Preserve a write's decision about whether its commit landed
/// (`defra.txn.commit_outcome`).
pub(crate) fn write_refused(error: &query::documents::Error) -> HttpError {
    let mapped = document_refused(error);
    if error.is_known_aborted() {
        mapped.write_aborted()
    } else {
        mapped
    }
}

pub(crate) fn http_error_from_backend_message(message: String) -> HttpError {
    match classify_backend_message(&message) {
        Some(status) => http_error_from_status(status, message),
        None => HttpError::BadRequest(message),
    }
}

#[cfg(feature = "server")]
/// The answer to a request whose work on the worker pool did not finish: a
/// retry while the pool shuts down, an internal error otherwise (a panic).
pub(crate) fn pool_failure(route: &str, error: workers::Error) -> HttpError {
    let message = error.report(route).into();
    match error {
        workers::Error::ShutDown => HttpError::ServiceUnavailable(message),
        _ => HttpError::Internal(message),
    }
}

#[cfg(feature = "server")]
pub(crate) fn http_error_from_operation(source: HttpError) -> HttpError {
    match source {
        HttpError::Operation(message) => http_error_from_backend_message(message),
        source => source,
    }
}

impl From<DbError> for HttpError {
    fn from(err: DbError) -> Self {
        match err {
            DbError::QueryBoundary(source) | DbError::Transaction(source) => {
                Self::Query(std::sync::Arc::new(source))
            }
            source @ (DbError::AddCollection(_)
            | DbError::View(_)
            | DbError::Backup(_)
            | DbError::Block(_)
            | DbError::DocAcp(_)
            | DbError::DocumentAcp(_)
            | DbError::EncryptedIndex(_)
            | DbError::EncryptedIndexExists(_)
            | DbError::EncryptedIndexMissing(_)) => Self::Database(std::sync::Arc::new(source)),
            source => http_status_from_db_error(&source),
        }
    }
}

fn http_error_from_transaction_error(err: &TransactionError) -> HttpError {
    let message = || err.to_string();
    let mapped = match err {
        TransactionError::NotFound(_) => HttpError::NotFound(message()),
        TransactionError::AlreadyFinalized(_) => HttpError::Conflict(message()),
        TransactionError::Execution(message)
        | TransactionError::CommitRefused(message)
        | TransactionError::CommitUncertain(message)
        | TransactionError::Operation(message) => http_error_from_backend_message(message.clone()),
        TransactionError::Invalid(message) => HttpError::UnprocessableEntity(message.clone()),
        TransactionError::Storage(cause) if cause.is_storage_full() => {
            HttpError::StorageFull(message())
        }
        TransactionError::Storage(_) => HttpError::Internal(message()),
        TransactionError::Conflict(_) => HttpError::TransactionConflict,
        TransactionError::LockPoisoned(_) | TransactionError::NeedsInput(_) => {
            HttpError::Internal(message())
        }
        TransactionError::NotSupported(_) => HttpError::BadRequest(message()),
        TransactionError::UnsupportedFieldType(refusals) => {
            collection_status(Some(refusals.code()), message())
        }
    };
    match err.commit_outcome() {
        Some(outcome) if WriteOutcome::of_commit(outcome).is_some() => {
            mapped.with_commit_outcome(outcome)
        }
        _ => mapped,
    }
}

impl From<TransactionError> for HttpError {
    fn from(err: TransactionError) -> Self {
        http_error_from_transaction_error(&err)
    }
}

impl From<QueryError> for HttpError {
    fn from(err: QueryError) -> Self {
        match err {
            source @ (QueryError::Rest(_) | QueryError::Documents(_)) => {
                Self::Query(std::sync::Arc::new(source))
            }
            source => http_error_from_query_error(&source),
        }
    }
}

impl From<RestError> for HttpError {
    fn from(err: RestError) -> Self {
        match err {
            RestError::TransactionConflict => HttpError::TransactionConflict,
            RestError::CollectionNotFound(name) => {
                HttpError::NotFound(format!("Collection '{}' not found", name))
            }
            RestError::DocumentNotFound(id) => {
                HttpError::NotFound(format!("document not found or not authorized: {}", id))
            }
            RestError::NotFound(message) => HttpError::NotFound(message),
            RestError::InvalidDocId(id) => {
                HttpError::BadRequest(format!("Invalid document ID: {}", id))
            }
            RestError::InvalidInput(msg) => HttpError::BadRequest(msg),
            RestError::PermissionDenied(msg) => HttpError::Unauthorized(msg),
            RestError::Internal(msg) => match classify_backend_message(&msg) {
                Some(status) => http_error_from_status(status, msg),
                None => HttpError::Internal(msg),
            },
        }
    }
}

/// The result type shared by HTTP operations and the server.
pub type Result<T, E = HttpError> = std::result::Result<T, E>;

#[cfg(all(test, feature = "server"))]
mod tests {

    #[nuclei::test]
    async fn typed_delegation_failure_keeps_the_original_forbidden_response() {
        use crate::identity_extractor::IdentityExtractionError;
        use axum::response::IntoResponse;
        use std::sync::Arc;
        let source = Arc::new(db::Error::DatabaseClosed);
        let legacy = (
            axum::http::StatusCode::FORBIDDEN,
            axum::Json(super::ErrorResponse {
                error: format!("Token verification failed: {source}"),
                code: None,
                outcome: None,
            }),
        )
            .into_response();
        let error = super::HttpError::from(IdentityExtractionError::Delegation(
            super::HttpError::Database(Arc::clone(&source)),
        ));
        assert!(
            matches!(&error, super::HttpError::Identity(identity) if matches!(identity.as_ref(), IdentityExtractionError::Delegation(super::HttpError::Database(cause)) if Arc::ptr_eq(cause, &source)))
        );
        let response = error.into_response();
        assert_eq!(response.status(), legacy.status());
        assert_eq!(
            axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap(),
            axum::body::to_bytes(legacy.into_body(), 4096)
                .await
                .unwrap()
        );
    }

    #[nuclei::test]
    async fn owned_rest_errors_keep_the_source_and_legacy_http_response() {
        use axum::response::IntoResponse;
        let cases = [
            query::rest::RestError::CollectionNotFound("Users".to_owned()),
            query::rest::RestError::DocumentNotFound("doc".to_owned()),
            query::rest::RestError::InvalidDocId("bad".to_owned()),
            query::rest::RestError::InvalidInput("invalid body".to_owned()),
            query::rest::RestError::PermissionDenied("refused".to_owned()),
            query::rest::RestError::TransactionConflict,
            query::rest::RestError::Internal("backend unavailable".to_owned()),
            query::rest::RestError::Internal("document not found".to_owned()),
        ];
        for cause in cases {
            let legacy = super::HttpError::from(cause.clone()).into_response();
            let expected_status = legacy.status();
            let expected = axum::body::to_bytes(legacy.into_body(), 4096)
                .await
                .unwrap();
            let error = super::HttpError::from(query::error::QueryError::from(cause));
            assert!(
                matches!(&error, super::HttpError::Query(source) if matches!(source.as_ref(), query::error::QueryError::Rest(_)))
            );
            let response = error.into_response();
            assert_eq!(response.status(), expected_status);
            assert_eq!(
                axum::body::to_bytes(response.into_body(), 4096)
                    .await
                    .unwrap(),
                expected
            );
        }
    }

    use super::*;

    fn status(error: HttpError) -> StatusCode {
        error.into_response().status()
    }

    /// What staging a relationship change for a remote provider refuses
    /// with: no credential to send it under later is an authentication
    /// failure, and a provider that cannot be asked is one to retry.
    #[test]
    fn staging_refusals_map_to_authentication_and_retry() {
        assert!(matches!(
            http_error_from_backend_message(
                "no authority to submit ACP changes as did:key:z6Mk: no delegation".into()
            ),
            HttpError::Unauthorized(_)
        ));
        assert!(matches!(
            http_error_from_backend_message(
                "cannot check did:key:z6Mk's authority to revoke on bae-1 while the ACP provider is unavailable; try again".into()
            ),
            HttpError::ServiceUnavailable(_)
        ));
        assert!(matches!(
            http_error_from_backend_message("ACP provider unavailable: timed out".into()),
            HttpError::ServiceUnavailable(_)
        ));
    }

    /// The walk's refusal and the backstop's are one answer: the same status
    /// for the same words, so a client sees the refusal it would see over any
    /// surface, and a subscription closes the same way.
    #[test]
    #[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
    fn the_backstops_refusal_is_classified_as_the_walks() {
        let words = "not authorized to perform operation. Permission: get-collection";
        let walk = http_error_from_query_error(&QueryError::Execution(words.to_owned()));
        let backstop = http_error_from_query_error(&QueryError::access_refused(words));
        assert_eq!(status(walk.clone()), StatusCode::UNAUTHORIZED);
        assert_eq!(status(walk), status(backstop));
    }

    #[test]
    fn http_error_variants_map_to_status_codes() {
        let cases = [
            (HttpError::BadRequest("bad".into()), StatusCode::BAD_REQUEST),
            (
                HttpError::Unauthorized("auth".into()),
                StatusCode::UNAUTHORIZED,
            ),
            (HttpError::Forbidden("forbid".into()), StatusCode::FORBIDDEN),
            (HttpError::NotFound("missing".into()), StatusCode::NOT_FOUND),
            (HttpError::Conflict("conflict".into()), StatusCode::CONFLICT),
            (
                HttpError::UnprocessableEntity("semantic".into()),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                HttpError::ServiceUnavailable("down".into()),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
        ];

        for (error, expected) in cases {
            assert_eq!(status(error), expected);
        }
    }

    #[test]
    fn db_errors_map_to_status_buckets() {
        let cases = [
            (
                DbError::Acp("not authorized to perform operation".into()),
                StatusCode::UNAUTHORIZED,
            ),
            (
                DbError::Acp("resource is missing required permission".into()),
                StatusCode::FORBIDDEN,
            ),
            (
                DbError::CollectionNotFound("Users".into()),
                StatusCode::NOT_FOUND,
            ),
            (
                DbError::CollectionAlreadyExists("Users".into()),
                StatusCode::CONFLICT,
            ),
            (
                DbError::IndexDefinitionExists("by_name".into()),
                StatusCode::CONFLICT,
            ),
            (
                DbError::Acp(format!(
                    "failed to enable NAC: {}",
                    acp::error::Error::NacTemporarilyDisabled
                )),
                StatusCode::CONFLICT,
            ),
            (
                DbError::Storage(storage::Error::TxnConflict),
                StatusCode::CONFLICT,
            ),
            (
                DbError::UnsafePolicyTransition("collection policy changed".into()),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (DbError::DatabaseClosed, StatusCode::SERVICE_UNAVAILABLE),
            (DbError::Other("unknown".into()), StatusCode::BAD_REQUEST),
        ];

        for (error, expected) in cases {
            assert_eq!(status(HttpError::from(error)), expected);
        }
    }

    #[nuclei::test]
    async fn peer_errors_keep_their_cause_status_and_message() {
        use defra_p2p_adapter::peer::Error as PeerError;
        use std::error::Error as _;

        let cases = [
            (
                PeerError::NoP2P,
                StatusCode::BAD_REQUEST,
                "no p2p system configured",
            ),
            (
                PeerError::Refused(defra_p2p_adapter::Error::Unauthorized(
                    "not authorized to perform operation".into(),
                )),
                StatusCode::UNAUTHORIZED,
                "not authorized to perform operation",
            ),
            (
                PeerError::Request("document not found or not authorized".into()),
                StatusCode::NOT_FOUND,
                "document not found or not authorized",
            ),
        ];
        for (cause, expected_status, message) in cases {
            let cause = defra_p2p_adapter::Error::from(cause);
            let error = peer_refused(cause.clone());
            assert_eq!(
                error
                    .source()
                    .and_then(|source| source.downcast_ref::<defra_p2p_adapter::Error>()),
                Some(&cause),
            );
            let response = error.into_response();
            assert_eq!(response.status(), expected_status);
            let bytes = axum::body::to_bytes(response.into_body(), 1024)
                .await
                .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["error"], message);
            assert!(body.get("code").is_none());
        }
    }

    #[test]
    fn rest_document_not_found_maps_to_404() {
        assert_eq!(
            status(HttpError::from(RestError::DocumentNotFound(
                "bae-123".into()
            ))),
            StatusCode::NOT_FOUND
        );
    }

    #[test]
    fn backend_message_precedence_keeps_ambiguous_auth_not_found_as_404() {
        assert_eq!(
            status(http_error_from_backend_message(
                "document not found or not authorized".into()
            )),
            StatusCode::NOT_FOUND
        );
    }

    #[nuclei::test]
    async fn transaction_conflicts_preserve_the_client_retry_contract() {
        let errors = [
            (HttpError::from(DbError::Storage(storage::Error::TxnConflict)), None),
            (http_error_from_query_error(&QueryError::transaction_conflict("diagnostic context")), None),
            (HttpError::from(RestError::from(QueryError::transaction_conflict("write aborted"))), None),
            (HttpError::from(TransactionError::execution(
                "commit error: datastore error: storage error: transaction conflict. Please retry",
            )), None),
            (HttpError::from(QueryError::from(TransactionError::conflict("changed"))), Some("aborted")),
            (HttpError::from(DbError::Transaction(TransactionError::conflict("changed").into())), Some("aborted")),
        ];
        for (error, outcome) in errors {
            let response = error.into_response();
            assert_eq!(response.status(), StatusCode::CONFLICT);
            let body = axum::body::to_bytes(response.into_body(), 1024)
                .await
                .unwrap();
            let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(value["error"], TXN_CONFLICT_MESSAGE);
            assert_eq!(value.get("outcome").and_then(|v| v.as_str()), outcome);
        }
        assert!(matches!(
            http_error_from_backend_message("unique constraint violation".into()),
            HttpError::Conflict(_)
        ));
        assert!(matches!(
            http_error_from_backend_message("transaction conflict has another cause".into()),
            HttpError::Conflict(_)
        ));
    }

    #[test]
    fn transaction_errors_map_to_status_buckets() {
        let cases = [
            (TransactionError::not_found("1"), StatusCode::NOT_FOUND),
            (
                TransactionError::Storage(storage::Error::UniqueConstraintViolation),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (
                TransactionError::execution(
                    "No sets or deletes are allowed in a read-only transaction",
                ),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                TransactionError::already_finalized("1"),
                StatusCode::CONFLICT,
            ),
            (
                TransactionError::execution("transaction conflict. Please retry"),
                StatusCode::CONFLICT,
            ),
            (
                TransactionError::NeedsInput(query::prepared::PreparedInputRequest::new(
                    query::prepared::PreparedInputKind::KmsKey,
                    b"pending transaction input".as_slice(),
                )),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
        ];

        for (error, expected) in cases {
            let error = QueryError::from(error);
            assert_eq!(status(http_error_from_query_error(&error)), expected);
            assert_eq!(
                status(HttpError::from(DbError::Transaction(error))),
                expected
            );
        }
    }

    #[test]
    fn transaction_schema_errors_keep_their_source_context() {
        workers::block_on(async {
            let error = HttpError::from(TransactionError::operation(
                "schema error: duplicate field. Name: _docID",
            ));
            let response = error.into_response();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);

            let body = axum::body::to_bytes(response.into_body(), 1024)
                .await
                .unwrap();
            let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(
                value,
                serde_json::json!({
                    "error": "schema error: duplicate field. Name: _docID"
                })
            );
        })
        .unwrap()
    }
}

#[cfg(all(test, feature = "server"))]
mod storage_failure_tests {
    use super::*;

    #[test]
    fn an_import_that_fills_the_store_is_insufficient_storage() {
        let cause = storage::Error::from(std::io::Error::new(
            std::io::ErrorKind::StorageFull,
            "injected full storage",
        ));
        let error = DbError::Backup(db::backup::BackupError::Dump {
            action: "store a backup block",
            source: cause,
        });
        let response = HttpError::from(error).into_response();
        assert_eq!(response.status(), StatusCode::INSUFFICIENT_STORAGE);
    }

    /// A store backup answers with the status its cause calls for: another
    /// process holding the backup directory, a node shutting down, a full
    /// disk and the engine's failure each have their own.
    #[test]
    #[mantra_macros::req_test("defra.backup.store.create")]
    #[mantra_macros::req_test("defra.backup.store.memory")]
    fn a_store_backup_answers_with_its_causes_status() {
        use storage::StoreBackupError;
        let answer = |cause: StoreBackupError| match storage::Error::from(cause) {
            storage::Error::StoreBackup(failure) => {
                HttpError::from(DbError::Backup(db::backup::BackupError::Store(failure)))
                    .into_response()
                    .status()
            }
            other => panic!("not a store backup failure: {other}"),
        };
        let engine = |kind: std::io::ErrorKind| StoreBackupError::Engine {
            action: "failed to create a store backup".into(),
            source: regolith::Error::Io(std::io::Error::new(kind, "injected")),
        };
        for (cause, status) in [
            (
                StoreBackupError::DirectoryInUse("backups".into()),
                StatusCode::CONFLICT,
            ),
            (
                StoreBackupError::Worker(workers::Error::ShutDown),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                engine(std::io::ErrorKind::StorageFull),
                StatusCode::INSUFFICIENT_STORAGE,
            ),
            (
                engine(std::io::ErrorKind::PermissionDenied),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (StoreBackupError::InMemory, StatusCode::BAD_REQUEST),
            (StoreBackupError::NoDirectory, StatusCode::BAD_REQUEST),
        ] {
            let shown = cause.to_string();
            assert_eq!(answer(cause), status, "{shown}");
        }
    }

    #[test]
    fn transaction_storage_full_is_structured_and_not_a_conflict() {
        workers::block_on(async {
            let cause = storage::Error::from(std::io::Error::new(
                std::io::ErrorKind::StorageFull,
                "localized failure",
            ));
            let response =
                HttpError::from(QueryError::from(TransactionError::Storage(cause))).into_response();
            assert_eq!(response.status(), StatusCode::INSUFFICIENT_STORAGE);
            let bytes = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["code"], query::executor::STORAGE_FULL_ERROR_CODE);
        })
        .unwrap();
    }

    #[test]
    fn a_latched_storage_full_commit_keeps_its_status_code_and_reports_aborted() {
        workers::block_on(async {
            let cause = || {
                storage::Error::from(regolith::Error::WalLatched {
                    source: std::io::Error::new(
                        std::io::ErrorKind::StorageFull,
                        "injected full storage",
                    ),
                })
            };
            for error in [
                QueryError::from(TransactionError::Storage(cause())),
                QueryError::Storage(cause()),
            ] {
                let response = HttpError::from(error).into_response();
                assert_eq!(response.status(), StatusCode::INSUFFICIENT_STORAGE);
                let bytes = axum::body::to_bytes(response.into_body(), 4096)
                    .await
                    .unwrap();
                let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(body["code"], query::executor::STORAGE_FULL_ERROR_CODE);
                assert_eq!(body["outcome"], "aborted", "{body}");
            }

            let response = HttpError::from(DbError::Storage(cause())).into_response();
            assert_eq!(response.status(), StatusCode::INSUFFICIENT_STORAGE);
            let bytes = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["code"], query::executor::STORAGE_FULL_ERROR_CODE);
            assert_eq!(body["outcome"], "aborted", "{body}");
        })
        .unwrap();
    }

    #[test]
    fn a_coded_collection_refusal_is_a_bad_request_with_its_code() {
        workers::block_on(async {
            let refusal = DbError::AddCollection(db::AddCollectionError::UnsupportedFieldType(
                query::sdl_parse::FieldTypeRefusal::NonNull.into(),
            ));
            let response = HttpError::from(refusal).into_response();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            let bytes = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(
                body,
                serde_json::json!({
                    "error": "NonNull fields are not currently supported",
                    "code": "UNSUPPORTED_FIELD_TYPE",
                })
            );
        })
        .unwrap();
    }

    #[test]
    fn other_http_errors_keep_the_existing_wire_shape() {
        let response = ErrorResponse {
            error: "failed".into(),
            code: None,
            outcome: None,
        };
        assert_eq!(
            serde_json::to_value(response).unwrap(),
            serde_json::json!({"error": "failed"})
        );
        assert!(matches!(
            HttpError::from(TransactionError::Storage(storage::Error::Backend(
                "No space left on device".into()
            ))),
            HttpError::Internal(_)
        ));
    }

    #[test]
    #[mantra_macros::req_test("go.collection_version.patch.add_field.validation")]
    fn an_invalid_operation_in_a_transaction_is_unprocessable_whatever_a_name_in_it_says() {
        for name in [
            "not found",
            "already exists",
            "permission denied",
            "unauthorized",
        ] {
            let message = format!(
                "invalid patch: Names must match /^[_a-zA-Z][_a-zA-Z0-9]*$/ but \"{name}\" does not."
            );
            let (status, body) = wire(HttpError::from(TransactionError::invalid(message.clone())));
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{name}");
            assert_eq!(body["error"], message, "{name}");
        }
    }

    /// The status, `error` and `code` an error answers with.
    fn wire(error: HttpError) -> (StatusCode, serde_json::Value) {
        workers::block_on(async {
            let response = error.into_response();
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            (status, serde_json::from_slice(&bytes).unwrap())
        })
        .unwrap()
    }

    #[test]
    fn client_refusals_retain_the_database_cause_and_wire_status() {
        let cases = [
            (
                DbError::View(Box::new(db::ViewError::TransformMissing("lens-id".into()))),
                StatusCode::NOT_FOUND,
                "lens CID not found: lens-id",
            ),
            (
                DbError::Backup(db::backup::BackupError::PolicyClash("p".into())),
                StatusCode::BAD_REQUEST,
                "policy p exists with a different body",
            ),
            (
                DbError::from(db::block::BlockError::InvalidCaller(
                    identity::Error::InvalidDid("fixture".into()),
                )),
                StatusCode::BAD_REQUEST,
                "invalid caller DID: invalid DID: fixture",
            ),
            (
                DbError::DocAcp(Box::new(db::DocAcpError::CollectionMissing("User".into()))),
                StatusCode::NOT_FOUND,
                "collection 'User' does not exist",
            ),
            (
                DbError::EncryptedIndex(Box::new(db::EncryptedIndexError::CollectionMissing(
                    "User".into(),
                ))),
                StatusCode::NOT_FOUND,
                "collection not found. Name: User",
            ),
            (
                DbError::EncryptedIndexExists("age".into()),
                StatusCode::CONFLICT,
                "encrypted index already exists on this field. Field: age",
            ),
            (
                DbError::EncryptedIndexMissing("age".into()),
                StatusCode::NOT_FOUND,
                "encrypted index does not exist on this field. Field: age",
            ),
        ];
        for (source, expected_status, expected_message) in cases {
            let error = HttpError::from(source);
            assert!(matches!(&error, HttpError::Database(_)));
            let (status, body) = wire(error);
            assert_eq!(status, expected_status);
            assert_eq!(body, serde_json::json!({"error": expected_message}));
        }
    }

    const VIOLATION: &str = "can not index a doc's field(s) that violates unique index";

    #[test]
    fn a_unique_violation_naming_its_writer_is_a_conflict_with_its_code() {
        let error = DbError::UniqueViolation {
            doc_id: "writer".into(),
            fields: ", name: Alice".into(),
        };
        let message = error.to_string();
        let (status, body) = wire(HttpError::from(error));
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"], message);
        assert_eq!(
            body["code"],
            query::executor::UNIQUE_CONSTRAINT_VIOLATION_ERROR_CODE
        );
    }

    #[test]
    fn a_query_unique_violation_is_a_conflict_with_its_code() {
        let error = DbError::Query(QueryError::UniqueViolation(VIOLATION.into()));
        let (status, body) = wire(HttpError::from(error));
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"], VIOLATION);
        assert_eq!(
            body["code"],
            query::executor::UNIQUE_CONSTRAINT_VIOLATION_ERROR_CODE
        );
    }

    #[test]
    fn a_collection_conflict_carries_no_code() {
        let (status, body) = wire(HttpError::Conflict("collection already exists".into()));
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(body.get("code").is_none(), "{body}");
    }

    #[test]
    fn a_known_write_refusal_carries_aborted() {
        let (status, body) =
            wire(HttpError::ServiceUnavailable("database is closed".into()).write_aborted());
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            body,
            serde_json::json!({
                "error": "database is closed",
                "outcome": "aborted",
            })
        );
    }

    #[test]
    fn an_uncertain_write_failure_does_not_claim_an_abort() {
        let (_, body) = wire(HttpError::StorageFull("disk full".into()).write_aborted());
        assert_eq!(body["outcome"], "indeterminate", "{body}");
        let (_, body) = wire(HttpError::Internal("worker failed".into()).write_aborted());
        assert!(body.get("outcome").is_none(), "{body}");
    }

    /// A commit failure carries its typed outcome, which decides the wire
    /// value instead of the variant's own mapping: `aborted` for a refusal,
    /// `indeterminate` for a storage failure at commit
    /// (`defra.txn.commit_outcome`).
    #[test]
    fn a_carried_commit_outcome_wins_over_the_variant_mapping() {
        let (status, body) = wire(
            HttpError::from(TransactionError::Storage(storage::Error::Backend(
                "commit failed".into(),
            )))
            .with_commit_outcome(CommitOutcome::Indeterminate),
        );
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(body["outcome"], "indeterminate", "{body}");
        let (status, body) = wire(
            HttpError::from(TransactionError::conflict("lost"))
                .with_commit_outcome(CommitOutcome::NotCommitted),
        );
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["outcome"], "aborted", "{body}");
    }

    /// A unique refusal decided before any commit keeps `aborted`, the class
    /// #3587's variant mapping gave it.
    #[test]
    fn a_pre_commit_unique_refusal_is_aborted() {
        let (status, body) = wire(HttpError::UniqueViolation(VIOLATION.into()).write_aborted());
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["outcome"], "aborted", "{body}");
    }
}

#[cfg(all(test, feature = "server"))]
mod document_collision_tests {
    use super::*;

    const ID: &str = "bae-e761da93-66da-577d-a503-54047c4cf3ea";

    fn answer(error: HttpError) -> (StatusCode, serde_json::Value) {
        let response = error.into_response();
        let status = response.status();
        let body = workers::block_on(async {
            axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap()
        })
        .unwrap();
        (status, serde_json::from_slice(&body).unwrap())
    }

    #[test]
    fn an_existing_document_is_a_409_with_its_code_and_go_text() {
        let error = DbError::Query(QueryError::DocumentAlreadyExists(ID.into()));
        let (status, body) = answer(HttpError::from(error));
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            body["error"],
            format!("a document with the given ID already exists. DocID: {ID}")
        );
        assert_eq!(
            body["code"],
            query::executor::DOCUMENT_ALREADY_EXISTS_ERROR_CODE
        );
    }

    #[test]
    fn a_deleted_document_is_a_400_with_its_code_and_go_text() {
        let error = DbError::Query(QueryError::DocumentDeleted(ID.into()));
        let (status, body) = answer(HttpError::from(error));
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            body["error"],
            format!("a document with the given ID has been deleted. DocID: {ID}")
        );
        assert_eq!(body["code"], query::executor::DOCUMENT_DELETED_ERROR_CODE);
    }

    /// The statuses the uncoded text got before the typed refusals, which the
    /// typed ones keep.
    #[test]
    fn the_untyped_texts_kept_the_same_statuses() {
        let existing = format!("a document with the given ID already exists. DocID: {ID}");
        let deleted = format!("a document with the given ID has been deleted. DocID: {ID}");
        assert_eq!(
            answer(http_error_from_backend_message(existing)).0,
            StatusCode::CONFLICT
        );
        assert_eq!(
            answer(http_error_from_backend_message(deleted)).0,
            StatusCode::BAD_REQUEST
        );
    }

    #[test]
    fn vector_errors_keep_their_status_and_message() {
        let dimensions = db::index::error::VectorDimensionMismatch { indexed: 4, got: 3 };
        assert!(matches!(
            HttpError::from(DbError::from(dimensions)),
            HttpError::UnprocessableEntity(message) if message ==
                "invalid document: vector index holds 4-dimension vectors, got 3"
        ));
        assert!(matches!(
            HttpError::from(DbError::VectorEntryPointNotFound { entry_point: 7 }),
            HttpError::BadRequest(message) if message ==
                "vector index entry point 7 is not in the store"
        ));
    }

    #[test]
    fn query_document_errors_keep_the_document_route_status() {
        let cases = [
            (
                query::documents::Error::DocumentNotFound,
                StatusCode::NOT_FOUND,
            ),
            (query::documents::Error::Conflict, StatusCode::CONFLICT),
            (
                query::documents::Error::Deleted("doc".into()),
                StatusCode::BAD_REQUEST,
            ),
            (
                query::documents::Error::Request("not authorized".into()),
                StatusCode::UNAUTHORIZED,
            ),
        ];
        for (cause, expected) in cases {
            assert_eq!(
                HttpError::from(QueryError::from(cause))
                    .into_response()
                    .status(),
                expected
            );
        }
    }
}

#[cfg(feature = "server")]
pub(crate) fn internal_operation(source: HttpError) -> HttpError {
    match source {
        HttpError::Operation(message) => HttpError::Internal(message),
        source @ (HttpError::Database(_) | HttpError::Worker(_)) => {
            HttpError::InternalOperation(Box::new(source))
        }
        source => source,
    }
}

#[cfg(feature = "server")]
impl From<crate::identity_extractor::IdentityExtractionError> for HttpError {
    fn from(source: crate::identity_extractor::IdentityExtractionError) -> Self {
        Self::Identity(std::sync::Arc::new(source))
    }
}

#[cfg(feature = "server")]
impl From<crate::client_signed::ClientSignedError> for HttpError {
    fn from(source: crate::client_signed::ClientSignedError) -> Self {
        Self::ClientSigning(std::sync::Arc::new(source))
    }
}

impl From<acp::Error> for HttpError {
    fn from(source: acp::Error) -> Self {
        Self::Acp(std::sync::Arc::new(source))
    }
}

#[cfg(all(test, feature = "server"))]
mod query_boundary_tests {
    use super::*;

    fn cause(kind: u8) -> QueryError {
        match kind {
            0 => QueryError::permission_denied("fixture refusal"),
            1 => QueryError::transaction_conflict("fixture conflict"),
            2 => QueryError::transaction_retry_exhausted("fixture exhaustion"),
            3 => QueryError::Storage(storage::Error::from(std::io::Error::new(
                std::io::ErrorKind::StorageFull,
                "fixture full",
            ))),
            4 => QueryError::from(RestError::CollectionNotFound("fixture missing".into())),
            5 => QueryError::NeedsInput(query::prepared::PreparedInputRequest::new(
                query::prepared::PreparedInputKind::KmsKey,
                b"exact HTTP fixture request".as_slice(),
            )),
            _ => unreachable!(),
        }
    }

    #[nuclei::test]
    async fn owning_query_errors_keep_the_same_http_response() {
        for kind in 0..6 {
            let direct = HttpError::from(cause(kind)).into_response();
            let owned = HttpError::from(DbError::QueryBoundary(cause(kind)));
            let source = std::error::Error::source(&owned)
                .and_then(|source| source.downcast_ref::<std::sync::Arc<QueryError>>())
                .map(std::sync::Arc::as_ref)
                .expect("the HTTP facade retains its original typed query cause");
            assert_eq!(
                std::mem::discriminant(source),
                std::mem::discriminant(&cause(kind))
            );
            if let QueryError::NeedsInput(request) = source {
                match cause(kind) {
                    QueryError::NeedsInput(expected) => assert_eq!(request, &expected),
                    _ => unreachable!(),
                }
            }
            let owned = owned.into_response();
            assert_eq!(owned.status(), direct.status());
            let direct = axum::body::to_bytes(direct.into_body(), 4096)
                .await
                .unwrap();
            let owned = axum::body::to_bytes(owned.into_body(), 4096).await.unwrap();
            assert_eq!(owned, direct);
        }
    }

    /// Every `BlobUploadError` answers its own status, with the variant's own
    /// text as the body's `error` (`defra.blob.upload.parts`).
    #[test]
    fn a_blob_upload_error_maps_to_its_status_and_text() {
        use axum::response::IntoResponse;
        use db::write::blob_upload::BlobUploadError;
        let cases: [(BlobUploadError, StatusCode); 8] = [
            (BlobUploadError::NotFound("u".into()), StatusCode::NOT_FOUND),
            (BlobUploadError::Committed("u".into()), StatusCode::CONFLICT),
            (
                BlobUploadError::WrongStart {
                    upload: "u".into(),
                    received: 1,
                    start: 0,
                },
                StatusCode::CONFLICT,
            ),
            (BlobUploadError::Busy("u".into()), StatusCode::CONFLICT),
            (
                BlobUploadError::OverSize {
                    upload: "u".into(),
                    received: 1,
                    size: 0,
                },
                StatusCode::BAD_REQUEST,
            ),
            (
                BlobUploadError::Incomplete {
                    upload: "u".into(),
                    received: 0,
                    size: 1,
                },
                StatusCode::BAD_REQUEST,
            ),
            (
                BlobUploadError::NotBlob {
                    collection: "C".into(),
                    field: "f".into(),
                },
                StatusCode::BAD_REQUEST,
            ),
            (
                BlobUploadError::TooMany(256),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
        ];
        workers::block_on(async {
            for (variant, expected) in cases {
                let text = variant.to_string();
                let error = HttpError::from(DbError::BlobUpload(variant));
                let response = error.into_response();
                assert_eq!(response.status(), expected, "{text}");
                let body = axum::body::to_bytes(response.into_body(), 4096)
                    .await
                    .unwrap();
                let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(body["error"], text);
            }
        })
        .unwrap();
    }
}
