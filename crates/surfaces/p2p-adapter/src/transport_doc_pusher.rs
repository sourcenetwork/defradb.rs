use bytes::Bytes;
use std::sync::Arc;

use crate::{P2PError, P2PResult};
use async_trait::async_trait;
use cid::Cid;
use p2p::transport::PeerId;
use p2p::{DynTransport, P2PTransport};

fn retain_replicable_collections(db: &db::DB, collections: &mut Vec<String>) -> P2PResult<()> {
    let mut names = Vec::new();
    for name in collections.iter() {
        let collection = db.get_collection(name).map_err(|error| {
            P2PError::internal(format!("failed to load collection '{name}': {error}"))
        })?;
        if collection.is_some_and(|c| !c.schema().is_local && !c.schema().is_dagless) {
            names.push(name.clone());
        }
    }
    *collections = names;
    Ok(())
}

/// The durable record and incarnation left by a replicator removal, plus the
/// row the transaction deleted when the peer itself was removed.
#[derive(Clone, Debug)]
pub struct PersistedReplicatorRemoval {
    pub incarnation: u64,
    pub info: Option<p2p::ReplicatorInfo>,
    pub removed: Option<p2p::ReplicatorInfo>,
}

/// Type-erased interface for transport-generic push operations.
#[async_trait]
pub trait TransportDocPusher: defra_core::thread_bounds::MaybeSendSync {
    async fn prepare_replicator_install(
        &self,
        _request: &crate::ReplicatorInstallRequest,
    ) -> P2PResult<crate::ReplicatorInstall> {
        Err(P2PError::unsupported(
            "durable replicator installs are unavailable",
        ))
    }

    async fn finish_replicator_install(
        &self,
        _plan: &crate::ReplicatorInstall,
        _error: Option<String>,
        _bus: Option<Arc<dyn events::Bus>>,
    ) -> P2PResult<()> {
        Err(P2PError::unsupported(
            "durable replicator installs are unavailable",
        ))
    }

    async fn recover_replicator_installs(&self) -> P2PResult<()> {
        Ok(())
    }

    async fn push_retry_marker_stats(&self) -> P2PResult<storage::stores::PushRetryMarkerStats> {
        Ok(storage::stores::PushRetryMarkerStats::default())
    }

    /// Durable push retries owed to one peer, or `None` when there are none.
    async fn push_retries_for_peer(
        &self,
        _peer_id: &str,
    ) -> P2PResult<Option<crate::peer_details::PeerPushRetries>> {
        Ok(None)
    }

    async fn replication_acknowledged(
        &self,
        _peer_id: &str,
        _collection_name: &str,
        _doc_ids: &[String],
    ) -> P2PResult<Vec<bool>> {
        Err(P2PError::unsupported(
            "replication acknowledgement is unavailable",
        ))
    }

    async fn document_heads_acknowledged(
        &self,
        _peer_id: &str,
        _collection_name: &str,
        _doc_ids: &[String],
    ) -> P2PResult<Vec<bool>> {
        Err(P2PError::unsupported(
            "document head acknowledgement is unavailable",
        ))
    }

    async fn push_existing_docs(
        &self,
        peer_id: &PeerId,
        collections: &[String],
        replicator: &p2p::ReplicatorInfo,
        se_key: Option<&[u8]>,
        se_identity_pubkey: Option<&[u8]>,
        install_incarnation: u64,
    ) -> P2PResult<()>;

    /// Send an explicit `(collection_name, doc_id)` set to one peer
    /// ([`db::merge::push_existing_docs_by_id`]): no subscription filter,
    /// retry marker or retry schedule applies or changes, and success means
    /// the peer acknowledged every selected document's current heads in this
    /// call. Each head gets one deadline from its first actual send after initial
    /// pacing; retries and capacity pauses spend it, and a fresh ACK advances to a
    /// new head and deadline. `stop` is raised by the first stall, lost connection,
    /// expired head deadline, the caller, or dropping the call; it
    /// ends scheduling while started sends drain on their own deadline.
    /// Default implementations report the operation as unsupported.
    async fn push_existing_docs_by_id(
        &self,
        _peer_id: &PeerId,
        _docs: &[(String, String)],
        _stop: &db::merge::SelectedPushStop,
    ) -> P2PResult<()> {
        Err(P2PError::unsupported(
            "push_existing_docs_by_id is not implemented",
        ))
    }

