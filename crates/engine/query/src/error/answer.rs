//! What a failed operation answers its client, the same on every surface that
//! serves the node API: the kind of failure, which fixes the status and the
//! code, the message, and what a write's commit did.

use defra_core::CommitOutcome;

use super::{QueryError, TransactionError};
use crate::executor::{
    DOCUMENT_ALREADY_EXISTS_ERROR_CODE, DOCUMENT_DELETED_ERROR_CODE, STORAGE_FULL_ERROR_CODE,
    TXN_CONFLICT_MESSAGE, UNIQUE_CONSTRAINT_VIOLATION_ERROR_CODE, VECTOR_PENDING_LIMIT_ERROR_CODE,
};
use crate::rest::RestError;
use crate::txn::WriteOutcome;

/// How an operation failed, as its client tells failures apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnswerKind {
    BadRequest,
    /// A bad request whose refusal has a stable code.
    Refused(&'static str),
    /// A create or upsert of a deleted document.
    DocumentDeleted,
    Unauthorized,
    Forbidden,
    NotFound,
    Conflict,
    TransactionConflict,
    UniqueViolation,
    /// A create whose document ID is stored.
    DocumentAlreadyExists,
    UnprocessableEntity,
    /// An upload that sent nothing for longer than the node waits.
    RequestTimeout,
    /// An upload that declares no length where the node bounds its size.
    LengthRequired,
    /// An upload larger than the node takes.
    PayloadTooLarge,
    Internal,
    NotImplemented,
    ServiceUnavailable,
    StorageFull,
}

impl AnswerKind {
    /// The HTTP status of this failure.
    pub const fn status(self) -> u16 {
        match self {
            Self::BadRequest | Self::Refused(_) | Self::DocumentDeleted => 400,
            Self::Unauthorized => 401,
            Self::Forbidden => 403,
            Self::NotFound => 404,
            Self::RequestTimeout => 408,
            Self::Conflict
            | Self::TransactionConflict
            | Self::UniqueViolation
            | Self::DocumentAlreadyExists => 409,
            Self::LengthRequired => 411,
            Self::PayloadTooLarge => 413,
            Self::UnprocessableEntity => 422,
            Self::Internal => 500,
            Self::NotImplemented => 501,
            Self::ServiceUnavailable => 503,
            Self::StorageFull => 507,
        }
    }

    /// The stable code of this failure, when it has one.
    pub const fn code(self) -> Option<&'static str> {
        match self {
            Self::Refused(code) => Some(code),
            Self::DocumentDeleted => Some(DOCUMENT_DELETED_ERROR_CODE),
            Self::UniqueViolation => Some(UNIQUE_CONSTRAINT_VIOLATION_ERROR_CODE),
            Self::DocumentAlreadyExists => Some(DOCUMENT_ALREADY_EXISTS_ERROR_CODE),
            Self::StorageFull => Some(STORAGE_FULL_ERROR_CODE),
            _ => None,
        }
    }
}

/// A failed operation as its client sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorAnswer {
    pub kind: AnswerKind,
    pub message: String,
    /// What the write's commit did, where that was decided.
    pub commit: Option<CommitOutcome>,
}

impl ErrorAnswer {
    pub fn new(kind: AnswerKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            commit: None,
        }
        .in_its_words()
    }

    /// The answer to a failure known only by its message.
    pub fn of_message(message: String) -> Self {
        let kind = classify_message(&message).unwrap_or(AnswerKind::BadRequest);
        Self::new(kind, message)
    }

    /// This answer with the outcome its commit decided.
    #[must_use]
    pub fn with_commit(mut self, outcome: CommitOutcome) -> Self {
        self.commit = Some(outcome);
        self
    }

    /// The outcome a write that failed this way reports. A decided one wins;
    /// a full store may have committed.
    pub fn outcome(&self) -> Option<WriteOutcome> {
        match self.commit {
            Some(outcome) => WriteOutcome::of_commit(outcome),
            None if self.kind == AnswerKind::StorageFull => Some(WriteOutcome::Indeterminate),
            None => None,
        }
    }

    /// Marks a write refusal whose commit is known not to have run. Full
    /// storage and an internal failure may follow a commit, and a failure
    /// whose commit already decided its outcome keeps it.
    #[must_use]
    pub fn write_aborted(self) -> Self {
        match self.kind {
            AnswerKind::StorageFull | AnswerKind::Internal => self,
            _ if self.commit.is_some() => self,
            _ => self.with_commit(CommitOutcome::NotCommitted),
        }
    }

    /// A conflict answers in Go's words, whatever it was wrapped in.
    fn in_its_words(mut self) -> Self {
        if self.kind == AnswerKind::TransactionConflict {
            self.message = TXN_CONFLICT_MESSAGE.to_owned();
        }
        self
    }

    fn refused_or_message(code: Option<&'static str>, message: String) -> Self {
        match code {
            Some(code) => Self::new(AnswerKind::Refused(code), message),
            None => Self::of_message(message),
        }
    }
}

