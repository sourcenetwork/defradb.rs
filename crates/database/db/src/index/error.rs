//! Errors raised by index maintenance.

pub use crate::error::{Error, Result};

/// A vector whose dimensions differ from the indexed vectors.
#[derive(Debug, thiserror::Error)]
#[error("vector index holds {indexed}-dimension vectors, got {got}")]
pub struct VectorDimensionMismatch {
    pub indexed: usize,
    pub got: usize,
}

impl From<crate::owed::Error> for Error {
    fn from(error: crate::owed::Error) -> Self {
        match error {
            crate::owed::Error::Storage(error) => Error::Storage(error),
            crate::owed::Error::Datastore(error) => Error::from(error),
            other => Error::Other(other.to_string()),
        }
    }
}

/// Read and storage ports keep the engine's original error text.
pub(crate) fn detail(error: &Error) -> &dyn std::fmt::Display {
    match error {
        Error::VectorDimensionMismatch(cause) => cause,
        cause => cause,
    }
}
