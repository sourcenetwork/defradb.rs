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