    async fn retry_doc(
        &self,
        peer_id: &PeerId,
        doc_id: &str,
        collection_id: &str,
        generation: u64,
    ) -> P2PResult<()>;

    /// Replay a failed collection scope by rederiving current collection heads.
    ///
    /// Collection commits are doc-less, so they cannot be replayed through
    /// `retry_doc`, which resolves work from a document's composite heads.
    async fn retry_collection_commit(
        &self,
        peer_id: &PeerId,
        collection_id: &str,
        generation: u64,
    ) -> P2PResult<()>;

    async fn load_document_head_blocks(&self, doc_id: &str) -> P2PResult<Vec<(Cid, Bytes)>>;

    async fn load_doc_creator_did(
        &self,
        collection_name: &str,
        doc_id: &str,
    ) -> P2PResult<Option<String>>;

    fn get_collection_id(&self, name: &str) -> Option<String>;

    /// The `@chunk` collections generated for `name`'s text fields, none when `name` is not here.
    fn chunk_collections(&self, _name: &str) -> P2PResult<Vec<String>> {
        Ok(Vec::new())
    }

    fn get_collection_name(&self, collection_id: &str) -> P2PResult<Option<String>>;

    /// Whether `name` is a local-only collection.
    fn collection_is_local(&self, name: &str) -> P2PResult<bool>;

    /// Every collection that can replicate.
    fn list_collections(&self) -> P2PResult<Vec<String>>;

    /// Refuses `operation` on a collection that keeps no commits. A name this
    /// node does not hold passes: the caller reports it.
    fn require_history(&self, _name: &str, _operation: &'static str) -> P2PResult<()> {
        Ok(())
    }

    fn validate_replication_filters(&self, _filters: &p2p::ReplicationFilters) -> P2PResult<()> {
        Err(P2PError::invalid_input(
            "no database context to validate replication filters",
        ))
    }

    async fn persist_replicator_info(&self, _info: &p2p::ReplicatorInfo) -> P2PResult<()> {
        Ok(())
    }

    /// Remove `collections` from `peer_id`'s stored record (all of it when
    /// `collections` is empty) in the transaction that reads it, and return the
    /// record left, the row it deleted, and the incarnation that owns them, for
    /// the live apply and cleanup.
    async fn remove_persisted_replicator_collections(
        &self,
        peer_id: &str,
        collections: &[String],
    ) -> P2PResult<PersistedReplicatorRemoval>;

    async fn load_persisted_replicators(&self) -> P2PResult<Option<Vec<p2p::ReplicatorInfo>>> {
        Ok(None)
    }

    async fn persist_p2p_documents(&self, doc_ids: &[String]) -> P2PResult<()>;

    async fn load_p2p_documents(&self) -> P2PResult<Vec<String>>;

    async fn persist_p2p_collections(&self, collections: &[String]) -> P2PResult<()>;

    fn validate_collection_exists(&self, name: &str) -> P2PResult<()>;

    /// Refuses adding `collection_ids`, names or collection IDs, to the P2P
    /// or a replicator's collections when one is a view this node will not
    /// sync, with the
    /// first cause's text (`defra.view.sync.eligibility.policy_refusal`,
    /// `.scope_refusal`, `defra.view.sync.on_demand`). A truncated view is
    /// added: a refresh or an activation makes it sync again.
    async fn refuse_unsyncable_views(&self, _collection_ids: &[String]) -> P2PResult<()> {
        Ok(())
    }

    /// Logs at warn level, with its refusal text, each view among
    /// `collections`, the node's every collection a replicator set with no
    /// collections takes, that this node will not sync yet: the replicator
    /// keeps it, and the send check holds back its pushes until it syncs
    /// (`defra.view.sync.eligibility.every_collection`).
    async fn warn_unsyncable_views(&self, _collections: &[String]) -> P2PResult<()> {
        Ok(())
    }

