//! Operation traits and supporting types for the HTTP router.

/// The `bind_request` an operations trait provides: the handle that serves
/// one request (see `crate::request_scope`).
macro_rules! bind_request {
    ($operations:ident) => {
        /// This handle bound to the request `context` serves, for an
        /// implementation that reads it (the identity node access control
        /// checks, the creator of what it writes); `None` serves every request
        /// as it is.
        fn bind_request(
            &self,
            _context: &defra_core::RequestContext,
        ) -> Option<std::sync::Arc<dyn $operations>> {
            None
        }
    };
}

/// Trait for index operations.
///
/// Indexes improve query performance for specific fields. Creating unique
/// indexes also enforces uniqueness constraints on the indexed fields.
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
pub trait IndexOperations: defra_core::thread_bounds::MaybeSendSync {
    bind_request!(IndexOperations);

    /// Create an index on a collection. Returns the created index info.
    ///
    /// `name` of `None` auto-generates one. A `vector` or `fulltext` config
    /// selects that index kind. Both kinds cover one field and cannot be unique.
    /// Full-text indexes use the canonical name `__fulltext__:field`.
    /// When `build_in_background` is true, return after the index definition
    /// commits and let the backfill finish independently.
    #[allow(clippy::too_many_arguments)]
    async fn create_index(
        &self,
        collection: &str,
        fields: Vec<String>,
        name: Option<&str>,
        unique: bool,
        vector: Option<schema::VectorIndexDescription>,
        fulltext: Option<schema::FullTextIndexDescription>,
        build_in_background: bool,
    ) -> crate::Result<IndexInfo>;

    /// List indexes, optionally filtered by collection.
    ///
    /// If `collection` is `None`, returns indexes from all collections.
    async fn list_indexes(&self, collection: Option<&str>) -> crate::Result<Vec<IndexInfo>>;

    /// Delete an index by collection and name.
    async fn delete_index(&self, collection: &str, name: &str) -> crate::Result<()>;
}

/// Index information for HTTP responses.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct IndexInfo {
    #[serde(skip)]
    pub id: u32,
    pub name: String,
    pub collection: String,
    #[serde(skip)]
    pub collection_id: String,
    pub fields: Vec<IndexFieldInfo>,
    #[serde(default)]
    pub unique: bool,
    /// Kind-specific config, absent for an ordinary index.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<schema::IndexKind>,
    /// The state of the action that builds the index; `None` reads as built.
    #[serde(skip)]
    pub execution: Option<defra_core::ActionExecution>,
}

/// Index field information.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct IndexFieldInfo {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direction: Option<String>,
}

/// Encrypted index information for HTTP responses.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct EncryptedIndexInfo {
    /// Collection name (used for grouping in list-all responses, not serialized in per-collection responses).
    #[serde(skip)]
    pub collection: String,
    #[serde(rename = "FieldName")]
    pub field_name: String,
    #[serde(rename = "Type")]
    pub index_type: String,
}

/// Re-export NAC types from the acp crate for convenience.
pub use acp::nac::{NacStatus, NodePermission};

/// The outcome of [`NodeAcpOperations::check_permissions`]: every permission
/// held, or the first one that was not and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionCheck {
    /// The identity holds every permission asked for.
    Granted,
    /// The identity does not hold this permission.
    Denied(NodePermission),
    /// Checking this permission failed with this error.
    Failed(NodePermission, super::PermissionFailure),
}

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

    /// Checks `permissions` in order and stops at the first one `identity`
    /// does not hold, as [`Self::check_permission`] would one at a time.
    ///
    /// The HTTP edge decides all of a route's permissions in this one call,
    /// so an implementation that reaches its store on a worker pool crosses
    /// onto it once per request instead of once per permission.
    async fn check_permissions(
        &self,
        identity: &identity::Did,
        permissions: &[NodePermission],
    ) -> PermissionCheck {
        for &permission in permissions {
            match self.check_permission(identity, permission).await {
                Ok(true) => {}
                Ok(false) => return PermissionCheck::Denied(permission),
                Err(error) => return PermissionCheck::Failed(permission, error.into()),
            }
        }
        PermissionCheck::Granted
    }

    /// Get the current NAC status.
    async fn get_status(&self) -> NacStatus;

    /// Enable NAC with the given owner identity.
    ///
    /// Initializes NAC and sets the owner. Can only be called when NAC
    /// is not already configured.
    async fn enable(&self, owner: &identity::Did) -> crate::Result<()>;
}

/// Collection lookups the event stream needs, which a host gives it without the management routes.
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
pub trait CollectionLookup: defra_core::thread_bounds::MaybeSendSync {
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

/// Trait for collection management operations beyond basic CRUD.
///
/// Provides action listing, collection lookups and collection drops,
/// that operate at the collection level rather than the document level.
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
pub trait CollectionManagementOperations: CollectionLookup {
    bind_request!(CollectionManagementOperations);

    /// List actions that have not completed successfully.
    async fn list_actions(&self) -> crate::Result<Vec<defra_core::ActionExecution>>;

    /// Check if a collection exists.
    async fn has_collection(&self, name: &str) -> crate::Result<bool>;

    /// Delete multiple collection versions in a batch.
    async fn delete_collection_versions(&self, version_ids: Vec<String>) -> crate::Result<()>;

    /// Delete a collection by name.
    async fn delete_collection(&self, name: &str) -> crate::Result<()>;

    /// Delete one or more collections by name (Go #4688 parity).
    ///
    /// When `active_only` is true, only the active head version of each named
    /// collection is removed. When false (Go's default), every version of each
    /// named collection is removed.
    async fn delete_collections(&self, names: Vec<String>, active_only: bool) -> crate::Result<()>;

    /// Prune each document's history in the collection `name` to the
    /// collection's `@retention(maxDepth: N)`; how many commits went.
    async fn prune_history(&self, name: &str) -> crate::Result<usize>;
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
    /// however it is asked for: the route checks this, not its own
    /// `dev_mode`, which also gates the dump, backup and lens routes.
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
