//! Mock P2P operations for testing P2P handlers.

use async_trait::async_trait;
use kovan::Atom;
use std::sync::Arc;

use crate::mock::update_vec;
use crate::router::{
    DocSyncOutcome, P2PError, P2POperations, P2PResult, P2pDocumentInfo, P2pDocumentRequest,
    ReplicatorInfo,
};

/// Mock P2P operations for testing P2P handlers.
#[derive(Debug)]
pub struct MockP2POperations {
    peer_id: String,
    addresses: Vec<String>,
    peers: Arc<Atom<Vec<String>>>,
    replicators: Arc<Atom<Vec<ReplicatorInfo>>>,
    collections: Arc<Atom<Vec<String>>>,
}

impl Clone for MockP2POperations {
    fn clone(&self) -> Self {
        Self {
            peer_id: self.peer_id.clone(),
            addresses: self.addresses.clone(),
            peers: Arc::clone(&self.peers),
            replicators: Arc::clone(&self.replicators),
            collections: Arc::clone(&self.collections),
        }
    }
}

impl Default for MockP2POperations {
    fn default() -> Self {
        Self::new()
    }
}

impl MockP2POperations {
    /// Create a new mock P2P operations instance.
    pub fn new() -> Self {
        Self {
            peer_id: "fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025".to_string(),
            addresses: vec![
                "fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025@127.0.0.1:9000"
                    .to_string(),
            ],
            peers: Arc::new(Atom::new(vec![])),
            replicators: Arc::new(Atom::new(vec![])),
            collections: Arc::new(Atom::new(vec![])),
        }
    }

    /// Create with a connected peer.
    pub fn with_peer(self, peer_id: &str) -> Self {
        update_vec(&self.peers, |peers| peers.push(peer_id.to_string()));
        self
    }

    /// Create with a replicator.
    pub fn with_replicator(self, collections: Vec<String>, address: Option<String>) -> Self {
        update_vec(&self.replicators, |replicators| {
            replicators.push(ReplicatorInfo {
                id: Some(
                    "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a".to_string(),
                ),
                collections: collections.clone(),
                addresses: address.clone().into_iter().collect(),
                status: Some(0),
                last_status_change: Some("0001-01-01T00:00:00Z".to_string()),
                filters: Default::default(),
            })
        });
        self
    }

    /// Create with P2P collections.
    pub fn with_collections(self, collections: Vec<String>) -> Self {
        self.collections.store(collections);
        self
    }
}

/// The peer id a pinc address names: `<peer id>` or `<peer id>@<ip>:<port>`.
fn peer_id_of(addr: &str) -> &str {
    addr.split_once('@').map_or(addr, |(peer_id, _)| peer_id)
}

#[async_trait]
impl P2POperations for MockP2POperations {
    async fn local_peer_id(&self) -> P2PResult<String> {
        Ok(self.peer_id.clone())
    }

    async fn listen_addresses(&self) -> P2PResult<Vec<String>> {
        Ok(self.addresses.clone())
    }

    async fn shareable_address(&self) -> P2PResult<Option<String>> {
        Ok(self.addresses.first().cloned())
    }

    async fn connected_peers(&self) -> P2PResult<Vec<String>> {
        Ok(self.peers.load_clone())
    }

    async fn peer_details(
        &self,
        peer_id: &crate::router::TransportPeerId,
    ) -> P2PResult<serde_json::Value> {
        let connected = self
            .peers
            .load_clone()
            .iter()
            .any(|peer| peer == peer_id.as_str());
        Ok(serde_json::json!({ "peer_id": peer_id.as_str(), "connected": connected }))
    }

    async fn connect_peer(&self, addr: &str) -> P2PResult<()> {
        let peer_id = peer_id_of(addr);
        update_vec(&self.peers, |peers| peers.push(peer_id.to_string()));
        Ok(())
    }

    async fn disconnect_peer(&self, addr: &str) -> P2PResult<()> {
        let peer_id = peer_id_of(addr);
        update_vec(&self.peers, |peers| peers.retain(|p| p != peer_id));
        Ok(())
    }

    async fn notify_network_change(&self) -> P2PResult<()> {
        Ok(())
    }

    async fn get_replicators(&self) -> P2PResult<Vec<ReplicatorInfo>> {
        Ok(self.replicators.load_clone())
    }

    async fn add_replicator(
        &self,
        collections: Vec<String>,
        addr: Option<&str>,
        filters: crate::router::ReplicationFilters,
        _explicit_replay_capabilities: Vec<crate::router::ExplicitReplayCapabilityInput>,
        _expected_authorizer_did: Option<&str>,
    ) -> P2PResult<()> {
        update_vec(&self.replicators, |replicators| {
            replicators.push(ReplicatorInfo {
                id: Some(
                    "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c".to_string(),
                ),
                collections: collections.clone(),
                addresses: addr.map(|s| vec![s.to_string()]).unwrap_or_default(),
                status: Some(0),
                last_status_change: Some("0001-01-01T00:00:00Z".to_string()),
                filters: filters.clone(),
            })
        });
        Ok(())
    }

    async fn remove_replicator(
        &self,
        collections: Vec<String>,
        _addr: Option<&str>,
    ) -> P2PResult<()> {
        update_vec(&self.replicators, |replicators| {
            replicators.retain(|r| !collections.iter().all(|c| r.collections.contains(c)))
        });
        Ok(())
    }

    async fn get_collections(&self) -> P2PResult<Vec<String>> {
        Ok(self.collections.load_clone())
    }

