/// Why reading a signed block or checking its signature failed. HTTP, the
/// CLI and the embedded node report these texts unchanged.
#[derive(Debug, thiserror::Error)]
pub enum BlockError {
    /// The caller's acting identity is not a DID.
    #[error("invalid caller DID: {0}")]
    InvalidCaller(#[source] identity::Error),
    /// The node refused the caller, the block could not be read, or its
    /// signature did not verify.
    #[error("{0}")]
    Access(String),
}
