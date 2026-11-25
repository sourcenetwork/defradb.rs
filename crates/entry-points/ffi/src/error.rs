/// Errors returned by the Rust side of the C API.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Node(#[from] defra_node::Error),

    #[error("{}", crate::ERR_INVALID_NODE_HANDLE)]
    InvalidNodeHandle,
    #[error("{}", crate::helpers::ERR_RUNTIME_NOT_INITIALIZED)]
    RuntimeUnavailable,
    #[error("{0} is null")]
    RequiredCString(String),
    #[error("not authorized to perform operation. Permission: {}", .0.as_str())]
    NotAuthorized(::acp::nac::NodePermission),
    #[error("failed to derive DID: {0}")]
    IdentityDid(#[source] identity::Error),
    #[error("unsupported identity key type: {0}")]
    UnsupportedIdentityKeyType(crypto::KeyType),
    #[error(transparent)]
    Core(#[from] defra_core::Error),
    #[error("{0}")]
    Message(String),
}

impl From<String> for Error {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

/// Result returned by the Rust side of the C API.
pub type Result<T> = std::result::Result<T, Error>;
