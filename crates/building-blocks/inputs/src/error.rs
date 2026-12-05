//! Why a service could not answer a key.

use std::time::Duration;

/// Why a key has no answer. `E` is the source's own error.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error<E = crate::embeddings::EmbeddingCallError> {
    /// The remote side answered with an error, after the retries it allowed.
    #[error("{0}")]
    Source(E),
    /// No answer came within the deadline.
    #[error("no answer within {0:?}")]
    Deadline(Duration),
    /// The runtime stopped the round trip before it ended.
    #[error("the network runtime stopped before the answer came")]
    Closed,
    /// The round trip panicked; only its own keys failed.
    #[error("the request panicked")]
    Panicked,
    /// The source answered a different number of keys than it was asked.
    #[error("asked for {expected} answers, got {got}")]
    Answers {
        /// Keys asked.
        expected: usize,
        /// Answers returned.
        got: usize,
    },
}

impl<E> Error<E> {
    /// The source's own error, when that is why.
    pub fn source_error(&self) -> Option<&E> {
        match self {
            Self::Source(error) => Some(error),
            _ => None,
        }
    }
}

impl From<crate::embeddings::EmbeddingCallError> for Error {
    fn from(error: crate::embeddings::EmbeddingCallError) -> Self {
        Self::Source(error)
    }
}
