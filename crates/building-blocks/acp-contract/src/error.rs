//! Errors returned by [`crate::ReadAccessSession`] implementations.

use thiserror::Error;

/// Error returned during read-access planning or batch bitmask evaluation.
#[derive(Debug, Error)]
pub enum ReadAccessError {
    /// A strict access check failed because the backend could not produce an answer.
    #[error("access check unavailable: {message}")]
    Unavailable { retryable: bool, message: String },

    /// A remote/external backend needs a prepared input fetched off the database worker
    /// before this attempt can complete.
    #[error("access check requires prepared input")]
    NeedsInput {
        /// Exact serialized request bytes for the host's prepared-input memo.
        request: Vec<u8>,
    },

    /// Typed host or adapter error passed through without stringifying its cause.
    #[cfg_attr(
        dylint_lib = "defra_code_shape",
        expect(
            erased_error_signature,
            reason = "host and query adapters depend on acp-contract; preserve their original typed error as the source without depending on them"
        )
    )]
    #[error("access evaluation failed: {0}")]
    External(#[source] Box<dyn std::error::Error + Send + Sync>),

    /// Internal or storage failure while reading policy or tuple state.
    #[error("access evaluation failed: {0}")]
    Internal(String),
}

pub type Result<T, E = ReadAccessError> = std::result::Result<T, E>;

pub type ReadAccessResult<T> = Result<T>;
