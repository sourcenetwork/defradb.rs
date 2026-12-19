//! Document error types

use thiserror::Error;

/// Document result type
pub type Result<T> = std::result::Result<T, Error>;

/// Document errors
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum Error {
    #[error("malformed document ID")]
    MalformedDocID,

    #[error("invalid document ID version: {0}")]
    InvalidDocIDVersion(u16),

    #[error("field not found: {0}")]
    FieldNotFound(String),

    #[error("the given field does not exist. Name: {0}")]
    FieldNotExist(String),

    #[error("cannot set relation from secondary side. Name: {0}")]
    CannotSetRelationFromSecondarySide(String),

    #[error("field name cannot be empty")]
    EmptyFieldName,

    #[error("type mismatch: expected {expected}, got {actual}")]
    TypeMismatch { expected: String, actual: String },

    #[error("invalid field value for field '{field}': {message}")]
    InvalidFieldValue { field: String, message: String },

    #[error("document is missing required field: {0}")]
    MissingRequiredField(String),

    #[error("JSON parse error: {0}")]
    JsonParse(#[from] serde_json::Error),

    #[error("JSON number out of range: {0}")]
    JsonNumberOutOfRange(String),

    /// A value nests more containers than the JSON CRDT admits.
    #[error("JSON value nests {depth} containers; maximum is {limit}")]
    JsonDepthTooDeep { depth: usize, limit: usize },

    /// An existing field cannot be expanded for a read or partial edit.
    #[error(
        "stored JSON exceeds {} containers; replace the whole field",
        defra_core::json_crdt::MAX_JSON_PATH_DEPTH
    )]
    StoredJsonTooDeep,

    #[error("cannot create field `{0}` from a prepared operand")]
    PreparedOperandOnCreate(String),

    /// A NaN or an infinity, which JSON cannot carry; Go's `encoding/json`
    /// text, its value as Go's `strconv` writes it.
    #[error("json: unsupported value: {0}")]
    NonFiniteFloat(String),

    #[error("CBOR encode error: {0}")]
    CborEncode(String),

    #[error("CBOR decode error: {0}")]
    CborDecode(String),

    /// A Blob whose bytes are not the value its `{hash, size}` names, or whose
    /// map is no Blob's: what a peer's block can claim.
    #[error("blob value: {0}")]
    Blob(#[from] defra_core::BlobValueError),

    #[error("incompatible CRDT type {crdt_type:?} for value type {value_type}")]
    IncompatibleCrdtType {
        crdt_type: schema::CType,
        value_type: String,
    },

    #[error("CID error: {0}")]
    Cid(#[from] cid::Error),

    #[error("multibase decode error: {0}")]
    MultibaseDecode(#[from] multibase::Error),

    #[error("UUID parse error: {0}")]
    UuidParse(#[from] uuid::Error),

    #[error("schema error: {0}")]
    Schema(#[from] schema::SchemaError),

    #[error("{0}")]
    CoreDocID(#[from] defra_core::Error),
}
