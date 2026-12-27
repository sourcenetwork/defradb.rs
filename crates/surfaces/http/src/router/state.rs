//! Application state and builder.

use std::sync::Arc;

use edge::Edge;
use query::executor::QueryExecutor;
use query::rest::RestOperations;
use query::QueryLimits;
use serde_json::Map;

use crate::handlers::storage_stats::StorageStatsScans;

use super::{
    CollectionLookup, CollectionManagementOperations, IndexOperations, ManageRequester,
    NodeAcpOperations, P2POperations, PurgeOperations,
};

/// Application state shared across handlers.
#[derive(Clone)]
pub struct AppState(Arc<AppStateFields>);

/// What [`AppState`] holds; its fields read through `AppState`.
pub struct AppStateFields {
    pub executor: Arc<dyn QueryExecutor>,
    /// The network runtime request work runs on.
    pub edge: Edge,
    pub(crate) signing_slots: Arc<nuclei::sync::Semaphore>,
    /// The worker pool a request's storage work runs on, when the node has
    /// one.
    pub pool: Option<workers::Pool>,
    pub rest: Option<Arc<dyn RestOperations>>,
    pub p2p: Option<Arc<dyn P2POperations>>,
    pub manage: Option<Arc<dyn ManageRequester>>,
    pub index: Option<Arc<dyn IndexOperations>>,
    /// The client API every operation of the node runs through.
    pub client: Option<Arc<dyn db::Client>>,
    pub(crate) storage_stats: Option<Arc<StorageStatsScans>>,
    pub nac: Option<Arc<dyn NodeAcpOperations>>,
    pub collection_mgmt: Option<Arc<dyn CollectionManagementOperations>>,
    /// What the event stream resolves an event's collection with.
    pub collection_lookup: Option<Arc<dyn CollectionLookup>>,
    pub purge: Option<Arc<dyn PurgeOperations>>,
    pub event_bus: Option<Arc<dyn events::Bus>>,
    pub node_options: Option<Arc<Map<String, serde_json::Value>>>,
    pub node_identity_did: Option<String>,
    pub signing_fallback_did: Option<String>,
    pub signing_enabled: bool,
    pub query_limits: QueryLimits,
    /// The hosts of the node's allowed origins, which a bearer token may
    /// name as its audience besides the request's `Host`.
    pub origin_audiences: Vec<String>,
}

impl std::ops::Deref for AppState {
    type Target = AppStateFields;

    fn deref(&self) -> &AppStateFields {
        &self.0
    }
}

impl std::fmt::Debug for AppState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::fmt::Debug for AppStateFields {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppState")
            .field("executor", &"<QueryExecutor>")
            .field("rest", &self.rest.as_ref().map(|_| "<RestOperations>"))
            .field("p2p", &self.p2p.as_ref().map(|_| "<P2POperations>"))
            .field("manage", &self.manage.as_ref().map(|_| "<ManageRequester>"))
            .field("index", &self.index.as_ref().map(|_| "<IndexOperations>"))
            .field("client", &self.client.as_ref().map(|_| "<Client>"))
            .field("nac", &self.nac.as_ref().map(|_| "<NodeAcpOperations>"))
            .field(
                "collection_mgmt",
                &self
                    .collection_mgmt
                    .as_ref()
                    .map(|_| "<CollectionManagementOperations>"),
            )
            .field("purge", &self.purge.as_ref().map(|_| "<PurgeOperations>"))
            .field("event_bus", &self.event_bus.as_ref().map(|_| "<EventBus>"))
            .field(
                "node_options",
                &self.node_options.as_ref().map(|_| "<NodeOptions>"),
            )
            .field("node_identity_did", &self.node_identity_did)
            .field("signing_fallback_did", &self.signing_fallback_did)
            .field("signing_enabled", &self.signing_enabled)
            .field("query_limits", &self.query_limits)
            .finish()
    }
}

impl AppState {
    /// Get P2P operations or return ServiceUnavailable error.
    pub fn require_p2p(&self) -> crate::Result<&Arc<dyn P2POperations>> {
        self.p2p
            .as_ref()
            .ok_or_else(|| crate::error::peer_refused(defra_p2p_adapter::peer::Error::NoP2P))
    }

    /// Get the management requester or return ServiceUnavailable error.
    pub fn require_manage(&self) -> crate::Result<&Arc<dyn ManageRequester>> {
        self.manage.as_ref().ok_or_else(|| {
            crate::error::HttpError::ServiceUnavailable(
                "P2P management is not enabled. Start the server with P2P enabled to use this feature.".into()
            )
        })
    }

    /// Get index operations or return ServiceUnavailable error.
    pub fn require_index(&self) -> crate::Result<&Arc<dyn IndexOperations>> {
        self.index.as_ref().ok_or_else(|| {
            crate::error::HttpError::ServiceUnavailable(
                "Index operations are not enabled. Start the server with indexing enabled to use this feature.".into()
            )
        })
    }

