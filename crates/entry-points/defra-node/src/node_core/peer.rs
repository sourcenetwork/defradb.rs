//! Go's peer operations (`PeerInfo`, `Connect`, `AddReplicator`, …) as the
//! caller `context` names, on the node's network edge: P2P work is never a
//! database worker's.

use std::sync::Arc;

use defra_core::RequestContext;
use defra_p2p_adapter::peer::{self, Replicator};
use defra_p2p_adapter::ReplicationFilters;

use super::NodeCore;
use crate::{Error, Result};

impl NodeCore<'_> {
    /// This node's P2P addresses, each ending in `/p2p/<peer ID>`; none
    /// without a network. Go's `PeerInfo`.
    pub(crate) async fn peer_info(&self, context: &RequestContext) -> Result<Vec<String>> {
        match self.peer(context) {
            Ok(p2p) => {
                self.at_edge(async move { peer::peer_info(&*p2p).await })
                    .await
            }
            Err(_) => Ok(Vec::new()),
        }
    }

    /// The addresses of the peers this node is connected to. Go's
    /// `ActivePeers`.
    pub(crate) async fn active_peers(&self, context: &RequestContext) -> Result<Vec<String>> {
        let p2p = self.peer(context)?;
        self.at_edge(async move { peer::active_peers(&*p2p).await })
            .await
    }

    /// Connect to the peer at `addresses`. Go's `Connect`.
    pub(crate) async fn connect(
        &self,
        context: &RequestContext,
        addresses: &[String],
    ) -> Result<()> {
        let (p2p, addresses) = (self.peer(context)?, addresses.to_vec());
        self.at_edge(async move { peer::connect(&*p2p, &addresses).await })
            .await
    }

    /// Close the connections to the peers at `addresses`. Go's `Disconnect`.
    pub(crate) async fn disconnect(
        &self,
        context: &RequestContext,
        addresses: &[String],
    ) -> Result<()> {
        let (p2p, addresses) = (self.peer(context)?, addresses.to_vec());
        self.at_edge(async move { peer::disconnect(&*p2p, &addresses).await })
            .await
    }

    /// Push `collections` to the peer at `addresses`, now and on every
    /// write, adding them to its replicator if it has one. A collection named
    /// in `filters` pushes only the documents its filter matches. Go's
    /// `AddReplicator`.
    pub(crate) async fn add_replicator(
        &self,
        context: &RequestContext,
        addresses: &[String],
        collections: &[String],
        filters: ReplicationFilters,
    ) -> Result<()> {
        let p2p = self.peer(context)?;
        let (addresses, collections) = (addresses.to_vec(), collections.to_vec());
        let extras = peer::ReplicatorExtras {
            filters,
            expected_authorizer_did: context.identity().map(str::to_owned),
            ..Default::default()
        };
        self.at_edge(
            async move { peer::add_replicator(&*p2p, &addresses, &collections, extras).await },
        )
        .await
    }

    /// Stop pushing `collections` to peer `id`, or every collection when
    /// none is named. Go's `DeleteReplicator`.
    pub(crate) async fn delete_replicator(
        &self,
        context: &RequestContext,
        id: &str,
        collections: &[String],
    ) -> Result<()> {
        let (p2p, id, collections) = (self.peer(context)?, id.to_owned(), collections.to_vec());
        self.at_edge(async move { peer::delete_replicator(&*p2p, &id, &collections).await })
            .await
    }

    /// Every replicator with its collections. Go's `ListReplicators`.
    pub(crate) async fn list_replicators(
        &self,
        context: &RequestContext,
    ) -> Result<Vec<Replicator>> {
        let p2p = self.peer(context)?;
        self.at_edge(async move { peer::list_replicators(&*p2p).await })
            .await
    }

    /// Subscribe to the topics of collections `names`. Go's
    /// `AddP2PCollections`.
    pub(crate) async fn add_p2p_collections(
        &self,
        context: &RequestContext,
        names: &[String],
    ) -> Result<()> {
        let (p2p, names) = (self.peer(context)?, names.to_vec());
        self.at_edge(async move { peer::add_p2p_collections(&*p2p, &names).await })
            .await
    }

    /// Unsubscribe from the topics of collections `names`. Go's
    /// `DeleteP2PCollections`.
    pub(crate) async fn delete_p2p_collections(
        &self,
        context: &RequestContext,
        names: &[String],
    ) -> Result<()> {
        let (p2p, names) = (self.peer(context)?, names.to_vec());
        self.at_edge(async move { peer::delete_p2p_collections(&*p2p, &names).await })
            .await
    }

    /// The collections this node subscribes to. Go's `ListP2PCollections`.
    pub(crate) async fn list_p2p_collections(
        &self,
        context: &RequestContext,
    ) -> Result<Vec<String>> {
        let p2p = self.peer(context)?;
        self.at_edge(async move { peer::list_p2p_collections(&*p2p).await })
            .await
    }

    /// Subscribe to the topics of documents `doc_ids`. Go's
    /// `AddP2PDocuments`.
    pub(crate) async fn add_p2p_documents(
        &self,
        context: &RequestContext,
        doc_ids: &[String],
    ) -> Result<()> {
        let (p2p, doc_ids) = (self.peer(context)?, doc_ids.to_vec());
        self.at_edge(async move { peer::add_p2p_documents(&*p2p, &doc_ids).await })
            .await
    }

    /// Unsubscribe from the topics of documents `doc_ids`. Go's
    /// `DeleteP2PDocuments`.
    pub(crate) async fn delete_p2p_documents(
        &self,
        context: &RequestContext,
        doc_ids: &[String],
    ) -> Result<()> {
        let (p2p, doc_ids) = (self.peer(context)?, doc_ids.to_vec());
        self.at_edge(async move { peer::delete_p2p_documents(&*p2p, &doc_ids).await })
            .await
    }

    /// The documents this node subscribes to. Go's `ListP2PDocuments`.
    pub(crate) async fn list_p2p_documents(&self, context: &RequestContext) -> Result<Vec<String>> {
        let p2p = self.peer(context)?;
        self.at_edge(async move { peer::list_p2p_documents(&*p2p).await })
            .await
    }

    /// Fetch documents `doc_ids` of `collection` from connected peers. Go's
    /// `SyncDocuments`.
    pub(crate) async fn sync_documents(
        &self,
        context: &RequestContext,
        collection: &str,
        doc_ids: &[String],
    ) -> Result<()> {
        let p2p = self.peer(context)?;
        let (collection, doc_ids) = (collection.to_owned(), doc_ids.to_vec());
        self.at_edge(async move { peer::sync_documents(&*p2p, &collection, &doc_ids, None).await })
            .await
    }

    /// Fetch collection versions `version_ids` from connected peers. Go's
    /// `SyncCollectionVersions`.
    pub(crate) async fn sync_collection_versions(
        &self,
        context: &RequestContext,
        version_ids: &[String],
    ) -> Result<()> {
        let (p2p, version_ids) = (self.peer(context)?, version_ids.to_vec());
        self.at_edge(async move { peer::sync_collection_versions(&*p2p, &version_ids).await })
            .await
    }

    /// Ask every connected peer for the document policy `policy_id`.
    pub(crate) async fn fetch_policy(
        &self,
        context: &RequestContext,
        policy_id: &str,
    ) -> Result<Vec<defra_p2p_adapter::policy_status::PolicyFetch>> {
        let (p2p, policy_id) = (self.peer(context)?, policy_id.to_owned());
        self.at_edge(async move { peer::fetch_policy(&*p2p, &policy_id).await })
            .await
    }

    /// The last policy exchange with each peer.
    pub(crate) async fn policy_exchange_status(
        &self,
        context: &RequestContext,
    ) -> Result<Vec<defra_p2p_adapter::policy_status::PolicyExchangeStatus>> {
        let p2p = self.peer(context)?;
        self.at_edge(async move { peer::policy_exchange_status(&*p2p).await })
            .await
    }

    /// Fetch the history of branchable collection `collection_id` from
    /// connected peers. Go's `SyncBranchableCollection`.
    pub(crate) async fn sync_branchable_collection(
        &self,
        context: &RequestContext,
        collection_id: &str,
    ) -> Result<()> {
        let (p2p, collection_id) = (self.peer(context)?, collection_id.to_owned());
        self.at_edge(async move { peer::sync_branchable_collection(&*p2p, &collection_id).await })
            .await
    }

    /// The P2P operations serving `context`, or Go's `ErrNoP2P`.
    fn peer(&self, context: &RequestContext) -> Result<Arc<dyn defra_p2p_adapter::P2POperations>> {
        self.node
            .p2p_system()
            .map(|system| system.ops_for(context))
            .ok_or(Error::Peer(peer::Error::NoP2P.into()))
    }

    /// Run `work` on the node's network edge.
    async fn at_edge<F, T>(&self, work: F) -> Result<T>
    where
        F: std::future::Future<Output = defra_p2p_adapter::Result<T>> + Send + 'static,
        T: Send + 'static,
    {
        let Some(network) = &self.node.network else {
            return Ok(work.await?);
        };
        Ok(network.edge().spawn(work).await??)
    }
}
