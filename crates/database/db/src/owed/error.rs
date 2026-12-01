//! Errors reading a log of owed items.

use thiserror::Error;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Error)]
pub enum Error {
    #[error("storage error: {0}")]
    Storage(#[from] storage::Error),

    #[error("owed work log entry is not an item id")]
    NotAnItem,

    #[error("owed work log entry without a position")]
    NoPosition,
}
