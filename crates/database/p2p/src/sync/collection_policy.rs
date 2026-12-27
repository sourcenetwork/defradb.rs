//! Collection visibility policy shared by sync admission and serving paths.

use std::sync::Arc;

use async_trait::async_trait;

use crate::error::Result;

/// Answers whether a collection may cross the network boundary.
///
/// The sync layer does not own collection definitions, so the database
/// installs this policy at construction. A missing policy preserves the
/// network-only coordinator's previous behavior.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait CollectionReplicationPolicy: defra_core::thread_bounds::MaybeSendSync {
    /// Whether the collection identified by `collection_id` is local-only,
    /// active or not. An error means the policy could not tell.
    async fn is_local_collection(&self, collection_id: &str) -> Result<bool>;

    /// Whether the collection version identified by `version_id` is local-only.
    async fn is_local_collection_version(&self, version_id: &str) -> Result<bool>;
}

/// Policy shared by every sync path in one coordinator.
pub type SharedCollectionReplicationPolicy = Arc<dyn CollectionReplicationPolicy>;
