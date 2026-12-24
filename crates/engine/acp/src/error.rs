//! Error types for the ACP crate

use thiserror::Error;

/// Result type alias for ACP operations
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// ACP-specific error types
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum Error {
    #[error("a NAC write returned an unknown value")]
    ScopeValueType,

    #[error("a NAC write refused with an unknown error")]
    ScopeRefusalType,

    #[error(transparent)]
    Scope(zanzibar::Error),

    #[error("{0}")]
    PolicyValidation(String),

    #[error("{0}")]
    PolicyLookup(String),

    #[error("a different policy already exists under ID {0}")]
    PolicyAlreadyExists(String),

    /// JSON serialization/deserialization errors
    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),

    /// Permission denied for the requested operation
    #[error("permission denied: {0}")]
    PermissionDenied(String),

    /// Document is not registered with ACP
    #[error("document not registered: {0}")]
    DocumentNotRegistered(String),

    /// Document is already registered with ACP
    #[error("document already registered: {0}")]
    DocumentAlreadyRegistered(String),

    /// Invalid relation name
    #[error("invalid relation: {0}")]
    InvalidRelation(String),

    /// The backend cannot represent the requested subject (e.g. a cross-object
    /// or userset edge on the Local backend, which stores bare DIDs).
    #[error("unsupported subject for this backend: {0}")]
    UnsupportedSubject(String),

    /// The backend cannot evaluate named document permissions.
    #[error("named document permission checks are unsupported by this backend")]
    UnsupportedNamedPermission,

    /// The backend moves no object to another owner.
    #[error("transferring an object's ownership is unsupported by this backend")]
    UnsupportedTransfer,

    /// A document's ownership cannot move: the log has no operation for it.
    #[error("transferring the ownership of document {doc_id} is not supported: its owner is the author of its create in the relationship log of policy {policy_id}, which has no operation that moves ownership")]
    OwnerTransferRefused { doc_id: String, policy_id: String },

    /// The document ACP was asked outside a transaction of the node's own
    /// store, where no view of a policy's relationship log can be read.
    #[error("document access needs the node's own store, where the view of each policy's relationship log is kept")]
    NoLogView,

    /// A document of a policy's relationship log is bound to its creator.
    #[error("document {0} is bound to its creator: its ownership cannot be given to another")]
    BoundToCreator(String),

    /// The backend cannot list a document's relationships.
    #[error("listing document relationships is unsupported by this backend")]
    UnsupportedRelationshipListing,

    /// The backend cannot decide a relationship change apart from making it.
    #[error("deciding a relationship change without making it is unsupported by this backend")]
    UnsupportedRelationshipDecision,

    /// The provider refused to register a document because its creator may
    /// not create it in its collection (the policy resource's
    /// `collection.create`). Final: sending the registration again cannot
    /// change the answer for the same relationships.
    #[error("not authorized to create document {doc_id} in its collection: {reason}")]
    CreateNotAuthorized { doc_id: String, reason: String },

    /// A create in a collection whose policy gates creates was made without
    /// an identity.
    #[error("not authorized to create a document in collection {collection} without an identity: its policy restricts who may create documents")]
    AnonymousCreate { collection: String },

    /// Not the owner of the document (UNAUTHORIZED)
    #[error("UNAUTHORIZED: not document owner, cannot {operation}")]
    NotOwner { operation: String },

    /// Actor is not a manager of the relation
    #[error("cannot {operation}: actor is not a manager of relation")]
    NotManager { operation: String },

    /// Invalid policy configuration
    #[error("invalid policy: {0}")]
    InvalidPolicy(String),

    /// The document policy language refuses a policy text
    /// ([`crate::policy_text`]).
    #[error(transparent)]
    PolicyText(#[from] Box<crate::policy_text::PolicyRefusal>),

    /// acp.rs's evaluator found no answer to a document check
    /// ([`crate::acp_view`]): a limit, or a view it cannot read.
    #[error("document access check: {0}")]
    Evaluation(#[from] acp_rs::eval::EvalError<std::convert::Infallible>),

    /// Enabling NAC that is temporarily disabled: only an authorized
    /// re-enable turns it back on.
    #[error("node acp is temporarily disabled; re-enable it instead")]
    NacTemporarilyDisabled,

    /// Storage operation failed (generic)
    #[error("storage error: {0}")]
    Storage(String),

    /// Storage read operation failed
    #[error("storage read error: {operation} - {details}")]
    StorageRead { operation: String, details: String },

    /// Storage write operation failed
    #[error("storage write error: {operation} - {details}")]
    StorageWrite { operation: String, details: String },

    /// Storage transaction failed
    #[error("storage transaction error: {operation} - {details}")]
    StorageTransaction { operation: String, details: String },

    /// Storage iteration failed
    #[error("storage iteration error: {operation} - {details}")]
    StorageIteration { operation: String, details: String },

    /// Serialization/deserialization error
    #[error("serialization error: {0}")]
    Serialization(String),

    /// Policy not found
    #[error("policy not found: {0}")]
    PolicyNotFound(String),

    /// Relation not found in policy
    #[error("relation not found: {relation} in resource {resource}")]
    RelationNotFound { resource: String, relation: String },

    /// Cycle detected in permission evaluation
    #[error("cycle detected in permission evaluation: {0}")]
    CycleDetected(String),

    /// Invalid expression
    #[error("invalid expression: {0}")]
    InvalidExpression(String),

    /// Resource not found in policy
    #[error("resource not found: {0}")]
    ResourceNotFound(String),

    /// Invalid EntitySet subject reference
    #[error(
        "invalid EntitySet reference: resource '{resource}' relation '{relation}' does not exist in policy"
    )]
    InvalidEntitySetReference { resource: String, relation: String },

    /// Subject restriction violation
    #[error("subject restriction violated: {message}")]
    SubjectRestrictionViolation { message: String },

    /// DPI compliance violation: missing owner relation
    #[error("DPI violation: resource '{resource}' must have an 'owner' relation")]
    DpiMissingOwner { resource: String },

    /// DPI compliance violation: expression doesn't include owner access
    #[error(
        "DPI violation: permission '{relation}' on resource '{resource}' must include 'owner' in its expression"
    )]
    DpiExpressionMissingOwner { resource: String, relation: String },

    /// DPI compliance violation: disallowed operation
    #[error(
        "DPI violation: resource '{resource}' relation '{relation}' uses disallowed operation '{operation}'"
    )]
    DpiDisallowedOperation {
        resource: String,
        relation: String,
        operation: String,
    },
}

