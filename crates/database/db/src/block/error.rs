/// Why a signed-block request could not resolve its caller.
#[derive(Debug, thiserror::Error)]
pub enum BlockError {
    /// The caller's acting identity is not a DID.
    #[error("invalid caller DID: {0}")]
    InvalidCaller(#[source] identity::Error),
}
