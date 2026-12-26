//! Operation traits and supporting types for the HTTP router.

/// Re-export NAC types from the acp crate for convenience.
pub use acp::nac::{NacStatus, NodePermission};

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

/// The node's answer to `POST /purge`: it records the request and returns
/// at once; the embedding application wipes the store and restarts the node
/// once the node has stopped serving, outside the request.
pub trait PurgeOperations: defra_core::thread_bounds::MaybeSendSync {
    /// Asks for one purge. A repeat while one is pending is accepted and
    /// changes nothing.
    #[cfg_attr(
        all(dylint_lib = "defra_code_shape", not(test)),
        expect(
            crate_result,
            reason = "a refusal the purge route turns into its response"
        )
    )]
    fn request_purge(&self) -> Result<(), PurgeRefusal>;

    /// Whether the node runs in development mode, which a purge needs
    /// however it is asked for: the route asks the node's own option, and
    /// reads no setting of its own.
    fn development(&self) -> bool;
}

/// Why a node refused a purge, before anything stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PurgeRefusal {
    /// The node is not in development mode (403), Go's text.
    #[error("operation not permitted whilst development mode is disabled. Operation: Purge")]
    DevelopmentMode,
    /// The node has no purge handler to wipe and restart it (501).
    #[error(
        "purge needs the embedding application to wipe the store and restart the node: \
         register a purge handler (NodeBuilder::with_purge_handler)"
    )]
    NoHandler,
}
