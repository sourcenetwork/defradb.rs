//! Why a hybrid envelope, or a value it is built from, is refused.

/// A refused envelope value. Authentication failures say nothing about which
/// check failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum EnvelopeError {
    /// No recipient key was advertised.
    #[error("no X-Wing encapsulation key was advertised")]
    MissingRecipientKey,
    /// Only a bare X25519 key was advertised: the classical envelope, which
    /// this line does not produce.
    #[error("only an X25519 key was advertised, not an X-Wing encapsulation key")]
    ClassicalRecipientKey,
    /// The advertised key does not hold a valid X-Wing encapsulation key.
    #[error("the advertised X-Wing encapsulation key is invalid")]
    InvalidRecipientKey,
    /// No encapsulation came with the sealed payloads.
    #[error("the envelope carries no X-Wing encapsulation")]
    MissingEncapsulation,
    /// The sender answered with a bare X25519 key: the classical envelope.
    #[error("the envelope is the classical X25519 envelope")]
    ClassicalEnvelope,
    /// The encapsulation is not an X-Wing ciphertext.
    #[error("the X-Wing encapsulation is invalid")]
    InvalidEncapsulation,
    /// A value names a version this node does not speak.
    #[error("unsupported envelope version {0}")]
    UnsupportedVersion(u8),
    /// A sealed payload is shorter than its fixed parts.
    #[error("the sealed payload is truncated")]
    Truncated,
    /// Decapsulation, the HMAC or the AES-GCM tag failed.
    #[error("authentication failed")]
    Authentication,
}
