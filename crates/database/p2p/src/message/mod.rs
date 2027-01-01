//! Wire message types for DefraDB P2P protocol.
//!
//! Messages are CBOR encoded for wire compatibility with the Go implementation.
//! CBOR byte strings (major type 2) require serde_bytes annotations for `Vec<u8>`.
//!
//! # CBOR Serialization Guide
//!
//! Go's fxamacker/cbor has specific behaviors for `[]byte` that Rust must match:
//!
//! | Rust Type | Go Equivalent | Serializer | When to Use |
//! |-----------|---------------|------------|-------------|
//! | `Vec<u8>` | `[]byte` (non-nil) | `serde_bytes` | Required bytes field |
//! | `Option<Vec<u8>>` | `[]byte` (nullable) | `optional_bytes` | Optional signature field |
//! | `Vec<u8>` (may be empty) | `[]byte` (nil=null) | `nullable_bytes` | Public key (empty→CBOR null) |
//!
//! ## `serde_bytes`
//! Standard CBOR byte string encoding. Use for `Vec<u8>` fields that always contain data.
//! Example: CID bytes, block data.
//!
//! ## `optional_bytes`
//! Handles `Option<Vec<u8>>` where `None` → CBOR null, `Some(bytes)` → CBOR byte string.
//! Use for fields that are conditionally present (e.g., signature before signing).
//!
//! ## `nullable_bytes`
//! Handles `Vec<u8>` where empty `Vec` → CBOR null (matching Go's `nil []byte`).
//! Use for fields like pubkey where Go sends CBOR null for unset values.
//! WARNING: On round-trip, empty bytes become CBOR null which becomes empty bytes.

mod bounded;
mod branchable;
mod car;
mod cbor;
mod docsync;
mod identity;
mod manage;
mod metadata;
mod prolly;
pub mod pubsub;
mod pushlog;
mod se;
mod signed;
mod traits;
mod view;
mod view_group;
mod view_push;

// Re-export all public types
pub use branchable::{BranchableSyncReply, BranchableSyncRequest};
pub use car::{CarFetchRequest, HeldCids};
pub use docsync::{DocSyncItem, DocSyncReply, DocSyncRequest, MAX_DOC_IDS};
pub use identity::{IdentityRequest, IdentityResponse, IDENTITY_UNCONFIGURED_ERROR};
pub use manage::{
    ManageDocRef, ManageMutateOp, ManageQueryOp, ManageQueryReply, ManageQueryRequest,
    ManageQueryResult, ManageReply, ManageRequest,
};
pub use metadata::MetaData;
pub use prolly::{
    ProllyNodeReply, ProllyNodeRequest, ProllyRootAnswer, ProllyRootRequest, MAX_PULL_ENTRIES,
};
pub use pushlog::{PushLogBroadcast, PushLogGossipPayloadEncoding, PushLogReply, PushLogRequest};
pub use se::{
    PushSEArtifactsReply, PushSEArtifactsRequest, QuerySEArtifactsReply, QuerySEArtifactsRequest,
    SEArtifact, SEFieldQuery,
};
pub use signed::{decode_signed, encode_signed, signing_bytes, SignedMessage};
pub use traits::Message;
pub use view::{ViewPullAnswer, ViewPullRequest, ViewRef, ViewServed};
pub use view_group::{ViewGroupPage, ViewGroupReply, ViewGroupRequest};
pub use view_push::{view_topic, ViewPush, ViewPushReply, MAX_VIEW_ITEMS, VIEW_PUSH_INLINE_BUDGET};

// Re-export CBOR helpers for use by other modules that need wire compatibility
pub use cbor::{nullable_bytes, optional_bytes, vec_of_bytes};
