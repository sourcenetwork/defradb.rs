/// Why adding collections was refused. Each variant's text is the underlying
/// message, including any context Go adds for the caller.
#[derive(Debug, thiserror::Error)]
pub enum AddCollectionError {
    /// The caller may not do this on the node.
    #[error("{0}")]
    NotAuthorized(String),
    /// The caller's acting identity is malformed.
    #[error("{0}")]
    InvalidIdentity(String),
    /// The SDL did not parse.
    #[error("{0}")]
    Parse(String),
    /// The SDL declares a field type that is refused.
    #[error(transparent)]
    UnsupportedFieldType(query::sdl_parse::FieldTypeRefusals),
    /// The SDL parsed but the schema it defines is not valid.
    #[error("schema error: {0}")]
    Validation(#[source] schema::SchemaError),
    /// A relation binding does not satisfy the schema's policy constraints.
    #[error("{0}")]
    PolicyBinding(#[source] schema::SchemaError),
    /// A `@policy` directive names a policy or resource that cannot be used.
    #[error("{0}")]
    Policy(String),
    /// A collection of this name exists with another definition, and the
    /// caller asked to keep only a same one.
    #[error("collection already exists with a different definition. Name: {0}")]
    DefinitionDiffers(String),
    /// The stored collections of the SDL changed each time it was prepared
    /// against them.
    #[error("the stored collections kept changing while these were added: transaction conflict. Please retry")]
    KeptChanging,
    /// The collections could not be created.
    #[error("{0}")]
    Create(String),
    /// The node's own storage failed while serving the request.
    #[error("{0}")]
    Storage(String),
    /// A join of an existing collection was refused
    /// (`defra.acp.branchable.join_existing`).
    #[error(transparent)]
    Join(super::JoinCollectionError),
    /// Node access control could not decide or record in the transaction that
    /// creates the collections, so nothing was created. The typed cause is
    /// kept, as the explicit-transaction add keeps it; its text is unchanged.
    #[error(transparent)]
    Nac(crate::nac::error::Error),
}

impl AddCollectionError {
    /// The stable code a client classifies this refusal by, when it has one.
    pub fn code(&self) -> Option<&'static str> {
        match self {
            Self::UnsupportedFieldType(refusals) => Some(refusals.code()),
            _ => None,
        }
    }

    /// The answer an add gives for `error`: a refusal keeps its own variant,
    /// node access control keeps its typed cause, and anything else is the
    /// creating transaction's failure in text.
    pub(crate) fn wrapping(error: crate::Error) -> Self {
        match error {
            crate::Error::AddCollection(refused) => refused,
            crate::Error::Nac(source) => Self::Nac(source),
            other => Self::Create(other.to_string()),
        }
    }
}