    /// Refuses a `SyncDocuments` naming a view this node will not sync, with
    /// the reason the view listing's `Sync` gives
    /// (`defra.view.sync.eligibility.ineligible`).
    async fn refuse_unsyncable_view_pull(&self, _collection: &str) -> P2PResult<()> {
        Ok(())
    }

    fn validate_branchable_collection(&self, collection_id: &str) -> P2PResult<()>;
}

/// Database-backed `TransportDocPusher` with an embedded transport.
pub struct DbTransportDocPusher {
    db: Arc<db::DB>,
    transport: DynTransport,
    car_authority: p2p::sync::HeadHintCarAuthority,
    retry_schedule: storage::stores::RetrySchedule,
    replay_rate_limit_burst: u32,
    replay_rate_limit_rate: f64,
    document_acp: regolith::sync::OnceCell<Arc<dyn acp::DocumentACP>>,
    installs: Arc<crate::replicator_installs::ReplicatorInstalls>,
}

impl DbTransportDocPusher {
    pub fn new<T>(
        db: Arc<db::DB>,
        transport: T,
        car_authority: p2p::sync::HeadHintCarAuthority,
    ) -> Self
    where
        T: P2PTransport,
    {
        car_authority.bind_peerstore(db.peerstore());
        let installs = Arc::new(crate::replicator_installs::ReplicatorInstalls::new(
            Arc::clone(db.replication_runtime()),
        ));
        Self {
            db,
            transport: DynTransport::from_transport(transport),
            car_authority,
            retry_schedule: storage::stores::RetrySchedule::default(),
            replay_rate_limit_burst: db::merge::push_docs_replay::DEFAULT_REPLAY_RATE_LIMIT_BURST,
            replay_rate_limit_rate: db::merge::push_docs_replay::DEFAULT_REPLAY_RATE_LIMIT_RATE,
            document_acp: regolith::sync::OnceCell::new(),
            installs,
        }
    }

    pub fn new_arc<T>(
        db: Arc<db::DB>,
        transport: T,
        car_authority: p2p::sync::HeadHintCarAuthority,
    ) -> Arc<dyn TransportDocPusher>
    where
        T: P2PTransport,
    {
        Arc::new(Self::new(db, transport, car_authority))
    }

    pub fn with_retry_schedule(mut self, schedule: storage::stores::RetrySchedule) -> Self {
        self.retry_schedule = schedule;
        self
    }

    pub fn with_replay_pacing(mut self, burst: u32, rate: f64) -> Self {
        self.replay_rate_limit_burst = burst;
        self.replay_rate_limit_rate = rate;
        self
    }

    pub fn set_document_acp(&self, acp: Arc<dyn acp::DocumentACP>) {
        let _ = self.document_acp.set(acp);
    }
}

#[async_trait]
impl TransportDocPusher for DbTransportDocPusher {
    async fn prepare_replicator_install(
        &self,
        request: &crate::ReplicatorInstallRequest,
    ) -> P2PResult<crate::ReplicatorInstall> {
        let peerstore = self.db.peerstore();
        crate::replicator_install_store::recover_peer(
            &peerstore,
            self.db.options().retry_options(),
            Arc::clone(&self.installs),
            self.db.event_bus().cloned(),
            request.info.peer_id_str(),
        )
        .await?;
        crate::replicator_install_store::prepare(
            &peerstore,
            self.db.options().retry_options(),
            &self.installs,
            request,
        )
        .await
    }

    async fn finish_replicator_install(
        &self,
        plan: &crate::ReplicatorInstall,
        error: Option<String>,
        bus: Option<Arc<dyn events::Bus>>,
    ) -> P2PResult<()> {
        crate::replicator_install_store::finish(
            &self.db.peerstore(),
            self.db.options().retry_options(),
            Arc::clone(&self.installs),
            bus.or_else(|| self.db.event_bus().cloned()),
            plan,
            error,
        )
        .await
    }

