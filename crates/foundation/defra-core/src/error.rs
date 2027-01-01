//! Error types for DefraDB

use std::{collections::TryReserveError, convert::Infallible};

use thiserror::Error;

/// Result type alias using DefraDB's Error type
pub type Result<T> = std::result::Result<T, Error>;

/// Main error type for DefraDB operations
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    SignFailure(#[from] crate::signing::SignFailure),
    #[error(transparent)]
    DocIdFormat(#[from] crate::doc_id::DocIdFormatError),

    #[error(transparent)]
    Cbor(#[from] crate::cbor::Error),

    #[error(transparent)]
    ViewBlock(Box<crate::view_block::ViewBlockError>),

    #[error(transparent)]
    IdentityConflict(#[from] crate::signing::IdentityConflict),

    #[error("{0}")]
    RemoteSigning(String),

    /// A `Range` header no byte range can be read from, as received.
    #[error("invalid range header: {0}")]
    RangeHeader(String),

    #[error("encode remote signature input: {0}")]
    RemoteSignatureEncode(#[source] serde_json::Error),

    #[error("decode remote signature input: {0}")]
    RemoteSignatureDecode(#[source] serde_json::Error),

    #[error("encode {kind}: {source}")]
    LensBlockEncode {
        kind: &'static str,
        #[source]
        source: serde_ipld_dagcbor::EncodeError<TryReserveError>,
    },

    #[error("multihash: {0}")]
    LensBlockHash(#[from] multihash::Error),

    /// Standard IO errors
    #[error("storage error: {0}")]
    Io(#[from] std::io::Error),

    /// Storage-related errors
    #[error("storage error: {0}")]
    Storage(String),

    /// JSON serialization/deserialization errors
    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),

    /// A JSON operation builds more nested containers than the JSON CRDT
    /// admits.
    #[error("JSON value nests {depth} containers; maximum is {limit}")]
    JsonPathTooDeep { depth: usize, limit: usize },

    /// DAG-CBOR encoding errors
    #[error("serialization error: {0}")]
    DagCborEncode(#[from] serde_ipld_dagcbor::EncodeError<TryReserveError>),

    /// DAG-CBOR decoding errors
    #[error("serialization error: {0}")]
    DagCborDecode(#[from] serde_ipld_dagcbor::DecodeError<Infallible>),

    /// Serialization/deserialization errors
    #[error("serialization error: {0}")]
    Serialization(String),

    /// Schema validation errors
    #[error("schema error: {0}")]
    Schema(String),

    /// Document not found
    #[error("document not found: {0}")]
    DocumentNotFound(String),

    /// Collection not found
    #[error("collection not found: {0}")]
    CollectionNotFound(String),

    /// Invalid document ID
    #[error("invalid document ID: {0}")]
    InvalidDocumentId(String),

    /// Invalid CID
    #[error("invalid CID: {0}")]
    InvalidCID(String),

    /// CID parsing/decoding errors
    #[error("invalid CID: {0}")]
    Cid(#[from] cid::Error),

    /// A Blob whose bytes are not the value its `{hash, size}` names, or whose
    /// map is no Blob's: what a peer's block can claim.
    #[error("blob value: {0}")]
    Blob(#[from] crate::blob::BlobValueError),

    /// CRDT merge errors
    #[error("merge error: {0}")]
    MergeError(String),

    /// Block-related errors
    #[error("block error: {0}")]
    BlockError(String),

    /// IPLD conversion/traversal errors
    #[error("ipld error: {0}")]
    IpldError(String),

    /// Network/P2P errors
    #[error("network error: {0}")]
    Network(String),

    /// Cryptographic errors
    #[error("crypto error: {0}")]
    Crypto(String),

    /// Query parsing or execution errors
    #[error("query error: {0}")]
    Query(String),

    /// Transaction errors
    #[error("transaction error: {0}")]
    Transaction(String),

    /// Access control errors
    #[error("access denied: {0}")]
    AccessDenied(String),

    /// Generic errors
    #[error("{0}")]
    Other(String),
}

impl From<crate::view_block::ViewBlockError> for Error {
    fn from(error: crate::view_block::ViewBlockError) -> Self {
        Self::ViewBlock(Box::new(error))
    }
}

#[cfg(test)]
mod tests {
    use super::Error;

    #[test]
    fn io_errors_preserve_their_type() {
        let err = std::io::Error::other("boom");
        let error: Error = err.into();
        assert!(matches!(error, Error::Io(_)));
        assert_eq!(error.to_string(), "storage error: boom");
    }

    #[test]
    fn json_errors_preserve_their_type() {
        let err = serde_json::from_str::<serde_json::Value>("{").unwrap_err();
        let error: Error = err.into();
        assert!(matches!(error, Error::Json(_)));
        assert!(error.to_string().starts_with("serialization error: "));
    }

    #[test]
    fn cid_errors_preserve_stable_display_message() {
        let err = cid::Cid::try_from("not-a-cid").unwrap_err();
        let error: Error = err.into();
        assert!(matches!(error, Error::Cid(_)));
        assert!(error.to_string().starts_with("invalid CID: "));
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn public_error_can_cross_the_input_service_boundary() {
    fn require_send_sync<Value>()
    where
        Value: Send + Sync,
    {
    }
    require_send_sync::<Error>();
}
