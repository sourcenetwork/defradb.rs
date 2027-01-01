//! Core types and traits for DefraDB
//!
//! This crate defines the fundamental types, traits, and interfaces
//! used throughout the DefraDB ecosystem.

pub mod action;
#[cfg(any(test, feature = "ambient"))]
pub mod ambient;
pub mod batch_signing;
pub mod blob;
pub mod blob_range;
pub mod block;
pub mod block_delta;
mod block_encode;
pub mod block_signature;
pub mod cbor;
pub mod cid_encoding;
pub mod collection;
pub mod commit_outcome;
/// The acting identity tests set the old way (see [`ambient`]).
#[cfg(any(test, feature = "ambient"))]
pub mod current_identity;
/// The DAC bypass flag tests set the old way (see [`ambient`]).
#[cfg(any(test, feature = "ambient"))]
pub mod dac_bypass {
    pub use crate::ambient::{get_dac_bypass, set_dac_bypass};
}
pub mod doc_id;
pub mod encryption;
pub mod error;
pub mod ipld;
pub mod json_crdt;
pub mod lens_argument;
pub mod lens_block;
pub mod merge;
pub mod request_context;
pub mod signing;
pub mod signing_mode;
pub mod store_backend;
pub mod text_op;
pub mod thread_bounds;
pub mod txn_id;
pub mod types;
pub mod vector;
pub mod view_block;
#[cfg(any(test, all(target_arch = "wasm32", feature = "ambient")))]
pub mod wasm_task_local;

pub use action::{Action, ActionExecution, ActionStatus};
pub use blob::{
    BlobBody, BlobValue, BlobValueError, KeyId, PieceKey, SealRef, SealRefError, SealedPieces,
};
pub use block::{
    is_default_cutter, is_default_splitter_version, Block, ChunkOfDelta, ChunkedFieldDelta,
    CollectionDefinitionDeltaPayload, CollectionDeltaPayload, CollectionSetDeltaPayload,
    CompositeDeltaPayload, CounterDeltaPayload, CrdtDelta, CustomDeltaPayload, DAGLink,
    DocumentStatus, Encryption, FieldDefinitionDeltaPayload, ImmutableDeltaPayload,
    JsonDeltaPayload, LwwDeltaPayload, PieceSettingsDelta, Signature, SignatureHeader,
    SignatureType, TextDeltaPayload, VectorEmbeddingDelta, VectorIndexDimensionsDelta,
    DAG_CBOR_CODEC, DEFAULT_CUTTER, DEFAULT_SPLITTER_VERSION, IMMUTABLE_LINK_NAME, SHA2_256_CODE,
};
pub use collection::collection_short_id;
pub use commit_outcome::CommitOutcome;
pub use encryption::EncryptionKey;
pub use error::{Error, Result};
pub use ipld::{collect_block_links, extract_links, walk_ipld, IpldVisitor};
pub use lens_argument::{decode_lens_argument, encode_lens_argument};
pub use lens_block::{
    build_lens_ipld_blocks, is_lens_block, CidBlock, LensConfigBlock, LensKeyValue,
    LensModuleBlock, LensModuleParts, LensWasmBlock,
};
pub use pieces::{ListRoot, PieceHash, PieceList, ValueId};
pub use request_context::{RequestContext, SharedTransportSentinel, P2P_MANAGEMENT_REFUSED};
pub use signing::SigningKeyType;
pub use store_backend::{parse_store_backend, StoreBackend};
pub use text_op::{TextEdits, TextOp};
pub use txn_id::{TxnId, TxnIdParseError};

/// Version information for DefraDB
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_version() {
        assert!(!VERSION.is_empty());
    }
}