    async fn recover_replicator_installs(&self) -> P2PResult<()> {
        let peerstore = self.db.peerstore();
        crate::replicator_install_store::recover(
            &peerstore,
            self.db.options().retry_options(),
            Arc::clone(&self.installs),
            self.db.event_bus().cloned(),
        )
        .await?;
        Ok(())
    }

    async fn push_retries_for_peer(
        &self,
        peer_id: &str,
    ) -> P2PResult<Option<crate::peer_details::PeerPushRetries>> {
        let markers = self
            .db
            .peerstore()
            .get_retry_documents(peer_id)
            .await
            .map_err(|error| P2PError::internal(error.to_string()))?;
        Ok(crate::peer_details::PeerPushRetries::from_markers(&markers))
    }

    async fn push_retry_marker_stats(&self) -> P2PResult<storage::stores::PushRetryMarkerStats> {
        self.db
            .peerstore()
            .push_retry_marker_stats()
            .await
            .map_err(|error| P2PError::internal(error.to_string()))
    }

    async fn replication_acknowledged(
        &self,
        peer_id: &str,
        collection_name: &str,
        doc_ids: &[String],
    ) -> P2PResult<Vec<bool>> {
        db::merge::replication_acknowledged(&self.db, peer_id, collection_name, doc_ids)
            .await
            .map_err(|error| P2PError::internal(error.to_string()))
    }

    async fn document_heads_acknowledged(
        &self,
        peer_id: &str,
        collection_name: &str,
        doc_ids: &[String],
    ) -> P2PResult<Vec<bool>> {
        db::merge::document_heads_acknowledged(&self.db, peer_id, collection_name, doc_ids)
            .await
            .map_err(|error| P2PError::internal(error.to_string()))
    }

    async fn push_existing_docs(
        &self,
        peer_id: &PeerId,
        collections: &[String],
        replicator: &p2p::ReplicatorInfo,
        se_key: Option<&[u8]>,
        se_identity_pubkey: Option<&[u8]>,
        install_incarnation: u64,
    ) -> P2PResult<()> {
        db::merge::push_existing_docs_with_config(
            &self.transport,
            &self.db,
            self.document_acp.get().map(|acp| acp.as_ref()),
            peer_id,
            collections,
            replicator,
            db::merge::PushExistingDocsSeOptions {
                encryption_key: se_key,
                identity_pubkey: se_identity_pubkey,
            },
            db::merge::ReplayPushConfig {
                retry_schedule: self.retry_schedule.clone(),
                install_incarnation: Some(install_incarnation),
                per_peer_rate_limit_burst: self.replay_rate_limit_burst,
                per_peer_rate_limit_rate: self.replay_rate_limit_rate,
                ..Default::default()
            },
            &replication_filter::QueryReplicationFilterMatcher::new(),
            &self.car_authority,
        )
        .await
        .map_err(|error| P2PError::from(error.to_string()))
    }

    async fn push_existing_docs_by_id(
        &self,
        peer_id: &PeerId,
        docs: &[(String, String)],
        stop: &db::merge::SelectedPushStop,
    ) -> P2PResult<()> {
        db::merge::push_existing_docs_by_id(
            &self.transport,
            &self.db,
            self.document_acp.get().map(|acp| acp.as_ref()),
            peer_id,
            docs,
            db::merge::PushExistingDocsSeOptions::default(),
            db::merge::ReplayPushConfig {
                retry_schedule: self.retry_schedule.clone(),
                per_peer_rate_limit_burst: self.replay_rate_limit_burst,
                per_peer_rate_limit_rate: self.replay_rate_limit_rate,
                ..Default::default()
            },
            &replication_filter::QueryReplicationFilterMatcher::new(),
            &self.car_authority,
            stop,
        )
        .await
        .map_err(|error| P2PError::from(error.to_string()))
    }

