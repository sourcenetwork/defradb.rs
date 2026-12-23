use crypto::KeyType;
use thiserror::Error;

/// Why a bearer token was refused, in Go's words, so a caller sees the same
/// reason whichever runtime and client it goes through.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum Rejection {
    /// Malformed, forged, or sent under a scheme other than `Bearer`. Which
    /// one is not said, so a caller learns nothing about key validity.
    #[error("invalid auth token")]
    InvalidToken,
    #[error("auth token has expired")]
    Expired,
    #[error("auth token is not yet valid")]
    NotYetValid,
    #[error("auth token is missing the audience claim")]
    MissingAudience,
    #[error("auth token audience does not match the request host")]
    AudienceMismatch,
    #[error("auth token is missing or has an invalid key type claim")]
    MissingKeyType,
    #[error("auth token subject is not a valid public key")]
    InvalidSubject,
    /// A verify-only key, which only an HTTP bearer accepts, presented to a
    /// surface that takes none.
    #[error("{0:?} is not supported for identity operations")]
    UnsupportedKeyType(KeyType),
}
