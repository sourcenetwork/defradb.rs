use std::convert::Infallible;
use std::fmt;

use thiserror::Error;

/// Datastore failures; `Abort` is the caller's transaction refusal value.
#[derive(Error)]
#[non_exhaustive]
pub enum Error<Abort = Infallible> {
    #[error("storage error: {0}")]
    Storage(#[from] storage::Error),

    #[error(transparent)]
    Engine(storage::Error),

    #[error("transaction retry attempts exhausted: {0}")]
    Exhausted(storage::corekv::TransactionConflict),

    #[error("transaction attempt aborted by its caller")]
    Abort(Abort),

    #[error("transaction already committed")]
    TxnAlreadyCommitted,

    #[error("transaction already discarded")]
    TxnAlreadyDiscarded,

    #[error("transaction still has active references")]
    TxnStillInUse,
}

impl<Abort> fmt::Debug for Error<Abort> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Storage(source) => formatter.debug_tuple("Storage").field(source).finish(),
            Self::Engine(source) => formatter.debug_tuple("Engine").field(source).finish(),
            Self::Exhausted(conflict) => {
                formatter.debug_tuple("Exhausted").field(conflict).finish()
            }
            Self::Abort(_) => formatter.write_str("Abort(<typed domain error>)"),
            Self::TxnAlreadyCommitted => formatter.write_str("TxnAlreadyCommitted"),
            Self::TxnAlreadyDiscarded => formatter.write_str("TxnAlreadyDiscarded"),
            Self::TxnStillInUse => formatter.write_str("TxnStillInUse"),
        }
    }
}

/// Result type for datastore operations and typed transaction refusals.
pub type Result<T, Abort = Infallible> = std::result::Result<T, Error<Abort>>;

impl<Abort> Error<Abort> {
    /// Recover the caller's refusal, or the same non-abort error without a carrier.
    pub fn into_abort(self) -> Result<Abort> {
        Err(match self {
            Self::Abort(value) => return Ok(value),
            Self::Storage(source) => Error::Storage(source),
            Self::Engine(source) => Error::Engine(source),
            Self::Exhausted(conflict) => Error::Exhausted(conflict),
            Self::TxnAlreadyCommitted => Error::TxnAlreadyCommitted,
            Self::TxnAlreadyDiscarded => Error::TxnAlreadyDiscarded,
            Self::TxnStillInUse => Error::TxnStillInUse,
        })
    }
}

impl Error {
    /// Use a default datastore failure inside an attempt with a caller's refusal type.
    pub fn widen<Abort>(self) -> Error<Abort> {
        match self {
            Self::Storage(source) => Error::Storage(source),
            Self::Engine(source) => Error::Engine(source),
            Self::Exhausted(conflict) => Error::Exhausted(conflict),
            Self::Abort(never) => match never {},
            Self::TxnAlreadyCommitted => Error::TxnAlreadyCommitted,
            Self::TxnAlreadyDiscarded => Error::TxnAlreadyDiscarded,
            Self::TxnStillInUse => Error::TxnStillInUse,
        }
    }
}