    async fn retry_doc(
        &self,
        peer_id: &PeerId,
        doc_id: &str,
        collection_id: &str,
        generation: u64,
    ) -> P2PResult<()> {
        let peer_id_str = peer_id.to_string();
        let peerstore = self.db.peerstore();
        let stored = peerstore
            .get_replicator(&peer_id_str)
            .await
            .map_err(|error| {
                P2PError::persistence(format!("failed to load persisted replicator: {error}"))
            })?;
        let info = match stored.map(|bytes| p2p::ReplicatorInfo::from_bytes(&bytes)) {
            Some(Ok(info)) => info,
            None => p2p::ReplicatorInfo::from_raw(peer_id_str.clone(), Vec::new(), Vec::new()),
            Some(Err(error)) => {
                // Its filters are unknown, so pushing would send what they refuse.
                tracing::warn!(
                    peer_id = %peer_id_str,
                    doc_id,
                    collection_id,
                    error = %error,
                    "retry marker cleared: the stored replicator can't be read"
                );
                return peerstore
                    .complete_retry_scope(
                        &peer_id_str,
                        doc_id,
                        collection_id,
                        false,
                        generation,
                        &[],
                    )
                    .await
                    .map(drop)
                    .map_err(|error| {
                        P2PError::persistence(format!(
                            "failed to clear retry marker of {doc_id}: {error}"
                        ))
                    });
            }
        };
        db::merge::retry_doc(
            &self.transport,
            &self.db,
            self.document_acp.get().map(|acp| acp.as_ref()),
            peer_id,
            doc_id,
            collection_id,
            generation,
            &info,
            &replication_filter::QueryReplicationFilterMatcher::new(),
            &self.car_authority,
        )
        .await
        .map_err(|error| P2PError::from(error.to_string()))
    }

    async fn retry_collection_commit(
        &self,
        peer_id: &PeerId,
        collection_id: &str,
        generation: u64,
    ) -> P2PResult<()> {
        db::merge::retry_collection_commit(
            &self.transport,
            &self.db,
            peer_id,
            collection_id,
            generation,
            &self.car_authority,
        )
        .await
        .map_err(|error| P2PError::from(error.to_string()))
    }

    async fn load_document_head_blocks(&self, doc_id: &str) -> P2PResult<Vec<(Cid, Bytes)>> {
        db::merge::load_document_head_blocks(&self.db, doc_id)
            .await
            .map_err(|error| P2PError::internal(error.to_string()))
    }

    async fn load_doc_creator_did(
        &self,
        collection_name: &str,
        doc_id: &str,
    ) -> P2PResult<Option<String>> {
        let Some(acp) = self.document_acp.get() else {
            return Ok(None);
        };
        let collection = match self.db.get_collection(collection_name) {
            Ok(Some(collection)) => collection,
            Ok(None) => return Ok(None),
            Err(error) => {
                return Err(P2PError::internal(format!(
                    "failed to load collection for ACP creator resolution: {error}"
                )));
            }
        };
        let Some(policy) = collection.schema().policy.as_ref() else {
            return Ok(None);
        };

        let owner = acp
            .get_doc_owner(&policy.id, &policy.resource_name, doc_id)
            .await
            .map_err(|error| {
                P2PError::internal(format!("failed to resolve ACP owner DID: {error}"))
            })?;

        Ok(owner.map(|did| did.to_string()))
    }

    fn chunk_collections(&self, name: &str) -> P2PResult<Vec<String>> {
        let collection = self.db.get_collection(name).map_err(|error| {
            P2PError::internal(format!(
                "failed to look up the chunk collections of '{name}': {error}"
            ))
        })?;
        Ok(collection.map_or_else(Vec::new, |collection| {
            collection
                .schema()
                .chunked_fields
                .iter()
                .map(|chunked| chunked.collection(name))
                .collect()
        }))
    }

    fn get_collection_id(&self, name: &str) -> Option<String> {
        match self.db.get_collection(name) {
            Ok(Some(collection)) => Some(collection.collection_id().to_string()),
            Ok(None) => {
                tracing::debug!(collection_name = %name, "collection not found for P2P lookup");
                None
            }
            Err(error) => {
                tracing::warn!(
                    collection_name = %name,
                    error = %error,
                    "error looking up collection for P2P"
                );
                None
            }
        }
    }

    fn get_collection_name(&self, collection_id: &str) -> P2PResult<Option<String>> {
        self.db
            .find_collection_by_id(collection_id)
            .map(|collection| collection.map(|collection| collection.name().to_string()))
            .map_err(|error| {
                P2PError::internal(format!(
                    "failed to find collection '{collection_id}': {error}"
                ))
            })
    }

