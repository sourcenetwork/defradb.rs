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
    /// The collections could not be created.
    #[error("{0}")]
    Create(String),
    /// The node's own storage failed while serving the request.
    #[error("{0}")]
    Storage(String),
}

impl AddCollectionError {
    /// The stable code a client classifies this refusal by, when it has one.
    pub fn code(&self) -> Option<&'static str> {
        match self {
            Self::UnsupportedFieldType(refusals) => Some(refusals.code()),
            _ => None,
        }
    }
}
