//! Searchable Encryption (SE) Coordinator
//!
//! This module provides searchable encryption support for DefraDB. It enables
//! equality queries on encrypted fields without revealing the actual values
//! to remote storage nodes.
//!
//! # Architecture
//!
//! The SE system uses a producer-consumer model:
//!
//! - **Producer** (document creator): Generates artifacts when documents are
//!   created/updated, pushes them to replicators, does NOT store locally.
//!
//! - **Consumer** (replicator): Receives and stores artifacts, responds to
//!   search queries from producers.
//!
//! # Artifact Flow
//!
//! 1. Document created/updated
//! 2. Producer generates search tags for encrypted-indexed fields
//! 3. Artifacts pushed to replicator nodes via P2P
//! 4. At query time, producer regenerates tag and queries replicators
//! 5. Replicators return matching document IDs
//!
//! # Go Compatibility
//!
//! This implementation matches Go DefraDB's `internal/se/` package.

use async_trait::async_trait;

pub mod artifact_gen;
pub mod coordinator;
pub mod receiver;
#[cfg(feature = "p2p")]
pub mod serve;
pub mod storage;
pub mod validate;

/// Regenerates and re-pushes searchable-encryption artifacts for a document.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait SeArtifactRepusher: defra_core::thread_bounds::MaybeSendSync {
    /// Regenerate SE artifacts for `doc_id` in `collection_id` and push them to
    /// the collection's replicators. A no-op when the collection has no encrypted
    /// indexes, no SE key is provisioned, or the document is absent.
    async fn regenerate_and_push_se_artifacts(&self, collection_id: &str, doc_id: &str);
}

#[allow(unused_imports)]
pub use artifact_gen::{generate_doc_artifacts, generate_field_artifact};
#[allow(unused_imports)]
pub use coordinator::{FieldValueQuery, SECoordinator};
#[allow(unused_imports)]
pub use receiver::{deserialize_artifacts, receive_and_store};
#[allow(unused_imports)]
pub use storage::{fetch_doc_ids, store_artifacts, FieldQuery};
#[allow(unused_imports)]
pub use validate::validate_artifact;
