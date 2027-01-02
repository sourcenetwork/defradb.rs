//! Schema error types

use thiserror::Error;

/// Result type alias for schema operations
pub type Result<T> = std::result::Result<T, SchemaError>;

/// Schema-specific errors
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum SchemaError {
    #[error(transparent)]
    ChunkSettings(Box<crate::ChunkSettingsError>),

    #[error("{0}")]
    DefinitionValidation(String),

    #[error(transparent)]
    JsonValue(serde_json::Error),

    #[error("duplicate field. Name: {0}")]
    DuplicateFieldName(String),

    #[error("CRDT type {crdt_type} can't be assigned to field kind {field_kind}")]
    InvalidCrdtForKind {
        crdt_type: String,
        field_kind: String,
    },

    #[error("invalid function field {field_name}: {reason}")]
    InvalidFunctionField { field_name: String, reason: String },

    #[error("invalid CRDT name {name:?}: {reason}")]
    InvalidCrdtName { name: String, reason: &'static str },

    #[error("invalid relation: field {field_name} references unknown collection {collection_id}")]
    InvalidRelation {
        field_name: String,
        collection_id: String,
    },

    #[error("relation primary conflict: exactly one side of relation {relation_name} must be marked primary")]
    RelationPrimaryConflict { relation_name: String },

    #[error(
        "relational id field of invalid kind. Field: {field_name}, Expected: ID, Actual: {actual}"
    )]
    InvalidRelationIdFieldKind { field_name: String, actual: String },

    #[error("duplicate collection name: {0}")]
    DuplicateCollectionName(String),

    #[error("collection not found: {0}")]
    CollectionNotFound(String),

    #[error("invalid field ID: {0}")]
    InvalidFieldId(String),

    #[error("serialization error: {0}")]
    Serialization(String),

    #[error("missing required field: {0}")]
    MissingRequiredField(String),

    #[error("CID generation failed: {0}")]
    CidGeneration(String),

    #[error("duplicate field ID: {0}")]
    DuplicateFieldId(String),

    #[error("internal error: {0}")]
    InternalError(String),

    #[error("invalid policy: {0}")]
    InvalidPolicy(String),

    #[error("one-to-one relation must have a unique index. Object: {object}, Field: {field}")]
    OneToOneRequiresUniqueIndex { object: String, field: String },

    #[error("index with name already exists. Name: {0}")]
    DuplicateIndexName(String),

    #[error("encrypted index on non-existent field. Field: {0}")]
    EncryptedIndexUnknownField(String),

    #[error("encrypted index already exists on this field. Field: {0}")]
    EncryptedIndexAlreadyExists(String),

    #[error("invalid downsample configuration: {0}")]
    InvalidDownsample(String),

    #[error("invalid retention configuration: {0}")]
    InvalidRetention(String),

    #[error("invalid @dagless collection: {0}")]
    InvalidDagless(String),

    #[error(
        "collection {collection} is @dagless: it keeps no commit history, which {operation} needs"
    )]
    NoHistory {
        collection: String,
        operation: &'static str,
    },

    #[error("non-materialized collections are not supported. Collection: {0}")]
    NonMaterializedCollection(String),

    #[error("invalid immutable field {field_name}: {reason}")]
    InvalidImmutableField { field_name: String, reason: String },

    #[error("invalid @policy(relation:) on field {field_name}: {reason}")]
    InvalidPolicyRelation { field_name: String, reason: String },

    #[error("field name {0} is reserved")]
    ReservedFieldName(String),

    #[error(transparent)]
    PieceSettings(Box<crate::PieceSettingsError>),
}

impl From<serde_json::Error> for SchemaError {
    fn from(err: serde_json::Error) -> Self {
        SchemaError::Serialization(err.to_string())
    }
}

impl From<String> for SchemaError {
    fn from(message: String) -> Self {
        Self::DefinitionValidation(message)
    }
}

impl From<crate::PieceSettingsError> for SchemaError {
    fn from(cause: crate::PieceSettingsError) -> Self {
        Self::PieceSettings(Box::new(cause))
    }
}

impl From<crate::ChunkSettingsError> for SchemaError {
    fn from(cause: crate::ChunkSettingsError) -> Self {
        Self::ChunkSettings(Box::new(cause))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_error_display() {
        let err = SchemaError::DuplicateFieldName("name".into());
        assert_eq!(err.to_string(), "duplicate field. Name: name");
    }

    #[test]
    fn test_invalid_crdt_error() {
        let err = SchemaError::InvalidCrdtForKind {
            crdt_type: "pncounter".into(),
            field_kind: "String".into(),
        };
        assert_eq!(
            err.to_string(),
            "CRDT type pncounter can't be assigned to field kind String"
        );
    }
}