    /// The client API, or ServiceUnavailable with `missing` when the server
    /// runs without one.
    fn require_client(&self, missing: &'static str) -> crate::Result<&Arc<dyn db::Client>> {
        self.client
            .as_ref()
            .ok_or_else(|| crate::error::HttpError::ServiceUnavailable(missing.into()))
    }

    /// The client API for encrypted index operations.
    pub fn require_encrypted_index(&self) -> crate::Result<&Arc<dyn db::Client>> {
        self.require_client("Encrypted index operations are not enabled.")
    }

    /// The client API for block operations.
    pub fn require_block(&self) -> crate::Result<&Arc<dyn db::Client>> {
        self.require_client("Block operations are not enabled.")
    }

    /// The client API for backup operations.
    pub fn require_backup(&self) -> crate::Result<&Arc<dyn db::Client>> {
        self.require_client(
            "Backup operations are not enabled. Start the server with backup enabled to use this feature.",
        )
    }

    /// The client API for reads of blob values.
    pub fn require_blob_reads(&self) -> crate::Result<&Arc<dyn db::Client>> {
        self.require_client("Blob reads are not enabled on this server.")
    }

    /// The client API for blob upload operations.
    pub fn require_blob_uploads(&self) -> crate::Result<&Arc<dyn db::Client>> {
        self.require_client("Blob uploads are not enabled on this server.")
    }

    /// The client API for schema operations.
    pub fn require_schema(&self) -> crate::Result<&Arc<dyn db::Client>> {
        self.require_client(
            "Schema operations are not enabled. Start the server with schema enabled to use this feature.",
        )
    }

    /// Get collection management operations or return ServiceUnavailable error.
    pub fn require_collection_mgmt(
        &self,
    ) -> crate::Result<&Arc<dyn CollectionManagementOperations>> {
        self.collection_mgmt.as_ref().ok_or_else(|| {
            crate::error::HttpError::ServiceUnavailable(
                "Collection management operations are not enabled.".into(),
            )
        })
    }

    /// The client API for document ACP operations, on a node that runs
    /// document ACP.
    pub fn require_doc_acp(&self) -> crate::Result<&Arc<dyn db::Client>> {
        const MISSING: &str = "Document ACP operations are not enabled. Start the server with ACP enabled to use this feature.";
        match self.require_client(MISSING)? {
            client if client.serves_document_acp() => Ok(client),
            _ => Err(crate::error::HttpError::ServiceUnavailable(MISSING.into())),
        }
    }

    /// The client API, when the node runs document ACP.
    pub(crate) fn document_acp(&self) -> Option<&dyn db::Client> {
        self.client
            .as_deref()
            .filter(|client| client.serves_document_acp())
    }

    /// The client API for dump operations.
    pub fn require_dump(&self) -> crate::Result<&Arc<dyn db::Client>> {
        self.require_client("Dump operations are not enabled.")
    }

    /// The client API for view operations.
    pub fn require_view(&self) -> crate::Result<&Arc<dyn db::Client>> {
        self.require_client("View operations are not enabled.")
    }

    /// Get NAC operations or return ServiceUnavailable error.
    pub fn require_nac(&self) -> crate::Result<&Arc<dyn NodeAcpOperations>> {
        self.nac.as_ref().ok_or_else(|| {
            crate::error::HttpError::ServiceUnavailable(
                "NAC (Node Access Control) is not enabled. Start the server with --node-acp-enable to use this feature.".into()
            )
        })
    }
}

/// Builder for constructing AppState with optional components.
pub struct AppStateBuilder {
    executor: Arc<dyn QueryExecutor>,
    edge: Edge,
    pool: Option<workers::Pool>,
    rest: Option<Arc<dyn RestOperations>>,
    p2p: Option<Arc<dyn P2POperations>>,
    manage: Option<Arc<dyn ManageRequester>>,
    index: Option<Arc<dyn IndexOperations>>,
    client: Option<Arc<dyn db::Client>>,
    storage_stats: Option<Arc<StorageStatsScans>>,
    nac: Option<Arc<dyn NodeAcpOperations>>,
    collection_mgmt: Option<Arc<dyn CollectionManagementOperations>>,
    collection_lookup: Option<Arc<dyn CollectionLookup>>,
    purge: Option<Arc<dyn PurgeOperations>>,
    event_bus: Option<Arc<dyn events::Bus>>,
    node_options: Option<Arc<Map<String, serde_json::Value>>>,
    node_identity_did: Option<String>,
    signing_fallback_did: Option<String>,
    signing_enabled: bool,
    query_limits: QueryLimits,
    origin_audiences: Vec<String>,
}

impl AppStateBuilder {
    /// Create a new builder with the required executor and the network
    /// runtime its requests run on.
    pub fn new(executor: Arc<dyn QueryExecutor>, edge: Edge) -> Self {
        Self {
            executor,
            edge,
            pool: None,
            rest: None,
            p2p: None,
            manage: None,
            index: None,
            client: None,
            storage_stats: None,
            nac: None,
            collection_mgmt: None,
            collection_lookup: None,
            purge: None,
            event_bus: None,
            node_options: None,
            node_identity_did: None,
            signing_fallback_did: None,
            signing_enabled: false,
            query_limits: QueryLimits::default(),
            origin_audiences: Vec::new(),
        }
    }

