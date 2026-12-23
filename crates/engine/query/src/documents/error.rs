use crate::executor::{
    DOCUMENT_ALREADY_EXISTS_ERROR_CODE, DOCUMENT_DELETED_ERROR_CODE, STORAGE_FULL_ERROR_CODE,
    UNIQUE_CONSTRAINT_VIOLATION_ERROR_CODE, VECTOR_PENDING_LIMIT_ERROR_CODE,
};

/// Why a document write was refused, in Go's words.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The document does not exist, or the caller may not see it. Go's text.
    #[error("document not found or not authorized to access")]
    DocumentNotFound,
    /// The request was refused; its message, unchanged.
    #[error("{0}")]
    Request(String),
    /// The commit lost a write conflict. Go's text.
    #[error("transaction conflict. Please retry")]
    Conflict,
    /// A unique index refused the write; its message, unchanged.
    #[error("{0}")]
    UniqueViolation(String),
    /// A deferred vector index refused the write at its `pendingLimit`; its
    /// message, unchanged.
    #[error("{0}")]
    VectorPendingLimit(String),
    /// The create's document ID is already stored. Go's text.
    #[error("a document with the given ID already exists. DocID: {0}")]
    AlreadyExists(String),
    /// The save named a document that has been deleted. Go's text.
    #[error("a document with the given ID has been deleted. DocID: {0}")]
    Deleted(String),
    /// The write named a collection that does not exist. Go's text.
    #[error("collection not found")]
    CollectionNotFound,
    /// The write named the secondary side of a relation. Go's text.
    #[error("cannot set relation from secondary side. Name: {0}")]
    SecondaryRelation(String),
    /// A storage failure that may follow the commit. Its commit state is
    /// unknown to the server.
    #[error("{0}")]
    StorageFull(String),
    /// A backend refusal whose commit state the server cannot classify.
    #[error("{0}")]
    Backend(String),
    /// A write failure whose commit decided its outcome: the refusal's own
    /// kind, which keeps its status and code, and what the commit did,
    /// `aborted` (`defra.txn.commit_outcome.not_committed`) or
    /// `indeterminate` (`defra.txn.commit_outcome.indeterminate`).
    #[error("{0}")]
    Commit(Box<Error>, defra_core::CommitOutcome),
}

impl Error {
    /// The stable code a client reports with this refusal, beside Go's text:
    /// [`DOCUMENT_ALREADY_EXISTS_ERROR_CODE`], [`DOCUMENT_DELETED_ERROR_CODE`],
    /// [`UNIQUE_CONSTRAINT_VIOLATION_ERROR_CODE`] or
    /// [`VECTOR_PENDING_LIMIT_ERROR_CODE`].
    pub fn code(&self) -> Option<&'static str> {
        match self {
            Self::AlreadyExists(_) => Some(DOCUMENT_ALREADY_EXISTS_ERROR_CODE),
            Self::Deleted(_) => Some(DOCUMENT_DELETED_ERROR_CODE),
            Self::UniqueViolation(_) => Some(UNIQUE_CONSTRAINT_VIOLATION_ERROR_CODE),
            Self::VectorPendingLimit(_) => Some(VECTOR_PENDING_LIMIT_ERROR_CODE),
            Self::StorageFull(_) => Some(STORAGE_FULL_ERROR_CODE),
            Self::Commit(error, _) => error.code(),
            Self::DocumentNotFound
            | Self::Request(_)
            | Self::Conflict
            | Self::CollectionNotFound
            | Self::SecondaryRelation(_)
            | Self::Backend(_) => None,
        }
    }

    /// Whether this failure is known to have happened before any commit.
    pub fn is_known_aborted(&self) -> bool {
        match self {
            Self::Commit(_, outcome) => *outcome == defra_core::CommitOutcome::NotCommitted,
            Self::StorageFull(_) | Self::Backend(_) => false,
            _ => true,
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;
