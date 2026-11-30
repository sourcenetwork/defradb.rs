//! Collection visibility policy shared by sync admission and serving paths.

use std::sync::Arc;

/// Answers whether a collection may cross the network boundary.
///
/// The sync layer does not own collection definitions, so the database
/// installs this policy at construction. A missing policy preserves the
/// network-only coordinator's previous behavior.
pub trait CollectionReplicationPolicy: defra_core::thread_bounds::MaybeSendSync {
    /// Whether the collection identified by `collection_id` is local-only.
    fn is_local_collection(&self, collection_id: &str) -> bool;

    /// Whether the collection version identified by `version_id` is local-only.
    fn is_local_collection_version(&self, _version_id: &str) -> bool {
        false
    }
}

/// Policy shared by every sync path in one coordinator.
pub type SharedCollectionReplicationPolicy = Arc<dyn CollectionReplicationPolicy>;
