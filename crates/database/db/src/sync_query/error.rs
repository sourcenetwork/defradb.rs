//! What registering a sync query, or keeping its tree, can fail with.

use thiserror::Error;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, Error)]
pub enum Error {
    #[error("collection '{0}' not found")]
    CollectionNotFound(String),

    #[error("invalid sync query filter: {0}")]
    InvalidFilter(String),

    #[error("collection '{0}' stores no documents of its own: a sync query needs one that does")]
    NoDocuments(String),

    #[error(transparent)]
    Schema(#[from] schema::SchemaError),

    #[error("too many sync queries on collection {collection}: at most {limit}")]
    TooManyOnCollection { collection: String, limit: usize },

    #[error("too many sync queries on this node: at most {0}")]
    TooManyOnNode(usize),

    #[error("sync query not found: {0}")]
    NotFound(String),

    #[error("cannot drop or rename field {field}: sync query {query} filters on it")]
    FieldInUse { field: String, query: String },

    #[error("sync query registrations of collection {collection} are unreadable: {reason}")]
    Registry { collection: u32, reason: String },

    #[error("sync query {query} on collection {collection}: {source}")]
    Drain {
        collection: String,
        query: u32,
        #[source]
        source: Box<Error>,
    },

    #[error("document {doc}: {reason}")]
    Document { doc: String, reason: String },

    #[error("sync query tree: {0}")]
    Tree(#[from] prolly::Error),

    #[error("storage error: {0}")]
    Storage(#[from] storage::Error),

    #[error(transparent)]
    Datastore(datastore::Error),

    #[error(transparent)]
    Owed(#[from] crate::owed::Error),

    #[error("{0}")]
    Database(String),
}

impl From<datastore::Error> for Error {
    fn from(error: datastore::Error) -> Self {
        match error {
            datastore::Error::Engine(source) => Self::Storage(source),
            datastore::Error::Exhausted(conflict) => {
                Self::Storage(storage::Error::TxnRetryExhausted(conflict))
            }
            other => Self::Datastore(other),
        }
    }
}

impl From<crate::Error> for Error {
    fn from(error: crate::Error) -> Self {
        match error {
            crate::Error::Storage(source) => Self::Storage(source),
            crate::Error::Datastore(source) => Self::from(source),
            crate::Error::SyncQuery(source) => source,
            other => Self::Database(other.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A datastore that ran out of conflict retries is a storage failure of
    /// the sync query, not a datastore one: a page's planner returns only
    /// `Error::Storage` and records every other error against its document,
    /// so the failure would be kept as a failed document instead of retrying
    /// the page.
    #[test]
    fn an_exhausted_datastore_retry_is_a_storage_failure() {
        let conflict = storage::corekv::TransactionConflict {
            access: regolith::Access::ReadForUpdate,
            winning_write: regolith::WriteKind::Delete,
            observed_seq: 4,
            latest_seq: 9,
        };
        let error = Error::from(datastore::Error::Exhausted(conflict));
        assert!(
            matches!(
                error,
                Error::Storage(storage::Error::TxnRetryExhausted(source)) if source == conflict
            ),
            "an exhausted retry was not a storage failure: {error:?}"
        );
    }
}
