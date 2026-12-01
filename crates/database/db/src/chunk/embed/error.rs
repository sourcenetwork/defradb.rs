//! Why a chunk could not get its vector.

use thiserror::Error;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Error)]
pub enum Error {
    #[error("storage error: {0}")]
    Storage(#[from] storage::Error),

    #[error("{0}")]
    Database(#[source] Box<crate::error::Error>),

    #[error("{0}")]
    Query(#[from] query::error::QueryError),

    #[error("{0}")]
    Log(#[from] crate::owed::Error),

    #[error("{0}")]
    Transaction(#[from] datastore::Error),

    #[error("{0}")]
    Index(#[source] Box<crate::index::error::Error>),

    /// Why chunks got no vector, as the status shows it.
    #[error("{0}")]
    Chunk(String),
}

impl From<crate::error::Error> for Error {
    fn from(error: crate::error::Error) -> Self {
        match error {
            crate::error::Error::Storage(error) => Self::Storage(error),
            error => Self::Database(Box::new(error)),
        }
    }
}

impl From<crate::index::error::Error> for Error {
    fn from(error: crate::index::error::Error) -> Self {
        match error {
            crate::index::error::Error::Storage(error) => Self::Storage(error),
            error => Self::Index(Box::new(error)),
        }
    }
}
