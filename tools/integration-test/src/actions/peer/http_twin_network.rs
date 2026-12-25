//! The HTTP requests of the operations on a node's P2P network.

use defra_p2p_adapter::rpc::network::NetworkOperation;
use http::Method as M;
use serde_json::json;

use super::http_twin::Twin;

pub(super) fn twin(operation: &NetworkOperation) -> Twin {
    match operation {
        NetworkOperation::PeerInfo => Twin::new(M::GET, "p2p/info"),
        NetworkOperation::ShareableAddress => Twin::new(M::GET, "p2p/shareable-address"),
        NetworkOperation::ActivePeers => Twin::new(M::GET, "p2p/active-peers"),
        NetworkOperation::SyncStatus => Twin::new(M::GET, "p2p/sync/status"),
        NetworkOperation::PeerDetails { peer_id } => {
            Twin::new(M::GET, format!("p2p/peers/{}", segment(peer_id)))
        }
        NetworkOperation::Connect { addresses } => {
            Twin::new(M::POST, "p2p/connect").json(addresses)
        }
        NetworkOperation::Disconnect { addresses } => {
            Twin::new(M::POST, "p2p/disconnect").json(addresses)
        }
        NetworkOperation::ListReplicators => Twin::new(M::GET, "p2p/replicators"),
        NetworkOperation::AddReplicator {
            addresses,
            collections,
            filters,
            explicit_replay_capabilities,
        } => Twin::new(M::POST, "p2p/replicators").json(&json!({
            "Addresses": addresses,
            "Collections": collections,
            "Filters": filters,
            "ExplicitReplayCapabilities": explicit_replay_capabilities,
        })),
        NetworkOperation::DeleteReplicator { id, collections } => {
            Twin::new(M::DELETE, "p2p/replicators")
                .json(&json!({ "ID": id, "Collections": collections }))
        }
        NetworkOperation::ListP2pCollections => Twin::new(M::GET, "p2p/collections"),
        NetworkOperation::AddP2pCollections { names } => {
            Twin::new(M::POST, "p2p/collections").json(names)
        }
        NetworkOperation::DeleteP2pCollections { names } => {
            Twin::new(M::DELETE, "p2p/collections").json(names)
        }
        NetworkOperation::SyncBranchableCollection { collection_id } => {
            Twin::new(M::POST, "p2p/collections/sync-branchable")
                .json(&json!({ "collectionID": collection_id }))
        }
        NetworkOperation::SyncCollectionVersions { version_ids } => {
            Twin::new(M::POST, "p2p/collections/sync-versions")
                .json(&json!({ "versionIDs": version_ids }))
        }
        NetworkOperation::ListP2pDocuments => Twin::new(M::GET, "p2p/documents"),
        NetworkOperation::AddP2pDocuments { doc_ids } => {
            Twin::new(M::POST, "p2p/documents").json(doc_ids)
        }
        NetworkOperation::DeleteP2pDocuments { doc_ids } => {
            Twin::new(M::DELETE, "p2p/documents").json(doc_ids)
        }
        NetworkOperation::SyncDocuments {
            collection,
            doc_ids,
            timeout,
        } => Twin::new(M::POST, "p2p/documents/sync").json(&json!({
            "collectionName": collection,
            "docIDs": doc_ids,
            "timeout": timeout,
        })),
    }
}

/// `text` as one segment of a URL's path.
fn segment(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte.is_ascii_alphanumeric() {
            true => char::from(byte).to_string(),
            false => format!("%{byte:02X}"),
        })
        .collect()
}
