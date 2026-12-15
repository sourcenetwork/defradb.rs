/// Why a signed record could not be made, read or verified.
#[derive(Debug, thiserror::Error)]
pub enum SignedError {
    #[error("failed to encode a signed record: {0}")]
    Encode(String),
    #[error("failed to decode a signed record: {0}")]
    Decode(String),
    #[error("failed to sign a record as {did}: {reason}")]
    Sign { did: String, reason: String },
    #[error("the record's signature does not verify: {0}")]
    Verify(String),
}