    fn list_collections(&self) -> P2PResult<Vec<String>> {
        let mut collections = self
            .db
            .list_collections()
            .map_err(|error| P2PError::internal(format!("failed to list collections: {error}")))?;
        retain_replicable_collections(&self.db, &mut collections)?;
        Ok(collections)
    }

    fn collection_is_local(&self, name: &str) -> P2PResult<bool> {
        self.db
            .get_collection(name)
            .map(|collection| collection.is_some_and(|collection| collection.schema().is_local))
            .map_err(|error| {
                P2PError::internal(format!("failed to load collection '{name}': {error}"))
            })
    }

    fn require_history(&self, name: &str, operation: &'static str) -> P2PResult<()> {
        let collection = self.db.get_collection(name).map_err(|error| {
            P2PError::internal(format!("failed to look up collection '{name}': {error}"))
        })?;
        collection.map_or(Ok(()), |collection| {
            collection
                .schema()
                .require_history(operation)
                .map_err(|error| P2PError::invalid_input(error.to_string()))
        })
    }

    fn validate_replication_filters(&self, filters: &p2p::ReplicationFilters) -> P2PResult<()> {
        for (collection_id, filter) in filters {
            let collection = self
                .db
                .find_collection_by_id(collection_id)
                .map_err(|error| {
                    P2PError::internal(format!(
                        "failed to load collection '{collection_id}': {error}"
                    ))
                })?
                .ok_or_else(|| {
                    P2PError::not_found(format!("collection '{collection_id}' not found"))
                })?;
            if let Some(source) = &collection.schema().chunk_of {
                return Err(P2PError::invalid_input(format!(
                    "a replicator filter can't name chunk collection '{}': filter its parent '{}', whose filter decides its chunks",
                    collection.name(),
                    source.collection
                )));
            }
            replication_filter::validate_replication_filter(
                &collection.schema().fields,
                collection_id,
                filter,
            )
            .map_err(|error| P2PError::invalid_input(error.to_string()))?;
        }
        Ok(())
    }

    async fn persist_replicator_info(&self, info: &p2p::ReplicatorInfo) -> P2PResult<()> {
        let peer_id = info.peer_id_str();
        let peerstore = self.db.peerstore();
        let mut info = info.clone();
        info.id = peer_id.to_string();
        let bytes = info.to_bytes().map_err(|error| {
            P2PError::internal(format!("failed to serialize replicator info: {error}"))
        })?;
        peerstore
            .create_replicator(peer_id, &bytes)
            .await
            .map_err(|error| {
                P2PError::persistence(format!("failed to persist replicator: {error}"))
            })
    }

    async fn remove_persisted_replicator_collections(
        &self,
        peer_id: &str,
        collections: &[String],
    ) -> P2PResult<PersistedReplicatorRemoval> {
        let peerstore = self.db.peerstore();
        let removed = collections.to_vec();
        let removal = peerstore
            .remove_replicator_collections(
                peer_id,
                removed.is_empty(),
                crate::replicator_persist::removal_rewrite(removed),
            )
            .await
            .map_err(|error| {
                P2PError::persistence(format!("failed to remove replicator collections: {error}"))
            })?;
        let decode = |bytes: bytes::Bytes| {
            p2p::ReplicatorInfo::from_bytes(&bytes).map_err(|error| {
                P2PError::persistence(format!("failed to decode persisted replicator: {error}"))
            })
        };
        let info = removal.bytes.map(decode).transpose()?;
        let removed = removal.removed.and_then(|bytes| match decode(bytes) {
            Ok(info) => Some(info),
            Err(error) => {
                tracing::warn!(%peer_id, %error, "the deleted replicator row could not be decoded");
                None
            }
        });
        Ok(PersistedReplicatorRemoval {
            incarnation: removal.incarnation,
            info,
            removed,
        })
    }

