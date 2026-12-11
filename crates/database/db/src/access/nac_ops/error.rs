use crate::error::Error;

/// Why a node access control operation was refused or failed. Each refusal
/// Go's DefraDB has carries Go's text.
#[derive(Debug, thiserror::Error)]
pub enum NodeAcpError {
    /// Node access control was never set up on this node, or was purged.
    #[error("node acp is not configured")]
    NotConfigured,
    /// Disabling a node access control that is already off.
    #[error("node acp is already disabled")]
    AlreadyDisabled,
    /// Re-enabling a node access control that is already on.
    #[error("node acp is already enabled")]
    AlreadyEnabled,
    /// A relationship operation while node access control is off.
    #[error("operation requires ACP, but ACP not available")]
    AcpNotAvailable,
    /// A relationship operation with no identity acting in the request.
    #[error("node acp relationship operation requires identity")]
    RequiresIdentity,
    /// No target actor was given.
    #[error("acp relationship target actor must not be empty")]
    TargetActorEmpty,
    /// The relation is not one the node's policy has.
    #[error("relation not in resource")]
    RelationNotInResource,
    /// The target actor is neither a DID nor `*`.
    #[error("actor must be a valid did")]
    InvalidActor,
    /// No collection name was given for a collection relationship change.
    #[error("collection name can't be empty")]
    CollectionNameEmpty,
    /// The named collection does not exist.
    #[error("collection '{0}' not found")]
    CollectionNotFound(String),
    /// The node access control store refused or failed.
    #[error(transparent)]
    Nac(crate::nac::Error),
    /// The caller may not run the operation.
    #[error(transparent)]
    Db(Error),
}

impl From<Error> for NodeAcpError {
    fn from(error: Error) -> Self {
        match error {
            Error::NodeAcp(source) => *source,
            Error::Nac(source) => Self::from(source),
            source => Self::Db(source),
        }
    }
}

impl From<crate::nac::Error> for NodeAcpError {
    /// The manager's refusals as the operation's own, Go's texts included.
    fn from(error: crate::nac::Error) -> Self {
        match error {
            crate::nac::Error::NotConfigured => NodeAcpError::NotConfigured,
            crate::nac::Error::AlreadyDisabled => NodeAcpError::AlreadyDisabled,
            crate::nac::Error::AlreadyEnabled => NodeAcpError::AlreadyEnabled,
            crate::nac::Error::NotEnabled => NodeAcpError::AcpNotAvailable,
            crate::nac::Error::RequiresIdentity => NodeAcpError::RequiresIdentity,
            crate::nac::Error::TargetActorEmpty => NodeAcpError::TargetActorEmpty,
            crate::nac::Error::RelationNotInResource => NodeAcpError::RelationNotInResource,
            crate::nac::Error::InvalidActor => NodeAcpError::InvalidActor,
            crate::nac::Error::CollectionNameEmpty => NodeAcpError::CollectionNameEmpty,
            crate::nac::Error::CollectionNotFound(name) => NodeAcpError::CollectionNotFound(name),
            crate::nac::Error::NotAuthorized(permission) => Error::NotAuthorized {
                permission: permission.as_str().to_owned(),
            }
            .into(),
            other => NodeAcpError::Nac(other),
        }
    }
}

impl NodeAcpError {
    /// Whether every try of the write lost its commit, so running the
    /// operation again may succeed.
    pub fn is_conflict(&self) -> bool {
        matches!(self, NodeAcpError::Nac(crate::nac::Error::Conflict(_)))
            || matches!(
                self,
                NodeAcpError::Db(error)
                    if error.is_txn_conflict() || error.is_txn_retry_exhausted()
            )
    }
}
