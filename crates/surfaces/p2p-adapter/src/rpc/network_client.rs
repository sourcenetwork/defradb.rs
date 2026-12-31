//! The client's operations on a peer's own P2P network: one method per
//! operation.
#![cfg_attr(
    all(dylint_lib = "defra_code_shape", not(test)),
    expect(
        crate_result,
        reason = "a call to a peer fails as `CallError` says, which its caller matches on; the crate's own `Result` carries the errors of its P2P operations"
    )
)]

use std::time::Duration;

use super::client::{CallError, RpcClient};
use super::frame::Operation;
use super::network::NetworkOperation;
use crate::peer::{Replicator, ShareableAddress};
use crate::{ExplicitReplayCapabilityInput, ReplicationFilters};

fn go_duration(duration: Duration) -> String {
    format!("{}ns", duration.as_nanos())
}

impl RpcClient {
    async fn network<T>(&self, operation: NetworkOperation) -> Result<T, CallError>
    where
        T: serde::de::DeserializeOwned,
    {
        self.json(None, Operation::Network(operation)).await
    }

    async fn network_change(&self, operation: NetworkOperation) -> Result<(), CallError> {
        let operation = Operation::Network(operation);
        self.call(None, operation).await.map(drop)
    }

    /// The addresses peers reach the node at.
    pub async fn peer_info(&self) -> Result<Vec<String>, CallError> {
        self.network(NetworkOperation::PeerInfo).await
    }

    pub async fn shareable_address(&self) -> Result<Option<String>, CallError> {
        let answer: ShareableAddress = self.network(NetworkOperation::ShareableAddress).await?;
        Ok(answer.address)
    }

    pub async fn active_peers(&self) -> Result<Vec<String>, CallError> {
        self.network(NetworkOperation::ActivePeers).await
    }

    pub async fn sync_status(&self) -> Result<serde_json::Value, CallError> {
        self.network(NetworkOperation::SyncStatus).await
    }

    /// What the node knows of the peer `peer_id`.
    pub async fn peer_details(&self, peer_id: &str) -> Result<serde_json::Value, CallError> {
        let peer_id = peer_id.to_owned();
        self.network(NetworkOperation::PeerDetails { peer_id })
            .await
    }

    /// Has the node connect to each of `addresses`.
    pub async fn connect(&self, addresses: Vec<String>) -> Result<(), CallError> {
        self.network_change(NetworkOperation::Connect { addresses })
            .await
    }

    /// Has the node drop its connection to each of `addresses`. One that names
    /// the caller's own node may cut the answer off.
    pub async fn disconnect(&self, addresses: Vec<String>) -> Result<(), CallError> {
        self.network_change(NetworkOperation::Disconnect { addresses })
            .await
    }

    pub async fn list_replicators(&self) -> Result<Vec<Replicator>, CallError> {
        self.network(NetworkOperation::ListReplicators).await
    }

    /// Has the node replicate `collections`, or every one when it names none,
    /// to the peer at `addresses`.
    pub async fn add_replicator(
        &self,
        addresses: Vec<String>,
        collections: Vec<String>,
        filters: ReplicationFilters,
        explicit_replay_capabilities: Vec<ExplicitReplayCapabilityInput>,
    ) -> Result<(), CallError> {
        self.network_change(NetworkOperation::AddReplicator {
            addresses,
            collections,
            filters,
            explicit_replay_capabilities,
        })
        .await
    }

    /// Stops replicating `collections` to the peer `id`; none removes the
    /// whole replicator.
    pub async fn delete_replicator(
        &self,
        id: &str,
        collections: Vec<String>,
    ) -> Result<(), CallError> {
        let id = id.to_owned();
        self.network_change(NetworkOperation::DeleteReplicator { id, collections })
            .await
    }

    pub async fn list_p2p_collections(&self) -> Result<Vec<String>, CallError> {
        self.network(NetworkOperation::ListP2pCollections).await
    }

    pub async fn add_p2p_collections(&self, names: Vec<String>) -> Result<(), CallError> {
        self.network_change(NetworkOperation::AddP2pCollections { names })
            .await
    }

    pub async fn delete_p2p_collections(&self, names: Vec<String>) -> Result<(), CallError> {
        self.network_change(NetworkOperation::DeleteP2pCollections { names })
            .await
    }

    /// Has the node fetch a branchable collection's history from its peers.
    pub async fn sync_branchable_collection(&self, collection_id: &str) -> Result<(), CallError> {
        let collection_id = collection_id.to_owned();
        self.network_change(NetworkOperation::SyncBranchableCollection { collection_id })
            .await
    }

    /// Has the node fetch collection versions from its peers.
    pub async fn sync_collection_versions(
        &self,
        version_ids: Vec<String>,
    ) -> Result<(), CallError> {
        self.network_change(NetworkOperation::SyncCollectionVersions { version_ids })
            .await
    }

    pub async fn list_p2p_documents(&self) -> Result<Vec<String>, CallError> {
        self.network(NetworkOperation::ListP2pDocuments).await
    }

    pub async fn add_p2p_documents(&self, doc_ids: Vec<String>) -> Result<(), CallError> {
        self.network_change(NetworkOperation::AddP2pDocuments { doc_ids })
            .await
    }

    pub async fn delete_p2p_documents(&self, doc_ids: Vec<String>) -> Result<(), CallError> {
        self.network_change(NetworkOperation::DeleteP2pDocuments { doc_ids })
            .await
    }

    /// Has the node fetch documents from its peers within `timeout`, or its
    /// default.
    pub async fn sync_documents(
        &self,
        collection: &str,
        doc_ids: Vec<String>,
        timeout: Option<Duration>,
    ) -> Result<(), CallError> {
        self.network_change(NetworkOperation::SyncDocuments {
            collection: collection.to_owned(),
            doc_ids,
            timeout: timeout.map(go_duration),
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.network")]
    fn a_node_reads_the_sync_timeout_its_client_sends() {
        for timeout in [Duration::from_millis(1), Duration::new(90, 5)] {
            let sent = go_duration(timeout);
            assert_eq!(crate::parse_timeout(Some(&sent)).unwrap(), Some(timeout));
        }
    }
}