impl From<zanzibar::error::Error> for Error {
    fn from(e: zanzibar::error::Error) -> Self {
        match e {
            zanzibar::error::Error::PolicyNotFound(s) => Error::PolicyNotFound(s),
            zanzibar::error::Error::PolicyAlreadyExists(s) => Error::PolicyAlreadyExists(s),
            zanzibar::error::Error::RelationNotFound { resource, relation } => {
                Error::RelationNotFound { resource, relation }
            }
            zanzibar::error::Error::ResourceNotFound(s) => Error::ResourceNotFound(s),
            zanzibar::error::Error::InvalidExpression(s) => Error::InvalidExpression(s),
            zanzibar::error::Error::InvalidPolicy(s) => Error::InvalidPolicy(s),
            zanzibar::error::Error::Serialization(s) => Error::Serialization(s),
            // A lost commit stays a lost commit on the way up, so the caller's
            // retrying write path can run the attempt again rather than
            // treat it as a store failure.
            zanzibar::error::Error::TransactionConflict(s) => {
                Error::Scope(zanzibar::error::Error::TransactionConflict(s))
            }
            zanzibar::error::Error::InvalidDid(s) => Error::Storage(format!("invalid DID: {}", s)),
            zanzibar::error::Error::InvalidEntitySetReference { resource, relation } => {
                Error::InvalidEntitySetReference { resource, relation }
            }
            zanzibar::error::Error::SubjectRestrictionViolation { message } => {
                Error::SubjectRestrictionViolation { message }
            }
            zanzibar::error::Error::DpiMissingOwner { resource } => {
                Error::DpiMissingOwner { resource }
            }
            zanzibar::error::Error::DpiExpressionMissingOwner { resource, relation } => {
                Error::DpiExpressionMissingOwner { resource, relation }
            }
            zanzibar::error::Error::DpiDisallowedOperation {
                resource,
                relation,
                operation,
            } => Error::DpiDisallowedOperation {
                resource,
                relation,
                operation,
            },
            zanzibar::error::Error::InvalidRelationshipField { field, reason } => Error::Storage(
                format!("invalid relationship field '{}': {}", field, reason),
            ),
            _ => Error::Storage(e.to_string()),
        }
    }
}

impl Error {
    /// Whether this scope lost its commit to another transaction.
    pub fn is_conflict(&self) -> bool {
        matches!(self, Self::Scope(source) if source.is_conflict())
    }

    /// Create a storage read error with context.
    pub fn storage_read(operation: impl Into<String>, err: impl std::fmt::Display) -> Self {
        Self::StorageRead {
            operation: operation.into(),
            details: err.to_string(),
        }
    }

    /// Create a storage write error with context.
    pub fn storage_write(operation: impl Into<String>, err: impl std::fmt::Display) -> Self {
        Self::StorageWrite {
            operation: operation.into(),
            details: err.to_string(),
        }
    }

    /// Create a storage transaction error with context.
    pub fn storage_txn(operation: impl Into<String>, err: impl std::fmt::Display) -> Self {
        Self::StorageTransaction {
            operation: operation.into(),
            details: err.to_string(),
        }
    }

    /// Create a storage iteration error with context.
    pub fn storage_iter(operation: impl Into<String>, err: impl std::fmt::Display) -> Self {
        Self::StorageIteration {
            operation: operation.into(),
            details: err.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Error;

    #[test]
    fn scope_wrapper_preserves_conflict_classification_and_text() {
        let error = Error::Scope(zanzibar::Error::TransactionConflict("race".into()));
        assert!(error.is_conflict());
        assert_eq!(error.to_string(), "transaction conflict: race");
        assert!(!Error::Scope(zanzibar::Error::InvalidPolicy("invalid".into())).is_conflict());
        assert!(!Error::InvalidPolicy("invalid".into()).is_conflict());
    }

    #[test]
    fn a_zanzibar_conflict_stays_a_conflict_on_the_way_up() {
        let error: Error = zanzibar::Error::TransactionConflict("lost".into()).into();
        assert!(error.is_conflict(), "{error:?}");
        assert_eq!(error.to_string(), "transaction conflict: lost");
    }

    #[test]
    fn json_errors_preserve_their_type() {
        let err = serde_json::from_str::<serde_json::Value>("{").unwrap_err();
        let error: Error = err.into();
        assert!(matches!(error, Error::Json(_)));
        assert!(error.to_string().starts_with("serialization error: "));
    }
}
