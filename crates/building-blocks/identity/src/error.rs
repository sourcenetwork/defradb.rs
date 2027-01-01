//! Error types for the identity crate

use crypto::KeyType;
use thiserror::Error;

/// Result type alias for identity operations
pub type Result<T> = std::result::Result<T, Error>;

/// Identity-specific error types
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum Error {
    /// A bearer token refused, with Go's reason.
    #[error(transparent)]
    Rejected(#[from] crate::auth::Rejection),

    /// Key type is not supported for identity operations
    #[error("{0:?} is not supported for identity operations")]
    UnsupportedKeyType(KeyType),

    /// Unknown key type string
    #[error("unknown key type: {0}")]
    UnknownKeyType(String),

    /// Invalid DID format
    #[error("invalid DID: {0}")]
    InvalidDid(String),

    /// Failed to derive public key from private key
    #[error("failed to derive public key: {0}")]
    PublicKeyDerivation(String),

    /// Invalid key bytes for the specified key type
    #[error("invalid {0:?} key bytes: {1}")]
    InvalidKeyBytes(KeyType, String),

    /// JWT token encoding failed
    #[error("token encoding failed: {0}")]
    TokenEncoding(String),

    /// JWT token decoding failed
    #[error("token decoding failed: {0}")]
    TokenDecoding(String),

    /// Missing claim in token
    #[error("missing required claim: {0}")]
    MissingClaim(String),

    /// Invalid claim value in token
    #[error("invalid claim value for {claim}: {reason}")]
    InvalidClaimValue { claim: String, reason: String },

    /// Underlying crypto error
    #[error("crypto error: {0}")]
    Crypto(#[from] crypto::Error),

    /// The keyring could not sign the message
    #[cfg(feature = "keyring-signing")]
    #[error("crypto error: {0}")]
    KeyringSigning(#[source] keyring::Error),

    /// The keyring could not return its public key
    #[cfg(feature = "keyring-signing")]
    #[error("failed to read keyring public key: {0}")]
    KeyringPublicKey(#[source] keyring::Error),

    /// The signature does not verify against the loaded key
    #[cfg(feature = "keyring-signing")]
    #[error("crypto error: keyring signature does not match the identity public key")]
    KeyringSignatureMismatch,
}
