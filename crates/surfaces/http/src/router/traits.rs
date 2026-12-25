//! Operation traits and supporting types for the HTTP router.

/// Re-export NAC types from the acp crate for convenience.
pub use acp::nac::{NacStatus, NodePermission};
/// The purge operations the node API serves, shared with the P2P RPC.
pub use db::client::serve::{PurgeOperations, PurgeRefusal};

/// Trait for Node Access Control (NAC) operations.
///
/// NAC provides node-level access control using the Zanzibar permission model.
/// When enabled, node operations require authentication and authorization.
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
pub trait NodeAcpOperations: defra_core::thread_bounds::MaybeSendSync {
    /// Check if an identity has a specific node permission.
    ///
    /// Returns `true` if:
    /// - NAC is not enabled (all operations allowed)
    /// - The identity has the required permission
    async fn check_permission(
        &self,
        identity: &identity::Did,
        permission: NodePermission,
    ) -> crate::Result<bool>;

    /// Get the current NAC status.
    async fn get_status(&self) -> NacStatus;

    /// Enable NAC with the given owner identity.
    ///
    /// Initializes NAC and sets the owner. Can only be called when NAC
    /// is not already configured.
    async fn enable(&self, owner: &identity::Did) -> crate::Result<()>;
}

/// Collection lookups the event stream needs.
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
pub trait CollectionLookup: defra_core::thread_bounds::MaybeSendSync {
    /// Find the active collection `name` names.
    ///
    /// A GraphQL subscription resolves its root collection's name to its stable
    /// collection ID once, when the stream opens, so an update from another
    /// collection costs it no query.
    async fn find_collection_by_name(
        &self,
        name: &str,
    ) -> crate::Result<Option<schema::CollectionVersion>>;

    /// Find a collection by its collection ID.
    async fn find_collection_by_id(
        &self,
        collection_id: &str,
    ) -> crate::Result<Option<schema::CollectionVersion>>;

    /// Get a collection by version ID, searching both cache and storage.
    async fn get_collection_by_version_id(
        &self,
        version_id: &str,
    ) -> crate::Result<Option<schema::CollectionVersion>>;
}
