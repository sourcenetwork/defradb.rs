//! P2P endpoint handlers.
//!
//! These handlers provide HTTP access to P2P networking functionality:
//! - Node info (peer ID, addresses)
//! - Peer management (list, connect)
//! - Replicator management (list, add, remove)
//! - P2P collection management (list, add, remove)
//! - P2P document replication (list, add, remove, sync)
//!
//! All endpoints enforce NAC permissions when NAC is enabled.

use crate::error::HttpError;
use crate::router::P2PError;

mod collections;
mod documents;
mod manage;
mod peers;
mod replicators;

fn map_p2p_internal(error: P2PError) -> HttpError {
    HttpError::P2pInternal(error)
}

/// A refused sync, by the kind of the adapter's own failure.
fn sync_refused(error: P2PError) -> HttpError {
    map_p2p_internal(defra_p2p_adapter::answer::sync_cause(error))
}

pub use collections::{
    add_collections, list_collections, remove_collections, sync_branchable, sync_versions,
};
pub use documents::{add_documents, list_documents, remove_documents, sync_documents};
pub use manage::{manage, manage_query};
pub use peers::{
    active_peers, connect, disconnect, get_info, get_shareable_address, peer_details, sync_status,
    P2pInfoResponse,
};
pub use replicators::{
    add_replicator, list_replicators, remove_replicator, ReplicatorDeleteRequest, ReplicatorRequest,
};
