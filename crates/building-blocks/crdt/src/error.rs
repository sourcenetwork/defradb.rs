//! Errors at the CRDT crate boundary.

use schema::{CType, CrdtName};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("value cannot be negative")]
    NegativeIncrement,
    #[error("Counter fields only support numeric increments, got: {0}")]
    NonNumericIncrement(String),
    #[error("{crdt} fields do not support {op}")]
    UnsupportedOp { crdt: CType, op: &'static str },
    #[error("{crdt} fields merge increments and cannot be set; use `increment`")]
    SetOnCounter { crdt: CType },
    #[error("{crdt} fields cannot hold {message}")]
    InvalidInput { crdt: CType, message: String },
    /// A set field's input or state that does not fit it, in a sentence of
    /// its own.
    #[error("{0}")]
    InvalidSetInput(String),
    /// A set field's stored state that conflicts with its declaration or the
    /// operation, which a later operation can make consistent.
    #[error("{0}")]
    InvalidSetState(String),
    /// A set operation whose element kind differs from the field declaration,
    /// which may be another schema version's declaration.
    #[error("{0}")]
    InvalidSetDeclaration(String),
    /// A set block whose operation bytes do not decode.
    #[error("cannot decode the data of field {field}: {message}")]
    InvalidSetBlock { field: String, message: String },
    #[error("unsupported counter field {0}")]
    UnsupportedKind(String),
    #[error("cannot decode the data of field {field}: {message}")]
    Decode { field: String, message: String },
    #[error("cannot encode block data: {0}")]
    Encode(String),
    #[error("a block of field {field} contradicts its own version: {message}")]
    Version { field: String, message: String },
    #[error("the history of field {field} cannot be replayed: {message}")]
    History { field: String, message: String },
    #[error(transparent)]
    Stored(#[from] document::Error),
    #[error("field '{field}' is declared {declared}, but its block is of type {block}")]
    MismatchedBlock {
        field: String,
        declared: CType,
        block: &'static str,
    },
    #[error("not a field block")]
    NotAFieldBlock,
    #[error(
        "'{crdt}' is a custom CRDT type this node does not have; register it with \
         NodeBuilder::with_crdt to write or merge its fields"
    )]
    Unregistered { crdt: CrdtName },
    #[error(transparent)]
    Registry(#[from] crate::field::RegistryError),
    #[error(transparent)]
    Core(#[from] defra_core::Error),
}

/// A result from a CRDT operation.
pub type Result<Value> = std::result::Result<Value, Error>;
