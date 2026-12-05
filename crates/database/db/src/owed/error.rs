//! Errors reading a log of owed items.

use thiserror::Error;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Error)]
pub enum Error {
    #[error("storage error: {0}")]
    Storage(#[from] storage::Error),

    #[error(transparent)]
    Datastore(datastore::Error),

    #[error("owed work log entry is not an item id")]
    NotAnItem,

    #[error("owed work log entry without a position")]
    NoPosition,
}

impl From<datastore::Error> for Error {
    fn from(error: datastore::Error) -> Self {
        match error {
            datastore::Error::Engine(source) => Self::Storage(source),
            other => Self::Datastore(other),
        }
    }
}