    /// Run the requests' storage work on `pool`.
    pub fn with_pool(mut self, pool: Option<workers::Pool>) -> Self {
        self.pool = pool;
        self
    }

    /// Set REST operations.
    pub fn with_rest(mut self, rest: Arc<dyn RestOperations>) -> Self {
        self.rest = Some(rest);
        self
    }

    /// Set P2P operations.
    pub fn with_p2p(mut self, p2p: Arc<dyn P2POperations>) -> Self {
        self.p2p = Some(p2p);
        self
    }

    /// Set the remote management requester.
    pub fn with_manage(mut self, manage: Arc<dyn ManageRequester>) -> Self {
        self.manage = Some(manage);
        self
    }

    /// Set index operations.
    pub fn with_index(mut self, index: Arc<dyn IndexOperations>) -> Self {
        self.index = Some(index);
        self
    }

    /// Set the client API every operation of the node runs through.
    pub fn with_client(mut self, client: Arc<dyn db::Client>) -> Self {
        self.client = Some(client);
        self
    }

    pub(crate) fn with_storage_stats(mut self, scans: Arc<StorageStatsScans>) -> Self {
        self.storage_stats = Some(scans);
        self
    }

    /// Set NAC (Node Access Control) operations.
    pub fn with_nac(mut self, nac: Arc<dyn NodeAcpOperations>) -> Self {
        self.nac = Some(nac);
        self
    }

    /// Set collection management operations.
    pub fn with_collection_mgmt(
        mut self,
        collection_mgmt: Arc<dyn CollectionManagementOperations>,
    ) -> Self {
        self.collection_mgmt = Some(collection_mgmt);
        self
    }

    /// Set the collection lookup the event stream uses, for a host without the management routes.
    pub fn with_collection_lookup(mut self, collection_lookup: Arc<dyn CollectionLookup>) -> Self {
        self.collection_lookup = Some(collection_lookup);
        self
    }

    /// Set what `/purge` asks to wipe and restart the node.
    pub fn with_purge(mut self, purge: Arc<dyn PurgeOperations>) -> Self {
        self.purge = Some(purge);
        self
    }

    /// Set event bus for subscriptions.
    pub fn with_event_bus(mut self, bus: Arc<dyn events::Bus>) -> Self {
        self.event_bus = Some(bus);
        self
    }

    /// Set the effective node configuration exposed by the HTTP API.
    pub fn with_node_options(mut self, options: Map<String, serde_json::Value>) -> Self {
        self.node_options = Some(Arc::new(options));
        self
    }

    /// Set the node identity DID and use it for anonymous request signing.
    pub fn with_node_identity_did(mut self, did: String) -> Self {
        self.node_identity_did = Some(did.clone());
        self.signing_fallback_did.get_or_insert(did);
        self
    }

    /// Set the identity anonymous requests sign with when it differs from the
    /// node identity.
    pub fn with_signing_fallback_did(mut self, did: String) -> Self {
        self.signing_fallback_did = Some(did);
        self
    }

    /// Enable block signing for anonymous requests.
    pub fn with_signing_enabled(mut self, enabled: bool) -> Self {
        self.signing_enabled = enabled;
        self
    }

    /// Set GraphQL parsing and filter evaluation limits.
    pub fn with_query_limits(mut self, limits: QueryLimits) -> Self {
        self.query_limits = limits;
        self
    }

    /// Accept bearer tokens minted for the hosts of `origins`, the node's
    /// allowed origins, as Go does for a node behind a proxy.
    pub fn with_allowed_origins(mut self, origins: &[String]) -> Self {
        self.origin_audiences = origins
            .iter()
            .filter_map(|origin| crate::identity_extractor::audience_for_url(origin))
            .collect();
        self
    }

    /// Build the AppState.
    pub fn build(self) -> AppState {
        AppState(Arc::new(AppStateFields {
            signing_slots: Arc::new(nuclei::sync::Semaphore::new(32)),
            executor: self.executor,
            edge: self.edge,
            pool: self.pool,
            rest: self.rest,
            p2p: self.p2p,
            manage: self.manage,
            index: self.index,
            client: self.client,
            storage_stats: self.storage_stats,
            nac: self.nac,
            collection_lookup: self.collection_lookup.or_else(|| {
                self.collection_mgmt
                    .clone()
                    .map(|collection_mgmt| collection_mgmt as Arc<dyn CollectionLookup>)
            }),
            collection_mgmt: self.collection_mgmt,
            purge: self.purge,
            event_bus: self.event_bus,
            node_options: self.node_options,
            node_identity_did: self.node_identity_did,
            signing_fallback_did: self.signing_fallback_did,
            signing_enabled: self.signing_enabled,
            query_limits: self.query_limits,
            origin_audiences: self.origin_audiences,
        }))
    }
}