impl From<&QueryError> for ErrorAnswer {
    fn from(error: &QueryError) -> Self {
        let kind = match error {
            QueryError::Rest(source) => return source.as_ref().into(),
            QueryError::Transaction(source) => return source.into(),
            QueryError::Documents(source) => return Self::of_write(source),
            QueryError::UnsupportedFieldType(refusals) => {
                return Self::refused_or_message(Some(refusals.code()), error.to_string())
            }
            // The walk's words and the backstop's are one refusal: the same
            // answer, from the same classifier.
            QueryError::AccessRefused(message) | QueryError::Execution(message) => {
                return Self::of_message(message.clone())
            }
            QueryError::CollectionNotFound(_) | QueryError::DocumentNotFound(_) => {
                AnswerKind::NotFound
            }
            QueryError::Storage(source) if source.is_not_found() => AnswerKind::NotFound,
            QueryError::Storage(source @ storage::Error::WalLatched(_)) => {
                let kind = match source.is_storage_full() {
                    true => AnswerKind::StorageFull,
                    false => AnswerKind::Internal,
                };
                return Self::new(kind, error.to_string()).with_commit(CommitOutcome::NotCommitted);
            }
            QueryError::Storage(source) if source.is_storage_full() => AnswerKind::StorageFull,
            QueryError::Storage(source) if source.is_txn_conflict() => {
                AnswerKind::TransactionConflict
            }
            QueryError::Storage(source) if source.is_unique_constraint_violation() => {
                AnswerKind::UniqueViolation
            }
            QueryError::TransactionConflict(_) => AnswerKind::TransactionConflict,
            QueryError::UniqueViolation(_) => AnswerKind::UniqueViolation,
            QueryError::PermissionDenied(_)
            | QueryError::AcpRegistrationFailed { .. }
            | QueryError::AcpCheckFailed { .. }
            | QueryError::AcpRegistrationCheckFailed { .. } => AnswerKind::Unauthorized,
            QueryError::DocumentAlreadyExists(_) => AnswerKind::DocumentAlreadyExists,
            QueryError::DocumentDeleted(_) => AnswerKind::DocumentDeleted,
            QueryError::VectorPendingLimit(_) => {
                AnswerKind::Refused(VECTOR_PENDING_LIMIT_ERROR_CODE)
            }
            _ => AnswerKind::BadRequest,
        };
        Self::new(kind, error.to_string())
    }
}

impl From<&TransactionError> for ErrorAnswer {
    fn from(error: &TransactionError) -> Self {
        let message = || error.to_string();
        let answer = match error {
            TransactionError::NotFound(_) => Self::new(AnswerKind::NotFound, message()),
            TransactionError::AlreadyFinalized(_) => Self::new(AnswerKind::Conflict, message()),
            TransactionError::Execution(message)
            | TransactionError::CommitRefused(message)
            | TransactionError::CommitUncertain(message)
            | TransactionError::Operation(message) => Self::of_message(message.clone()),
            TransactionError::Invalid(message) => {
                Self::new(AnswerKind::UnprocessableEntity, message.clone())
            }
            TransactionError::Storage(cause) if cause.is_storage_full() => {
                Self::new(AnswerKind::StorageFull, message())
            }
            TransactionError::Storage(_)
            | TransactionError::LockPoisoned(_)
            | TransactionError::NeedsInput(_) => Self::new(AnswerKind::Internal, message()),
            TransactionError::Conflict(_) => Self::new(AnswerKind::TransactionConflict, message()),
            TransactionError::NotSupported(_) => Self::new(AnswerKind::BadRequest, message()),
            TransactionError::UnsupportedFieldType(refusals) => {
                Self::refused_or_message(Some(refusals.code()), message())
            }
        };
        match error.commit_outcome() {
            Some(outcome) if WriteOutcome::of_commit(outcome).is_some() => {
                answer.with_commit(outcome)
            }
            _ => answer,
        }
    }
}

