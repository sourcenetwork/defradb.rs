//! Errors raised by index maintenance.

pub use crate::error::{Error, Result};

/// A vector whose dimensions differ from the indexed vectors.
#[derive(Debug, thiserror::Error)]
#[error("vector index holds {indexed}-dimension vectors, got {got}")]
pub struct VectorDimensionMismatch {
    pub indexed: usize,
    pub got: usize,
}

/// Read and storage ports keep the engine's original error text.
pub(crate) fn detail(error: &Error) -> &dyn std::fmt::Display {
    match error {
        Error::VectorDimensionMismatch(cause) => cause,
        cause => cause,
    }
}
