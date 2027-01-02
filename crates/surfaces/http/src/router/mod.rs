//! Router configuration and route definitions.

#[cfg(feature = "server")]
mod routes;
#[cfg(feature = "server")]
mod state;
mod traits;

#[cfg(test)]
pub(crate) use defra_p2p_adapter::MANAGE_UNAUTHORIZED;
#[cfg_attr(not(feature = "server"), allow(unused_imports))]
pub(crate) use defra_p2p_adapter::{
    management_refused, peer, ExplicitReplayCapabilityInput, ManageRequester, P2PError,
    P2POperations, RemoteManageOp, RemoteManageQueryOp, RemoteManageQueryResult,
    ReplicationFilters, SyncBranchableRequest, SyncDocumentsRequest, SyncVersionsRequest,
    TransportPeerId,
};
#[cfg(any(test, feature = "test-utils"))]
pub(crate) use defra_p2p_adapter::{
    DocSyncOutcome, P2PResult, P2pDocumentInfo, P2pDocumentRequest, ReplicatorInfo,
};
#[cfg(feature = "server")]
pub use routes::{create_router, create_router_with_rest, create_router_with_state};
#[cfg(feature = "server")]
pub(crate) use routes::{create_router_with_state_and_body_limits, BodyLimits};
#[cfg(feature = "server")]
pub use state::{AppState, AppStateBuilder};
pub use traits::{
    CollectionLookup, CollectionManagementOperations, EncryptedIndexInfo, IndexFieldInfo,
    IndexInfo, IndexOperations, NacStatus, NodeAcpOperations, NodePermission, PurgeOperations,
    PurgeRefusal,
};