impl From<&RestError> for ErrorAnswer {
    fn from(error: &RestError) -> Self {
        match error {
            RestError::TransactionConflict => {
                Self::new(AnswerKind::TransactionConflict, TXN_CONFLICT_MESSAGE)
            }
            RestError::CollectionNotFound(name) => Self::new(
                AnswerKind::NotFound,
                format!("Collection '{name}' not found"),
            ),
            RestError::DocumentNotFound(id) => Self::new(
                AnswerKind::NotFound,
                format!("document not found or not authorized: {id}"),
            ),
            RestError::InvalidDocId(id) => {
                Self::new(AnswerKind::BadRequest, format!("Invalid document ID: {id}"))
            }
            RestError::InvalidInput(message) => Self::new(AnswerKind::BadRequest, message),
            RestError::PermissionDenied(message) => Self::new(AnswerKind::Unauthorized, message),
            RestError::Internal(message) => Self::new(
                classify_message(message).unwrap_or(AnswerKind::Internal),
                message,
            ),
        }
    }
}

/// A document write's refusal, with Go's status, code and unmodified text.
impl From<&crate::documents::Error> for ErrorAnswer {
    fn from(error: &crate::documents::Error) -> Self {
        use crate::documents::Error;

        let kind = match error {
            Error::DocumentNotFound => AnswerKind::NotFound,
            Error::Conflict => AnswerKind::TransactionConflict,
            Error::UniqueViolation(_) => AnswerKind::UniqueViolation,
            Error::VectorPendingLimit(_) => AnswerKind::Refused(VECTOR_PENDING_LIMIT_ERROR_CODE),
            Error::Request(_)
            | Error::SecondaryRelation(_)
            | Error::CollectionNotFound
            | Error::Backend(_) => return Self::of_message(error.to_string()),
            Error::StorageFull(_) => AnswerKind::StorageFull,
            Error::AlreadyExists(_) => AnswerKind::DocumentAlreadyExists,
            Error::Deleted(_) => AnswerKind::DocumentDeleted,
            Error::Commit(source, outcome) => {
                return Self::from(source.as_ref()).with_commit(*outcome)
            }
        };
        Self::new(kind, error.to_string())
    }
}

impl ErrorAnswer {
    /// The answer to a document write that failed, keeping its decision about
    /// whether its commit landed (`defra.txn.commit_outcome`).
    pub fn of_write(error: &crate::documents::Error) -> Self {
        let answer = Self::from(error);
        match error.is_known_aborted() {
            true => answer.write_aborted(),
            false => answer,
        }
    }
}

fn contains_any(message: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| message.contains(needle))
}

/// The kind of a failure known only by its message; `None` for one this does
/// not recognize. Typed errors are preferred, and ambiguous authorization and
/// not-found messages stay not found, which discloses nothing.
pub fn classify_message(message: &str) -> Option<AnswerKind> {
    let message = message.to_ascii_lowercase();
    if message == "transaction conflict. please retry"
        || message.ends_with(": transaction conflict. please retry")
    {
        return Some(AnswerKind::TransactionConflict);
    }

    const ORDERED: &[(AnswerKind, &[&str])] = &[
        (
            AnswerKind::ServiceUnavailable,
            &[
                "p2p disabled",
                "p2p is disabled",
                "database is closed",
                // a remote ACP provider that did not answer: the same call may
                // be made again
                "acp provider unavailable",
                "while the acp provider is unavailable",
            ],
        ),
        (
            AnswerKind::NotFound,
            &[
                "not found",
                "does not exist",
                "does not exists",
                "not registered",
            ],
        ),
        (
            AnswerKind::Conflict,
            &[
                "already exists",
                "already registered",
                // enabling NAC that is temporarily disabled: the node's state,
                // not the request, is what stands in the way
                "re-enable it instead",
                "multiple active collection versions",
                "transaction conflict",
                "unique constraint",
                "violates unique index",
            ],
        ),
        (
            AnswerKind::Forbidden,
            &[
                "developer mode",
                // an operation only a node in development mode serves
                "development mode",
                "nac is disabled",
                "missing permission",
                "missing required permission",
                "permission denied",
            ],
        ),
        (
            AnswerKind::Unauthorized,
            &[
                "not authorized to perform operation",
                "unauthorized",
                "not authorized",
                // the request carries no credential the node may act under
                // later
                "no authority to submit acp changes",
            ],
        ),
        (
            AnswerKind::UnprocessableEntity,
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
        ),
    ];
    ORDERED
        .iter()
        .find(|(_, needles)| contains_any(&message, needles))
        .map(|(kind, _)| *kind)
}