    async fn load_persisted_replicators(&self) -> P2PResult<Option<Vec<p2p::ReplicatorInfo>>> {
        let peerstore = self.db.peerstore();
        crate::load_persisted_replicators(&peerstore)
            .await
            .map(Some)
    }

    async fn persist_p2p_documents(&self, doc_ids: &[String]) -> P2PResult<()> {
        let peerstore = self.db.peerstore();
        peerstore.persist_documents(doc_ids).await.map_err(|error| {
            P2PError::persistence(format!("failed to persist P2P documents: {error}"))
        })
    }

    async fn load_p2p_documents(&self) -> P2PResult<Vec<String>> {
        let peerstore = self.db.peerstore();
        peerstore.load_documents().await.map_err(|error| {
            P2PError::persistence(format!("failed to load P2P documents: {error}"))
        })
    }

    async fn persist_p2p_collections(&self, collections: &[String]) -> P2PResult<()> {
        let peerstore = self.db.peerstore();
        peerstore
            .persist_collections(collections)
            .await
            .map_err(|error| {
                P2PError::persistence(format!("failed to persist P2P collections: {error}"))
            })
    }

    fn validate_collection_exists(&self, name: &str) -> P2PResult<()> {
        self.db
            .require_collection(name)
            .map(|_| ())
            .map_err(|error| P2PError::not_found(error.to_string()))
    }

    async fn refuse_unsyncable_views(&self, collection_ids: &[String]) -> P2PResult<()> {
        for collection_id in collection_ids {
            match self.db.view_sync_refusal(collection_id).await {
                Ok(Some(refusal)) if refusal.refuses_add() => {
                    return Err(P2PError::invalid_input(refusal.to_string()))
                }
                Ok(_) => {}
                Err(error) => return Err(P2PError::internal(error.to_string())),
            }
        }
        Ok(())
    }

    async fn warn_unsyncable_views(&self, collections: &[String]) -> P2PResult<()> {
        for collection in collections {
            match self.db.view_sync_refusal(collection).await {
                Ok(Some(refusal)) if refusal.refuses_add() => {
                    tracing::warn!(
                        collection = %collection,
                        "{refusal}; a replicator for every collection keeps it, and pushes it once it syncs"
                    );
                }
                Ok(_) => {}
                Err(error) => return Err(P2PError::internal(error.to_string())),
            }
        }
        Ok(())
    }

    async fn refuse_unsyncable_view_pull(&self, collection: &str) -> P2PResult<()> {
        match self.db.view_sync_refusal(collection).await {
            Ok(Some(refusal)) => Err(P2PError::invalid_input(refusal.to_string())),
            Ok(None) => Ok(()),
            Err(error) => Err(P2PError::internal(error.to_string())),
        }
    }

    fn validate_branchable_collection(&self, collection_id: &str) -> P2PResult<()> {
        match self.db.find_collection_by_id(collection_id) {
            Ok(Some(collection)) => {
                if collection.schema().is_local {
                    Err(P2PError::invalid_input(format!(
                        "collection is local-only. Name: {}",
                        collection.name()
                    )))
                } else if !collection.schema().is_branchable {
                    Err(P2PError::invalid_input("collection is not branchable"))
                } else {
                    Ok(())
                }
            }
            Ok(None) => Err(P2PError::not_found(format!(
                "collection with ID '{collection_id}' not found"
            ))),
            Err(error) => Err(P2PError::internal(format!(
                "failed to find collection: {error}"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use storage::RegolithStore;

    use super::retain_replicable_collections;

    #[test]
    fn all_collection_replication_skips_local_only_collections() {
        workers::block_on(async {
            let db = Arc::new(db::DB::new(RegolithStore::in_memory().unwrap()).unwrap());
            db.add_collection(
                &defra_core::RequestContext::ambient(),
                "type LocalUsers @local { name: String }",
            )
            .await
            .unwrap();
            db.add_collection(
                &defra_core::RequestContext::ambient(),
                "type Users { name: String }",
            )
            .await
            .unwrap();
            let mut collections = db.list_collections().unwrap();
            retain_replicable_collections(&db, &mut collections).unwrap();
            assert_eq!(collections, vec!["Users"]);
        })
        .unwrap();
    }
}
