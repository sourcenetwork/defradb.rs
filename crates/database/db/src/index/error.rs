//! Errors raised by index maintenance.

use thiserror::Error;

/// Result alias used throughout the index_manager module.
pub type Result<T> = std::result::Result<T, Error>;

/// Errors that can occur during index operations.
#[derive(Debug, Error)]
pub enum Error {
    #[error("storage error: {0}")]
    Storage(#[from] storage::Error),

    #[error("invalid document: {0}")]
    InvalidDocument(String),

    #[error("vector index entry point {entry_point} is not in the store")]
    VectorEntryPointNotFound { entry_point: u64 },

    #[error("vector index holds {indexed}-dimension vectors, got {got}")]
    VectorDimensionMismatch { indexed: usize, got: usize },

    #[error("DiskANN code of node {id} is {got} bytes, the index's codes are {expected}")]
    DiskAnnCodeLength {
        id: u64,
        expected: usize,
        got: usize,
    },

    #[error("DiskANN resident codes outgrow a u32 slot at node {id}")]
    DiskAnnCodeSlots { id: u64 },

    /// Go's `newErrMalformedPending`.
    #[error("malformed vector pending entry. NodeID: {node}, Length: {length}")]
    MalformedVectorPending { node: u64, length: usize },

    /// Go's `newErrUnknownPendingOp`.
    #[error("unknown vector pending entry op. NodeID: {node}, Op: {op}")]
    UnknownVectorPendingOp { node: u64, op: u8 },

    /// A write that would add a pending document to a deferred vector index
    /// whose `pendingLimit` the pending set it sees has reached. It succeeds
    /// once the drain has applied enough of the set.
    #[error("deferred vector index pending limit reached. Index: {index}, Limit: {limit}")]
    DeferredVectorPendingLimit { index: String, limit: u64 },

    #[error("{0}")]
    Other(String),

    #[error("deferred index {index_id} of collection '{collection}' did not drain: {source}")]
    DeferredDrain {
        collection: String,
        index_id: u32,
        source: Box<Error>,
    },

    #[error("document {doc}: {source}")]
    DeferredDrainDocument { doc: String, source: Box<Error> },

    /// A local write of a value another live document already indexes. It
    /// names the writer and the values it wrote, never the document holding
    /// the value, which the writer may not be allowed to read (Go's
    /// `NewErrCanNotIndexNonUniqueFields`).
    #[error("can not index a doc's field(s) that violates unique index. DocID: {doc_id}{fields}")]
    UniqueViolation { doc_id: String, fields: String },

    /// A rebuild that would give the unique index `index_id` one value for
    /// two documents because a migration gave it to one of them. It names
    /// the document the rebuild was indexing and its values.
    #[error("can not index a doc's field(s) that violates unique index. DocID: {doc_id}{fields}")]
    RebuildUniqueViolation {
        index_id: u32,
        doc_id: String,
        fields: String,
    },

    /// A unique violation by an update, wrapped as Go's `NewErrUpdateIndex` wraps it.
    #[error("failed to update index: {source}. IndexName: {index}")]
    UpdateIndex { index: String, source: Box<Error> },
}

impl From<crate::owed::Error> for Error {
    fn from(error: crate::owed::Error) -> Self {
        match error {
            crate::owed::Error::Storage(error) => Error::Storage(error),
            other => Error::Other(other.to_string()),
        }
    }
}

impl Error {
    /// Whether this is a unique-index rejection, as opposed to a transient
    /// storage failure that should retry.
    pub fn is_unique_constraint_violation(&self) -> bool {
        matches!(self, Error::Storage(source) if source.is_unique_constraint_violation())
            || matches!(self, Error::UniqueViolation { .. })
            || matches!(self, Error::RebuildUniqueViolation { .. })
            || matches!(self, Error::UpdateIndex { source, .. } if source.is_unique_constraint_violation())
    }
}