    async fn add_collections(&self, collections: Vec<String>) -> P2PResult<()> {
        update_vec(&self.collections, |existing| {
            for col in &collections {
                if !existing.contains(col) {
                    existing.push(col.clone());
                }
            }
        });
        Ok(())
    }

    async fn remove_collections(&self, collections: Vec<String>) -> P2PResult<()> {
        update_vec(&self.collections, |existing| {
            existing.retain(|c| !collections.contains(c))
        });
        Ok(())
    }

    async fn get_documents(&self) -> P2PResult<Vec<P2pDocumentInfo>> {
        Ok(vec![])
    }

    async fn add_documents(&self, _docs: Vec<P2pDocumentRequest>) -> P2PResult<()> {
        Ok(())
    }

    async fn remove_documents(&self, _docs: Vec<P2pDocumentRequest>) -> P2PResult<()> {
        Ok(())
    }

    async fn sync_documents(
        &self,
        _collection_name: &str,
        _doc_ids: Vec<String>,
        _timeout: Option<std::time::Duration>,
    ) -> P2PResult<DocSyncOutcome> {
        Ok(DocSyncOutcome::default())
    }

    async fn sync_branchable_collection(&self, _collection_id: &str) -> P2PResult<()> {
        Ok(())
    }

    async fn sync_collection_versions(&self, _version_ids: Vec<String>) -> P2PResult<()> {
        Ok(())
    }
}

/// Mock P2P operations that always fails with a configurable error.
#[derive(Debug, Clone)]
pub struct FailingMockP2POperations {
    error: String,
}

impl FailingMockP2POperations {
    /// Create a new failing mock with the given error message.
    pub fn new(error: impl Into<String>) -> Self {
        Self {
            error: error.into(),
        }
    }
}

#[async_trait]
impl P2POperations for FailingMockP2POperations {
    async fn local_peer_id(&self) -> P2PResult<String> {
        Err(P2PError::Internal(self.error.clone()))
    }

    async fn listen_addresses(&self) -> P2PResult<Vec<String>> {
        Err(P2PError::Internal(self.error.clone()))
    }

    async fn shareable_address(&self) -> P2PResult<Option<String>> {
        Err(P2PError::Internal(self.error.clone()))
    }

    async fn connected_peers(&self) -> P2PResult<Vec<String>> {
        Err(P2PError::Internal(self.error.clone()))
    }

    async fn connect_peer(&self, _addr: &str) -> P2PResult<()> {
        Err(P2PError::Internal(self.error.clone()))
    }

    async fn disconnect_peer(&self, _addr: &str) -> P2PResult<()> {
        Err(P2PError::Internal(self.error.clone()))
    }

    async fn notify_network_change(&self) -> P2PResult<()> {
        Err(P2PError::Internal(self.error.clone()))
    }

    async fn get_replicators(&self) -> P2PResult<Vec<ReplicatorInfo>> {
        Err(P2PError::Internal(self.error.clone()))
    }

    async fn add_replicator(
        &self,
        _collections: Vec<String>,
        _addr: Option<&str>,
        _filters: crate::router::ReplicationFilters,
        _explicit_replay_capabilities: Vec<crate::router::ExplicitReplayCapabilityInput>,
        _expected_authorizer_did: Option<&str>,
    ) -> P2PResult<()> {
        Err(P2PError::Internal(self.error.clone()))
    }

    async fn remove_replicator(
        &self,
        _collections: Vec<String>,
        _addr: Option<&str>,
    ) -> P2PResult<()> {
        Err(P2PError::Internal(self.error.clone()))
    }

    async fn get_collections(&self) -> P2PResult<Vec<String>> {
        Err(P2PError::Internal(self.error.clone()))
    }

    async fn add_collections(&self, _collections: Vec<String>) -> P2PResult<()> {
        Err(P2PError::Internal(self.error.clone()))
    }

    async fn remove_collections(&self, _collections: Vec<String>) -> P2PResult<()> {
        Err(P2PError::Internal(self.error.clone()))
    }

    async fn get_documents(&self) -> P2PResult<Vec<P2pDocumentInfo>> {
        Err(P2PError::Internal(self.error.clone()))
    }

    async fn add_documents(&self, _docs: Vec<P2pDocumentRequest>) -> P2PResult<()> {
        Err(P2PError::Internal(self.error.clone()))
    }

    async fn remove_documents(&self, _docs: Vec<P2pDocumentRequest>) -> P2PResult<()> {
        Err(P2PError::Internal(self.error.clone()))
    }

    async fn sync_documents(
        &self,
        _collection_name: &str,
        _doc_ids: Vec<String>,
        _timeout: Option<std::time::Duration>,
    ) -> P2PResult<DocSyncOutcome> {
        Err(P2PError::Internal(self.error.clone()))
    }

    async fn sync_branchable_collection(&self, _collection_id: &str) -> P2PResult<()> {
        Err(P2PError::Internal(self.error.clone()))
    }

    async fn sync_collection_versions(&self, _version_ids: Vec<String>) -> P2PResult<()> {
        Err(P2PError::Internal(self.error.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::MockP2POperations;
    use crate::router::{P2PError, P2POperations, TransportPeerId};

    #[nuclei::test]
    async fn default_identity_resolution_fails_closed() {
        let peer = TransportPeerId::new("peer-id").unwrap();
        assert!(matches!(
            MockP2POperations::new().resolve_peer_identity(&peer).await,
            Err(P2PError::Unsupported(_))
        ));
    }
}
