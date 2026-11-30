use std::sync::Arc;

use async_trait::async_trait;
use blockstore::Blockstore;
use kovan_map::HopscotchMap;
use rapidhash::fast::RandomState;
use rapidhash::RapidHashSet;

use crate::transport_doc_pusher::TransportDocPusher;
use crate::transport_version_syncer::TransportVersionSyncer;
use crate::{
    ExplicitReplayCapabilityInput, P2PError, P2PErrorExt as _, P2POperations, P2PResult,
    P2pDocumentInfo, P2pDocumentRequest, ReplicationFilters, ReplicatorInfo, ReplicatorPushOptions,
    ReplicatorPushOptionsState, TransportPeerId,
};

use p2p::iroh::{
    best_shareable_public_addr, canonical_peer_id, format_public_listen_addrs,
    parse_canonical_peer_id, parse_public_peer_addr, IrohTransport,
};
use p2p::sync::IrohSyncCoordinator;
use p2p::topics::DefraTopic;
use p2p::P2PTransport;

const DOC_SYNC_DISPATCH_PARALLELISM: usize = 16;

/// P2P operations implementation for the iroh transport.
pub struct IrohP2PAdapter<B: Blockstore + 'static> {
    transport: IrohTransport,
    sync_coordinator: Option<Arc<IrohSyncCoordinator<B>>>,
    doc_pusher: Option<Arc<dyn TransportDocPusher>>,
    event_bus: Option<Arc<dyn events::Bus>>,
    version_syncer: Option<Arc<dyn TransportVersionSyncer>>,
    replicator_push_options: ReplicatorPushOptionsState,
    peer_addresses: Arc<HopscotchMap<String, String, RandomState>>,
    tracked_documents: Arc<HopscotchMap<String, (), RandomState>>,
    nac_checker: Option<Arc<dyn db::NodeAccessChecker>>,
    network: p2p::network::Network,
}

impl<B: Blockstore + 'static> IrohP2PAdapter<B> {
    async fn check_nac(&self, permission: acp::nac::NodePermission) -> P2PResult<()> {
        if let Some(ref checker) = self.nac_checker {
            checker
                .check_node_access(permission)
                .await
                .map_err(crate::map_nac_error)?;
        }
        Ok(())
    }

    /// Whether the caller holds `permission`, as a plain answer rather than an
    /// error.
    ///
    /// Used to resolve an authority that is carried into a state change, not to
    /// decide whether a call is allowed: a missing permission is a fact about
    /// the caller here, not a failure. A node with no access control configured
    /// holds everything, exactly as `check_nac` treats it.
    async fn holds_nac(&self, permission: acp::nac::NodePermission) -> bool {
        match self.nac_checker {
            Some(ref checker) => checker.check_node_access(permission).await.is_ok(),
            None => true,
        }
    }

    /// True when the transport already holds a live connection to `peer_id`.
    ///
    /// Comparison is in canonical id form (`canonical_peer_id`), so a base32
    /// spelling of the peer id still matches the transport's canonical-hex
    /// entries. A failed read degrades to `false`, so callers fall back to
    /// dialing exactly as they did before this check existed.
    async fn is_transport_connected(&self, peer_id: &p2p::transport::PeerId) -> bool {
        let canonical_id = canonical_peer_id(peer_id);
        self.transport
            .connected_peers()
            .await
            .map(|peers| {
                peers
                    .iter()
                    .any(|peer| canonical_peer_id(peer) == canonical_id)
            })
            .unwrap_or(false)
    }

    async fn resubscribe_tracked_document_topics(&self) {
        let doc_ids: Vec<String> = self.tracked_documents.keys().collect();
        for doc_id in &doc_ids {
            let topic = DefraTopic::document(doc_id);
            if let Err(error) = self.transport.unsubscribe(topic.clone()).await {
                tracing::debug!(doc_id = %doc_id, error = %error, "failed to drop tracked document topic before reconnect resubscribe");
            }
            if let Err(error) = self.transport.subscribe(topic).await {
                tracing::debug!(doc_id = %doc_id, error = %error, "failed to resubscribe tracked document topic after reconnect");
            }
        }
    }

    pub fn with_full_context(
        transport: IrohTransport,
        coordinator: Arc<IrohSyncCoordinator<B>>,
        doc_pusher: Arc<dyn TransportDocPusher>,
        event_bus: Arc<dyn events::Bus>,
        version_syncer: Option<Arc<dyn TransportVersionSyncer>>,
        nac_checker: Arc<dyn db::NodeAccessChecker>,
    ) -> Self {
        let network = coordinator.network();
        let tracked_documents = coordinator.followed_documents();
        Self {
            transport,
            sync_coordinator: Some(coordinator),
            doc_pusher: Some(doc_pusher),
            event_bus: Some(event_bus),
            version_syncer,
            replicator_push_options: ReplicatorPushOptionsState::default(),
            peer_addresses: Arc::new(HopscotchMap::with_hasher(RandomState::default())),
            tracked_documents,
            nac_checker: Some(nac_checker),
            network,
        }
    }

    pub fn with_replicator_push_options(mut self, options: ReplicatorPushOptions) -> Self {
        self.replicator_push_options = ReplicatorPushOptionsState::new(options);
        self
    }

    fn resolve_replication_filters(
        filters: ReplicationFilters,
        effective_collections: &[String],
        collection_cids: &[String],
    ) -> P2PResult<p2p::ReplicationFilters> {
        let mut resolved = p2p::ReplicationFilters::new();
        for (key, filter) in filters {
            let p2p_filter = if let Some(conds) = filter.conditions {
                p2p::ReplicationFilter::predicate(conds)
            } else {
                if filter.field.trim().is_empty() {
                    return Err(P2PError::invalid_input(
                        "replication filter field cannot be empty",
                    ));
                }
                if filter.value.is_null() || filter.value.is_array() || filter.value.is_object() {
                    return Err(P2PError::invalid_input(format!(
                        "replication filter for collection '{key}' must use a scalar value"
                    )));
                }
                p2p::ReplicationFilter::new(filter.field, filter.value)
            };

            let collection_id = collection_cids
                .iter()
                .position(|collection_id| collection_id == &key)
                .or_else(|| {
                    effective_collections
                        .iter()
                        .position(|collection_name| collection_name == &key)
                })
                .and_then(|index| collection_cids.get(index))
                .cloned()
                .ok_or_else(|| {
                    P2PError::invalid_input(format!(
                        "replication filter collection '{key}' was not requested"
                    ))
                })?;

            resolved.insert(collection_id, p2p_filter);
        }
        Ok(resolved)
    }

    pub fn with_replicator_push_options_state(
        mut self,
        options: ReplicatorPushOptionsState,
    ) -> Self {
        self.replicator_push_options = options;
        self
    }

    pub fn with_full_context_arc(
        transport: IrohTransport,
        coordinator: Arc<IrohSyncCoordinator<B>>,
        doc_pusher: Arc<dyn TransportDocPusher>,
        event_bus: Arc<dyn events::Bus>,
        version_syncer: Option<Arc<dyn TransportVersionSyncer>>,
        nac_checker: Arc<dyn db::NodeAccessChecker>,
    ) -> Arc<dyn P2POperations> {
        Arc::new(Self::with_full_context(
            transport,
            coordinator,
            doc_pusher,
            event_bus,
            version_syncer,
            nac_checker,
        ))
    }

    pub fn set_initial_tracked_documents(&self, docs: RapidHashSet<String>) {
        self.tracked_documents
            .extend(docs.into_iter().map(|doc_id| (doc_id, ())));
    }

    /// Transport-only adapter for tests: no coordinator, pusher, event bus, or
    /// NAC. Enough surface to exercise the connection-management paths
    /// (`connect_peer`, `add_replicator` registration) against real endpoints.
    #[cfg(test)]
    fn for_tests(transport: IrohTransport) -> Self {
        Self {
            transport,
            sync_coordinator: None,
            doc_pusher: None,
            event_bus: None,
            version_syncer: None,
            replicator_push_options: ReplicatorPushOptionsState::default(),
            peer_addresses: Arc::new(HopscotchMap::with_hasher(RandomState::default())),
            tracked_documents: Arc::new(HopscotchMap::with_hasher(RandomState::default())),
            nac_checker: None,
            network: p2p::network::Network::on(edge::testing::edge()),
        }
    }

    /// Resolve collection names to CIDs for removal, mirroring `add_replicator`.
    fn resolve_collections_for_remove(&self, collections: Vec<String>) -> Vec<String> {
        crate::collections_to_remove(self.doc_pusher.as_ref(), collections)
    }

    /// Drop every trace of a revoked peer's replication, so nothing dials it
    /// again on a timer. Mirrors the full-deletion branch of
    /// `remove_replicator` (all collections, not a subset), plus the durable
    /// retry record that survives a restart.
    ///
    /// Idempotent: a peer that was never a replicator has nothing to delete
    /// and that is not an error, which matters because revoking a peer that
    /// never replicated is a perfectly ordinary thing to do.
    async fn deregister_revoked_replicator(
        &self,
        peer_id: &p2p::transport::PeerId,
    ) -> P2PResult<()> {
        if let Some(ref coordinator) = self.sync_coordinator {
            coordinator
                .delete_replicator(peer_id)
                .await
                .map_err(|error| P2PError::transport(error.to_string()))?;
        } else {
            self.transport
                .delete_replicator(peer_id)
                .await
                .map_err(|error| P2PError::transport(error.to_string()))?;
        }

        if let Some(ref pusher) = self.doc_pusher {
            pusher
                .delete_persisted_replicator(&peer_id.to_string())
                .await?;
        }

        Ok(())
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl<B: Blockstore + 'static> P2POperations for IrohP2PAdapter<B> {
    fn bind_request(&self, context: &defra_core::RequestContext) -> Option<Arc<dyn P2POperations>> {
        Some(Arc::new(Self {
            transport: self.transport.clone(),
            sync_coordinator: self.sync_coordinator.clone(),
            doc_pusher: self.doc_pusher.clone(),
            event_bus: self.event_bus.clone(),
            version_syncer: self.version_syncer.clone(),
            replicator_push_options: self.replicator_push_options.clone(),
            peer_addresses: Arc::clone(&self.peer_addresses),
            tracked_documents: Arc::clone(&self.tracked_documents),
            nac_checker: self
                .nac_checker
                .as_ref()
                .map(|checker| db::bound_node_access_checker(Arc::clone(checker), context.clone())),
            network: self.network.clone(),
        }))
    }

    async fn replication_acknowledged(
        &self,
        peer_id: &str,
        collection_name: &str,
        doc_ids: &[String],
    ) -> P2PResult<Vec<bool>> {
        self.check_nac(acp::nac::NodePermission::P2pReplicatorList)
            .await?;
        let Some(pusher) = self.doc_pusher.as_ref() else {
            return Err(P2PError::unsupported(
                "replication acknowledgement needs a document pusher",
            ));
        };
        pusher
            .replication_acknowledged(peer_id, collection_name, doc_ids)
            .await
    }

    async fn document_heads_acknowledged(
        &self,
        peer_id: &str,
        collection_name: &str,
        doc_ids: &[String],
    ) -> P2PResult<Vec<bool>> {
        self.check_nac(acp::nac::NodePermission::P2pReplicatorList)
            .await?;
        let Some(pusher) = self.doc_pusher.as_ref() else {
            return Err(P2PError::unsupported(
                "document head acknowledgement needs a document pusher",
            ));
        };
        pusher
            .document_heads_acknowledged(peer_id, collection_name, doc_ids)
            .await
    }

    async fn sync_status(&self) -> P2PResult<serde_json::Value> {
        self.check_nac(acp::nac::NodePermission::P2pPeerInfo)
            .await?;
        let Some(coordinator) = self.sync_coordinator.as_ref() else {
            return Ok(serde_json::Value::Null);
        };
        let mut status = serde_json::to_value(coordinator.sync_status().await)
            .map_err(|error| P2PError::transport(error.to_string()))?;
        if let (Some(pusher), Some(object)) = (self.doc_pusher.as_ref(), status.as_object_mut()) {
            object.insert(
                "push_retry_markers".to_string(),
                serde_json::to_value(pusher.push_retry_marker_stats().await?)
                    .map_err(|error| P2PError::transport(error.to_string()))?,
            );
        }
        Ok(status)
    }

    async fn peer_details(&self, peer_id: &TransportPeerId) -> P2PResult<serde_json::Value> {
        self.check_nac(acp::nac::NodePermission::P2pPeerInfo)
            .await?;
        let Some(coordinator) = self.sync_coordinator.as_ref() else {
            return Ok(serde_json::Value::Null);
        };
        let peer = parse_canonical_peer_id(peer_id.as_str())
            .map_err(|error| P2PError::invalid_input(error.to_string()))?;
        let details = coordinator.peer_details(&peer).await;
        let identity = if details.history.connected || details.connection.is_some() {
            Some(self.resolve_peer_identity(peer_id).await)
        } else {
            None
        };
        let push_retries = match self.doc_pusher.as_ref() {
            Some(pusher) => pusher.push_retries_for_peer(peer_id.as_str()).await,
            None => Ok(None),
        };
        crate::peer_details::peer_details_json(details, identity, push_retries)
    }

    async fn local_peer_id(&self) -> P2PResult<String> {
        Ok(self.transport.local_peer_id().to_string())
    }

    async fn listen_addresses(&self) -> P2PResult<Vec<String>> {
        self.check_nac(acp::nac::NodePermission::P2pPeerInfo)
            .await?;
        self.transport
            .listen_addresses()
            .await
            .map(|addrs| format_public_listen_addrs(self.transport.local_peer_id(), &addrs))
            .map_err(|error| P2PError::transport(error.to_string()))
    }

    async fn shareable_address(&self) -> P2PResult<Option<String>> {
        self.check_nac(acp::nac::NodePermission::P2pPeerInfo)
            .await?;
        self.transport
            .listen_addresses()
            .await
            .map(|addrs| best_shareable_public_addr(self.transport.local_peer_id(), &addrs))
            .map_err(|error| P2PError::transport(error.to_string()))
    }

    async fn connected_peers(&self) -> P2PResult<Vec<String>> {
        self.check_nac(acp::nac::NodePermission::P2pPeerActive)
            .await?;

        let connected = self
            .transport
            .connected_peers()
            .await
            .map_err(|error| P2PError::transport(error.to_string()))?;

        let mut result = Vec::new();
        for peer in &connected {
            let peer_str = peer.to_string();
            if let Some(addr) = self.peer_addresses.get(&peer_str) {
                result.push(addr);
                continue;
            }
            result.push(peer_str);
        }
        Ok(result)
    }

    async fn resolve_peer_identity(
        &self,
        peer_id: &TransportPeerId,
    ) -> P2PResult<Option<identity::Did>> {
        self.check_nac(acp::nac::NodePermission::P2pPeerActive)
            .await?;
        let peer_id = parse_canonical_peer_id(peer_id.as_str())
            .map_err(|error| P2PError::invalid_input(error.to_string()))?;
        self.transport
            .get_peer_identity(&peer_id)
            .await
            .map_err(|error| P2PError::transport(error.to_string()))
    }

    async fn connect_peer(&self, addr: &str) -> P2PResult<()> {
        self.check_nac(acp::nac::NodePermission::P2pPeerConnect)
            .await?;

        let (peer_id, direct_addrs) = parse_public_peer_addr(addr)
            .map_err(|error| P2PError::invalid_input(error.to_string()))?;
        // Connecting to an already-connected peer is a no-op (matching Go
        // DefraDB, where libp2p `Connect` returns immediately when connected):
        // a redundant dial is not just wasted work — on Linux it can time out
        // against a healthy connection and fail the caller. Refresh the
        // address book and return.
        if self.is_transport_connected(&peer_id).await {
            self.peer_addresses
                .insert(peer_id.to_string(), addr.to_string());
            return Ok(());
        }

        let dial_timeout = if direct_addrs.is_empty() {
            std::time::Duration::from_secs(10)
        } else {
            std::time::Duration::from_secs(5)
        };

        p2p::rt::time::timeout(dial_timeout, self.transport.dial(&peer_id, direct_addrs))
            .await
            .map_err(|_| {
                P2PError::transport(format!("failed to connect: timeout dialing {peer_id}"))
            })?
            .map_err(|error| match error {
                p2p::error::Error::Unauthorized(message) => P2PError::unauthorized(message),
                error => P2PError::transport(format!("failed to connect: {error}")),
            })?;

        self.peer_addresses
            .insert(peer_id.to_string(), addr.to_string());
        self.resubscribe_tracked_document_topics().await;

        Ok(())
    }

    async fn disconnect_peer(&self, addr: &str) -> P2PResult<()> {
        self.check_nac(acp::nac::NodePermission::P2pPeerDisconnect)
            .await?;

        let (peer_id, _direct_addrs) = parse_public_peer_addr(addr)
            .map_err(|error| P2PError::invalid_input(error.to_string()))?;
        self.transport
            .disconnect(&peer_id)
            .await
            .map_err(|error| P2PError::transport(error.to_string()))?;
        self.peer_addresses.remove(&peer_id.to_string());
        Ok(())
    }

    /// Authorize a peer, which for a peer that is currently REVOKED means
    /// reversing a revocation.
    ///
    /// Ordinary admission needs `P2pPeerConnect`, as before. Lifting a
    /// revocation additionally needs `P2pPeerDisconnect`, the permission that
    /// could have imposed it: otherwise a principal provisioned only to add
    /// peers could undo a revocation it was never trusted to make, and the
    /// revocation would only be as strong as the weakest permission anyone
    /// holds.
    ///
    /// The second permission is resolved into an authority and carried down,
    /// not checked here. Deciding it here and acting on it in the endpoint
    /// would be a check against state that a concurrent revoke may already
    /// have changed; the endpoint applies the authority inside the same lock
    /// as the transition instead.
    async fn allow_peer(&self, peer_id: &TransportPeerId) -> P2PResult<()> {
        self.check_nac(acp::nac::NodePermission::P2pPeerConnect)
            .await?;
        let may_revoke = self
            .holds_nac(acp::nac::NodePermission::P2pPeerDisconnect)
            .await;

        let peer_id = parse_canonical_peer_id(peer_id.as_str())
            .map_err(|error| P2PError::invalid_input(error.to_string()))?;
        self.transport
            .allow_peer(
                &peer_id,
                p2p::iroh::AdmissionAuthority::new(true, may_revoke),
            )
            .await
            .map_err(|error| P2PError::transport(error.to_string()))
    }

    /// Bar a peer and stop this node reaching for it again.
    ///
    /// Two steps, and both are needed. `transport.deny_peer` bars the peer in
    /// the endpoint and hangs up what it holds, but a peer registered as a
    /// replicator is also something this node dials on a timer: the reconnect
    /// sweep dials exactly the registered peers missing from
    /// `connected_peers`, and hanging up is what makes it missing. Leaving the
    /// registration in place would mean a barred peer the node keeps trying to
    /// reach every couple of seconds, forever.
    ///
    /// Deregistration is deliberately destructive and is not undone by
    /// `allow_peer`: re-admitting a device restores its ability to connect,
    /// not its replication. The replicator has to be added back explicitly.
    ///
    /// The bar is applied FIRST so that a failure to deregister still leaves
    /// the peer barred rather than half-revoked, and the failure is returned
    /// rather than swallowed.
    async fn deny_peer(&self, peer_id: &TransportPeerId) -> P2PResult<()> {
        self.check_nac(acp::nac::NodePermission::P2pPeerDisconnect)
            .await?;

        let peer_id = parse_canonical_peer_id(peer_id.as_str())
            .map_err(|error| P2PError::invalid_input(error.to_string()))?;
        self.transport
            .deny_peer(&peer_id)
            .await
            .map_err(|error| P2PError::transport(error.to_string()))?;

        self.deregister_revoked_replicator(&peer_id).await
    }

    async fn notify_network_change(&self) -> P2PResult<()> {
        self.transport
            .network_change()
            .await
            .map_err(|error| P2PError::transport(error.to_string()))
    }

    async fn get_replicators(&self) -> P2PResult<Vec<ReplicatorInfo>> {
        self.check_nac(acp::nac::NodePermission::P2pReplicatorList)
            .await?;

        // #1074: report the LIVE replicator registry, not the persisted peerstore,
        // so a reconciler can observe authorization drift. The coordinator and the
        // raw transport read the same shared registry (the coordinator delegates to
        // the same transport), so both branches are equally live-authoritative;
        // persisted rows only overlay address/status metadata below.
        let p2p_infos = if let Some(ref coordinator) = self.sync_coordinator {
            coordinator
                .list_replicators()
                .await
                .map_err(|error| P2PError::transport(error.to_string()))?
        } else {
            self.transport
                .list_replicators()
                .await
                .map_err(|error| P2PError::transport(error.to_string()))?
        };
        let p2p_infos = if let Some(ref pusher) = self.doc_pusher {
            crate::merge_live_replicators_with_persisted_metadata(
                p2p_infos,
                pusher.load_persisted_replicators().await?,
            )
        } else {
            p2p_infos
        };

        Ok(p2p_infos
            .into_iter()
            .map(crate::to_http_replicator_info)
            .collect())
    }

    async fn add_replicator(
        &self,
        collections: Vec<String>,
        addr: Option<&str>,
        filters: ReplicationFilters,
        explicit_replay_capabilities: Vec<ExplicitReplayCapabilityInput>,
        expected_authorizer_did: Option<&str>,
    ) -> P2PResult<()> {
        self.check_nac(acp::nac::NodePermission::P2pReplicatorAdd)
            .await?;

        let addr_str = addr.ok_or_else(|| P2PError::invalid_input("address is required"))?;
        let (peer_id, direct_addrs) = parse_public_peer_addr(addr_str)
            .map_err(|error| P2PError::invalid_input(error.to_string()))?;

        let effective_collections = if collections.is_empty() {
            if let Some(ref pusher) = self.doc_pusher {
                pusher.list_collections()?
            } else {
                return Err(P2PError::unsupported(
                    "no database context to list collections",
                ));
            }
        } else {
            collections
        };
        let effective_collections =
            crate::with_chunk_collections(self.doc_pusher.as_ref(), effective_collections)?;

        let mut collection_cids = Vec::new();
        if let Some(ref pusher) = self.doc_pusher {
            for name in &effective_collections {
                if let Some(cid) = pusher.get_collection_id(name) {
                    collection_cids.push(cid);
                } else {
                    return Err(P2PError::not_found(format!(
                        "collection not found. Name: {name}"
                    )));
                }
            }
        } else {
            collection_cids.clone_from(&effective_collections);
        }
        let replication_filters =
            Self::resolve_replication_filters(filters, &effective_collections, &collection_cids)?;
        if !replication_filters.is_empty() {
            self.doc_pusher
                .as_ref()
                .ok_or_else(|| P2PError::unsupported("no database context to validate filters"))?
                .validate_replication_filters(&replication_filters)?;
        }

        let requested_collections: RapidHashSet<String> = collection_cids.iter().cloned().collect();
        let validated_capabilities = crate::validate_explicit_replay_capabilities(
            explicit_replay_capabilities,
            expected_authorizer_did,
            &requested_collections,
            self.transport.local_peer_id().as_str(),
            peer_id.as_str(),
        )?;
        // Same rationale as `connect_peer`: in the common pairing flow the
        // replicator is installed over an already-live connection, and a
        // redundant dial can spuriously time out (Linux). The registration and
        // initial replay below ride the existing connection; the address book
        // entry is still refreshed either way.
        if !self.is_transport_connected(&peer_id).await {
            self.transport
                .dial(&peer_id, direct_addrs)
                .await
                .map_err(|error| {
                    P2PError::transport(format!("failed to connect to replicator peer: {error}"))
                })?;
        }

        self.peer_addresses
            .insert(peer_id.to_string(), addr_str.to_string());

        let mut replicator_info = p2p::ReplicatorInfo::from_raw_with_filters(
            peer_id.to_string(),
            collection_cids.clone(),
            vec![addr_str.to_string()],
            replication_filters.clone(),
        );
        crate::set_chunk_sources(self.doc_pusher.as_ref(), &mut replicator_info)?;
        replicator_info.last_status_change = chrono::Utc::now();
        let mut replay = if let Some(pusher) = &self.doc_pusher {
            let request = crate::ReplicatorInstallRequest::new(
                replicator_info.clone(),
                effective_collections.clone(),
                &validated_capabilities,
            );
            let plan = pusher.prepare_replicator_install(&request).await?;
            Some(crate::replicator_replay::ReplayOwner::new(
                Arc::clone(pusher),
                plan,
                self.event_bus.clone(),
                self.network.clone(),
            ))
        } else {
            None
        };
        let install_generation = replay
            .as_ref()
            .and_then(|replay| replay.plan.as_ref().map(|plan| plan.id));
        self.transport
            .clear_explicit_replay_capabilities(&peer_id, &collection_cids);
        for (collection_id, capability) in validated_capabilities {
            self.transport
                .set_explicit_replay_capability(&peer_id, &collection_id, &capability)
                .map_err(|error| P2PError::invalid_input(error.to_string()))?;
        }

        if let Some(ref coordinator) = self.sync_coordinator {
            match install_generation {
                Some(generation) => coordinator
                    .create_replicator_info_at(&peer_id, replicator_info.clone(), false, generation)
                    .await
                    .map_err(|error| P2PError::transport(error.to_string()))?,
                None => coordinator
                    .create_replicator_info(&peer_id, replicator_info.clone(), false)
                    .await
                    .map_err(|error| P2PError::transport(error.to_string()))?,
            };
        } else {
            match install_generation {
                Some(generation) => self
                    .transport
                    .set_replicator_info_at(
                        &peer_id,
                        Some(replicator_info.clone()),
                        generation,
                        &collection_cids,
                    )
                    .await
                    .map_err(|error| P2PError::transport(error.to_string()))?,
                None => self
                    .transport
                    .create_replicator_info(&peer_id, replicator_info.clone())
                    .await
                    .map_err(|error| P2PError::transport(error.to_string()))?,
            };
        }

        // Re-check the bar now the records exist, and undo them if the peer was
        // revoked while this was running.
        //
        // Registering a replicator is several awaits long (validation, a dial,
        // a durable write, then the live record), and `deny_peer` is not one
        // step either: it bars the peer and then deletes its replicator state.
        // Checking admission only at the start would let a registration that
        // began before the bar finish after the deletion and put both records
        // back, leaving a revoked peer registered and the reconnect sweep
        // dialling it forever.
        //
        // Ordering makes the pair safe without a lock, the same way the accept
        // and dial paths are made safe. `deny_peer` sets the bar BEFORE it
        // deletes, so either its deletion runs after these creations and
        // removes them, or the bar was already set when this check reads it and
        // this removes them. There is no interleaving in which the records
        // survive.
        // A failed check counts as revoked, not as permission. This is the
        // last gate before a peer keeps durable replication state, so the
        // safe answer to "we could not find out" is to undo the registration
        // and make the caller retry, not to assume the peer is fine.
        let revoked = match self.transport.is_peer_revoked(&peer_id).await {
            Ok(revoked) => revoked,
            Err(error) => {
                tracing::warn!(
                    peer_id = %peer_id,
                    error = %error,
                    "could not confirm peer admission after registering its replicator; \
                     rolling the registration back"
                );
                true
            }
        };
        if revoked {
            self.deregister_revoked_replicator(&peer_id).await?;
            return Err(P2PError::invalid_input(format!(
                "peer {peer_id} is not admitted, or its admission could not be confirmed, \
                 while its replicator was being registered; the registration has been \
                 rolled back and can be retried"
            )));
        }

        if let Some(mut replay) = replay.take() {
            let Some(plan) = replay.plan.as_ref() else {
                return Err(P2PError::internal("replicator replay has no install plan"));
            };
            let collections = plan.replay.clone();
            let install_incarnation = plan.id;
            if !collections.is_empty() {
                let push_pusher =
                    Arc::clone(self.doc_pusher.as_ref().expect("replay has a pusher"));
                let push_peer = peer_id;
                let push_options = self.replicator_push_options.load();
                let push_se_key = push_options.se_encryption_key;
                let push_identity = push_options.se_identity_pubkey;
                let push_replicator = replicator_info.clone();

                tracing::info!(
                    peer_id = %push_peer,
                    replay_collections = ?collections,
                    "Replaying existing docs for collections requiring replay"
                );

                self.network.spawn(async move {
                    let result = push_pusher
                        .push_existing_docs(
                            &push_peer,
                            &collections,
                            &push_replicator,
                            push_se_key.as_ref().map(|key| key.as_slice()),
                            push_identity.as_deref(),
                            install_incarnation,
                        )
                        .await;
                    if let Err(ref error) = result {
                        tracing::error!(error = %error, "Failed to push existing docs to replicator");
                    }
                    replay
                        .complete(result.err().map(|error| error.to_string()))
                        .await;
                });
            } else {
                replay.complete(None).await;
            }
        } else {
            tracing::debug!(
                peer_id = %peer_id,
                "Replicator already exists with same collections, filters, and replay capability; skipping initial replay"
            );
            if let Some(ref bus) = self.event_bus {
                bus.publish(events::Message::replicator_completed_with_data(
                    events::ReplicatorCompletedData {
                        peer_id: peer_id.to_string(),
                        collections: effective_collections.to_vec(),
                        skipped: true,
                        error: None,
                    },
                ));
            }
        }

        Ok(())
    }

    async fn remove_replicator(
        &self,
        collections: Vec<String>,
        addr: Option<&str>,
    ) -> P2PResult<()> {
        self.check_nac(acp::nac::NodePermission::P2pReplicatorDelete)
            .await?;

        let addr_str = addr.ok_or_else(|| P2PError::invalid_input("address is required"))?;
        let (peer_id, _direct_addrs) = parse_public_peer_addr(addr_str)
            .map_err(|error| P2PError::invalid_input(error.to_string()))?;

        // Push registry is CID-keyed; resolve names symmetric with add_replicator.
        let collections = self.resolve_collections_for_remove(collections);

        if let Some(ref pusher) = self.doc_pusher {
            let removal = pusher
                .remove_persisted_replicator_collections(&peer_id.to_string(), &collections)
                .await?;
            if let Some(ref coordinator) = self.sync_coordinator {
                coordinator
                    .replace_replicator_info_at(
                        &peer_id,
                        removal.info,
                        removal.incarnation,
                        &collections,
                    )
                    .await
                    .map_err(|error| P2PError::transport(error.to_string()))?;
            } else {
                self.transport
                    .set_replicator_info_at(
                        &peer_id,
                        removal.info,
                        removal.incarnation,
                        &collections,
                    )
                    .await
                    .map_err(|error| P2PError::transport(error.to_string()))?;
            }
        } else if let Some(ref coordinator) = self.sync_coordinator {
            coordinator
                .remove_replicator_collections(&peer_id, collections)
                .await
                .map_err(|error| P2PError::transport(error.to_string()))?;
        } else if collections.is_empty() {
            self.transport
                .delete_replicator(&peer_id)
                .await
                .map_err(|error| P2PError::transport(error.to_string()))?;
        } else {
            self.transport
                .remove_replicator_collections(&peer_id, collections)
                .await
                .map_err(|error| P2PError::transport(error.to_string()))?;
        }

        if let Some(ref bus) = self.event_bus {
            bus.publish(events::Message::replicator_completed());
        }

        Ok(())
    }

    async fn get_collections(&self) -> P2PResult<Vec<String>> {
        self.check_nac(acp::nac::NodePermission::P2pCollectionList)
            .await?;

        if let Some(ref coordinator) = self.sync_coordinator {
            let collection_ids = coordinator
                .get_subscribed_collections()
                .await
                .map_err(|error| P2PError::transport(error.to_string()))?;
            if let Some(ref pusher) = self.doc_pusher {
                collection_ids
                    .into_iter()
                    .map(|collection_id| {
                        pusher.get_collection_name(&collection_id)?.ok_or_else(|| {
                            P2PError::not_found(format!(
                                "collection with ID '{collection_id}' not found"
                            ))
                        })
                    })
                    .collect()
            } else {
                Ok(collection_ids)
            }
        } else {
            Ok(Vec::new())
        }
    }

    async fn add_collections(&self, collections: Vec<String>) -> P2PResult<()> {
        self.check_nac(acp::nac::NodePermission::P2pCollectionAdd)
            .await?;

        if let Some(ref coordinator) = self.sync_coordinator {
            let topic_ids = crate::with_chunk_collections(self.doc_pusher.as_ref(), collections)?
                .into_iter()
                .map(|collection_name| {
                    if let Some(ref pusher) = self.doc_pusher {
                        pusher.get_collection_id(&collection_name).ok_or_else(|| {
                            P2PError::not_found(format!(
                                "collection not found. Name: {}",
                                collection_name
                            ))
                        })
                    } else {
                        Ok(collection_name)
                    }
                })
                .collect::<P2PResult<Vec<_>>>()?;

            coordinator
                .subscribe_collections(&topic_ids)
                .await
                .map_err(|error| P2PError::transport(error.to_string()))?;

            Ok(())
        } else {
            Err(P2PError::unsupported(
                "p2p collections functionality requires sync coordinator",
            ))
        }
    }

    async fn remove_collections(&self, collections: Vec<String>) -> P2PResult<()> {
        self.check_nac(acp::nac::NodePermission::P2pCollectionDelete)
            .await?;

        if let Some(ref coordinator) = self.sync_coordinator {
            let topic_ids = crate::with_chunk_collections(self.doc_pusher.as_ref(), collections)?
                .into_iter()
                .map(|collection_name| {
                    if let Some(ref pusher) = self.doc_pusher {
                        pusher.get_collection_id(&collection_name).ok_or_else(|| {
                            P2PError::not_found(format!(
                                "collection not found. Name: {}",
                                collection_name
                            ))
                        })
                    } else {
                        Ok(collection_name)
                    }
                })
                .collect::<P2PResult<Vec<_>>>()?;

            coordinator
                .unsubscribe_collections(&topic_ids)
                .await
                .map_err(|error| P2PError::transport(error.to_string()))?;

            Ok(())
        } else {
            Err(P2PError::unsupported(
                "p2p collections functionality requires sync coordinator",
            ))
        }
    }

    async fn get_documents(&self) -> P2PResult<Vec<P2pDocumentInfo>> {
        self.check_nac(acp::nac::NodePermission::P2pDocumentList)
            .await?;

        let mut sorted: Vec<String> = self.tracked_documents.keys().collect();
        sorted.sort();
        Ok(sorted
            .into_iter()
            .map(|doc_id| P2pDocumentInfo {
                collection: String::new(),
                doc_id,
            })
            .collect())
    }

    async fn add_documents(&self, docs: Vec<P2pDocumentRequest>) -> P2PResult<()> {
        self.check_nac(acp::nac::NodePermission::P2pDocumentAdd)
            .await?;

        let doc_ids: Vec<String> = docs.into_iter().map(|doc| doc.doc_id).collect();
        document::validate_doc_ids(&doc_ids).map_err(|_| {
            P2PError::invalid_input("malformed document ID, missing either version or cid")
        })?;

        for doc_id in &doc_ids {
            self.tracked_documents.insert(doc_id.clone(), ());
            let topic = DefraTopic::document(doc_id);
            if let Err(error) = self.transport.subscribe(topic).await {
                tracing::warn!(doc_id = %doc_id, error = %error, "Failed to subscribe to topic for document");
            }
        }

        if let Some(ref pusher) = self.doc_pusher {
            let all_docs: Vec<String> = self.tracked_documents.keys().collect();
            if let Err(error) = pusher.persist_p2p_documents(&all_docs).await {
                tracing::warn!(error = %error, "failed to persist P2P documents");
            }
        }

        Ok(())
    }

    async fn remove_documents(&self, docs: Vec<P2pDocumentRequest>) -> P2PResult<()> {
        self.check_nac(acp::nac::NodePermission::P2pDocumentDelete)
            .await?;

        let doc_ids: Vec<String> = docs.into_iter().map(|doc| doc.doc_id).collect();
        document::validate_doc_ids(&doc_ids).map_err(|_| {
            P2PError::invalid_input("malformed document ID, missing either version or cid")
        })?;

        for doc_id in &doc_ids {
            self.tracked_documents.remove(doc_id);
            let topic = DefraTopic::document(doc_id);
            if let Err(error) = self.transport.unsubscribe(topic).await {
                tracing::warn!(doc_id = %doc_id, error = %error, "Failed to unsubscribe from topic for document");
            }
        }

        if let Some(ref pusher) = self.doc_pusher {
            let all_docs: Vec<String> = self.tracked_documents.keys().collect();
            if let Err(error) = pusher.persist_p2p_documents(&all_docs).await {
                tracing::warn!(error = %error, "failed to persist P2P documents after removal");
            }
        }

        Ok(())
    }

    async fn sync_documents(
        &self,
        collection_name: &str,
        doc_ids: Vec<String>,
        timeout: Option<std::time::Duration>,
    ) -> P2PResult<()> {
        self.check_nac(acp::nac::NodePermission::P2pSyncDocuments)
            .await?;
        let pusher = self
            .doc_pusher
            .as_ref()
            .ok_or_else(|| P2PError::unsupported("no database context for sync"))?;
        pusher.validate_collection_exists(collection_name)?;

        let event_bus = self
            .event_bus
            .as_ref()
            .ok_or_else(|| P2PError::unsupported("no event bus for sync"))?;

        crate::doc_sync::sync::sync_documents(
            Arc::new(self.transport.clone()),
            event_bus.as_ref(),
            &self.network,
            doc_ids,
            timeout.unwrap_or(crate::doc_sync::DEFAULT_DOC_SYNC_TIMEOUT),
            DOC_SYNC_DISPATCH_PARALLELISM,
        )
        .await
    }

    async fn sync_branchable_collection(&self, collection_id: &str) -> P2PResult<()> {
        self.check_nac(acp::nac::NodePermission::P2pSyncBranchableCollection)
            .await?;
        let pusher = self
            .doc_pusher
            .as_ref()
            .ok_or_else(|| P2PError::unsupported("no database context for sync"))?;
        pusher.validate_branchable_collection(collection_id)?;

        let connected_peers = self.transport.connected_peers().await.map_err(|error| {
            P2PError::transport(format!("failed to get connected peers: {error}"))
        })?;
        if connected_peers.is_empty() {
            return Ok(());
        }

        let mut request = p2p::message::BranchableSyncRequest::new(collection_id.to_string());
        p2p::signing::sign_with_transport(&self.transport, &mut request).map_err(|error| {
            P2PError::internal(format!("failed to sign BranchableSync request: {error}"))
        })?;

        for peer in &connected_peers {
            let request_clone = request.clone();
            let transport = self.transport.clone();
            let peer = peer.clone();
            self.network.spawn(async move {
                if let Err(error) = transport
                    .send_branchable_sync_request(&peer, request_clone)
                    .await
                {
                    tracing::warn!(peer_id = %peer, error = %error, "failed to send BranchableSyncRequest");
                }
            });
        }

        Ok(())
    }

    async fn sync_collection_versions(&self, version_ids: Vec<String>) -> P2PResult<()> {
        self.check_nac(acp::nac::NodePermission::P2pSyncCollectionVersions)
            .await?;
        if version_ids.is_empty() {
            return Ok(());
        }
        for version_id in &version_ids {
            cid::Cid::try_from(version_id.as_str())
                .map_err(|error| P2PError::invalid_input(format!("invalid cid: {error}")))?;
        }

        let connected_peers = self.transport.connected_peers().await.map_err(|error| {
            P2PError::transport(format!("failed to get connected peers: {error}"))
        })?;
        if connected_peers.is_empty() {
            return Ok(());
        }

        let syncer = self
            .version_syncer
            .as_ref()
            .ok_or_else(|| P2PError::unsupported("version syncer required"))?
            .clone();
        self.network.spawn(async move {
            if let Err(error) = syncer.sync_versions(version_ids, connected_peers).await {
                tracing::warn!(error = %error, "version sync failed");
            }
        });

        Ok(())
    }

    async fn push_documents_to_peer(
        &self,
        peer_id: &str,
        docs: Vec<P2pDocumentRequest>,
    ) -> P2PResult<()> {
        let (peer_id, _direct_addrs) = parse_public_peer_addr(peer_id)
            .map_err(|error| P2PError::invalid_input(error.to_string()))?;
        let pusher = self
            .doc_pusher
            .as_ref()
            .ok_or_else(|| P2PError::unsupported("no database context for document push"))?;
        let pairs: Vec<(String, String)> = docs
            .into_iter()
            .map(|doc| (doc.collection, doc.doc_id))
            .collect();
        pusher
            .push_existing_docs_by_id(&peer_id, &pairs, &db::merge::SelectedPushStop::new())
            .await
    }
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};

    use bytes::Bytes;
    use cid::Cid;
    use p2p::iroh::{
        is_ticket_string, load_or_generate_secret_key, spawn_endpoint, IrohAllowlistConfig,
        IrohDiscoveryConfig, IrohEndpointConfig, IrohRelayModeConfig,
    };
    use p2p::P2PTransport;

    use super::*;

    /// The adapters under test carry no sync coordinator, so the blockstore
    /// generic is never exercised; a do-nothing implementation satisfies it.
    struct NoopBlockstore;

    #[cfg_attr(not(target_arch = "wasm32"), async_trait)]
    #[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
    impl Blockstore for NoopBlockstore {
        async fn get(&self, _cid: &Cid) -> blockstore::Result<Option<Bytes>> {
            Ok(None)
        }
        async fn put(&self, _cid: &Cid, _data: &[u8]) -> blockstore::Result<()> {
            Ok(())
        }
        async fn put_many(&self, _blocks: &[(&Cid, &[u8])]) -> blockstore::Result<()> {
            Ok(())
        }
        async fn has(&self, _cid: &Cid) -> blockstore::Result<bool> {
            Ok(false)
        }
        async fn delete(&self, _cid: &Cid) -> blockstore::Result<()> {
            Ok(())
        }
        async fn get_size(&self, _cid: &Cid) -> blockstore::Result<Option<usize>> {
            Ok(None)
        }
        async fn all_cids(&self) -> blockstore::Result<Vec<Cid>> {
            Ok(Vec::new())
        }
        fn hash_on_read(&self, _enabled: bool) {}
        async fn is_merged(&self, _cid: &Cid) -> blockstore::Result<bool> {
            Ok(false)
        }
        async fn mark_as_merged(&self, _cid: &Cid) -> blockstore::Result<()> {
            Ok(())
        }
        async fn get_unmerged(&self) -> blockstore::Result<Vec<Cid>> {
            Ok(Vec::new())
        }
    }

    fn test_endpoint_config(secret_key: iroh::SecretKey) -> IrohEndpointConfig {
        IrohEndpointConfig {
            secret_key,
            node_identity: None,
            relay_mode: IrohRelayModeConfig::Disabled,
            discovery: IrohDiscoveryConfig::Disabled,
            bind_port: None,
            bind_addr: Some(IpAddr::V4(Ipv4Addr::LOCALHOST)),
            max_concurrent_multipath_paths: None,
            allowlist: Default::default(),
        }
    }

    /// The endpoint ticket among a transport's listen addresses — the same
    /// self-contained dialable form production peers exchange.
    async fn dialable_ticket(transport: &IrohTransport) -> String {
        transport
            .listen_addresses()
            .await
            .expect("listen addrs")
            .iter()
            .map(|addr| addr.as_str())
            .find(|addr| is_ticket_string(addr))
            .expect("endpoint ticket in listen addresses")
            .to_string()
    }

    /// Base32 spelling of a canonical-hex endpoint id (iroh accepts both).
    fn base32_spelling(hex_id: &str) -> String {
        let bytes = data_encoding::HEXLOWER
            .decode(hex_id.as_bytes())
            .expect("valid hex endpoint id");
        data_encoding::BASE32_NOPAD.encode(&bytes).to_lowercase()
    }

    /// Regression for the Linux demo `pair` hang: connecting to an
    /// already-connected peer must be a no-op, not a redial. Both reconnect
    /// attempts below carry an undialable direct address (a port nothing
    /// listens on) for the connected peer — pre-fix, `connect_peer` dialed it
    /// and failed; post-fix, the live connection short-circuits the dial. The
    /// base32 spelling exercises the canonical-form comparison
    /// (`canonical_peer_id`) rather than raw string equality.
    #[nuclei::test]
    async fn connect_peer_is_noop_when_already_connected() {
        let key_a = load_or_generate_secret_key(None).await.expect("key a");
        let key_b = load_or_generate_secret_key(None).await.expect("key b");
        let (command_tx_a, _events_a, _replicators_a, _task_a) =
            spawn_endpoint(test_endpoint_config(key_a.clone()), edge::testing::edge())
                .await
                .expect("endpoint a");
        let (command_tx_b, _events_b, _replicators_b, _task_b) =
            spawn_endpoint(test_endpoint_config(key_b.clone()), edge::testing::edge())
                .await
                .expect("endpoint b");
        let transport_a = IrohTransport::new(command_tx_a, key_a);
        let transport_b = IrohTransport::new(command_tx_b, key_b);
        let adapter = IrohP2PAdapter::<NoopBlockstore>::for_tests(transport_a);

        // Establish the connection through the adapter's normal dial path.
        let dial_addr = dialable_ticket(&transport_b).await;
        adapter
            .connect_peer(&dial_addr)
            .await
            .expect("initial dial");

        let hex_id = transport_b.local_peer_id().to_string();
        adapter
            .connect_peer(&format!("{hex_id}@127.0.0.1:1"))
            .await
            .expect("reconnect to a connected peer (hex id) must be a no-op");
        adapter
            .connect_peer(&format!("{}@127.0.0.1:1", base32_spelling(&hex_id)))
            .await
            .expect("reconnect to a connected peer (base32 id) must be a no-op");
    }

    /// Negative control: the already-connected check must not blanket-accept.
    /// With no connection to the target, an undialable address still fails.
    #[nuclei::test]
    async fn connect_peer_still_dials_when_not_connected() {
        let key_a = load_or_generate_secret_key(None).await.expect("key a");
        let (command_tx_a, _events_a, _replicators_a, _task_a) =
            spawn_endpoint(test_endpoint_config(key_a.clone()), edge::testing::edge())
                .await
                .expect("endpoint a");
        let transport_a = IrohTransport::new(command_tx_a, key_a);
        let adapter = IrohP2PAdapter::<NoopBlockstore>::for_tests(transport_a);

        let phantom = load_or_generate_secret_key(None)
            .await
            .expect("phantom key")
            .public()
            .to_string();
        adapter
            .connect_peer(&format!("{phantom}@127.0.0.1:1"))
            .await
            .expect_err("dial to an unconnected, undialable peer must fail");
    }

    /// `allow_peer` mirrors `connect_peer`/`disconnect_peer`: parse the
    /// canonical peer id and delegate to the transport. Regression for the
    /// runtime-authorization path: `IrohTransport::allow_peer` is unreachable
    /// from anything above the transport unless the adapter passes it through.
    #[nuclei::test]
    async fn allow_peer_authorizes_a_peer_refused_by_the_allowlist() {
        // The endpoints' trace, shown only when the test fails: the dial below has timed out on CI.
        let _ = tracing_subscriber::fmt()
            .with_env_filter("iroh=debug,noq=info,p2p=debug,defra_p2p_adapter=debug")
            .with_test_writer()
            .try_init();
        let key_a = load_or_generate_secret_key(None).await.expect("key a");
        let key_b = load_or_generate_secret_key(None).await.expect("key b");
        let (command_tx_a, _events_a, _replicators_a, _task_a) =
            spawn_endpoint(test_endpoint_config(key_a.clone()), edge::testing::edge())
                .await
                .expect("endpoint a");

        // Endpoint b starts with an explicit allowlist that excludes a.
        let mut config_b = test_endpoint_config(key_b.clone());
        config_b.allowlist = IrohAllowlistConfig::Explicit(Default::default());
        let (command_tx_b, _events_b, _replicators_b, _task_b) =
            spawn_endpoint(config_b, edge::testing::edge())
                .await
                .expect("endpoint b");

        let transport_a = IrohTransport::new(command_tx_a, key_a);
        let transport_b = IrohTransport::new(command_tx_b, key_b);
        let adapter_a = IrohP2PAdapter::<NoopBlockstore>::for_tests(transport_a.clone());
        let adapter_b = IrohP2PAdapter::<NoopBlockstore>::for_tests(transport_b.clone());

        let dial_addr = dialable_ticket(&transport_b).await;
        // The handshake and b's refusal race: either the dial answers Ok before the close, or
        // it sees the close and says so. Both are correct, and neither waits.
        match adapter_a.connect_peer(&dial_addr).await {
            Ok(()) | Err(P2PError::Unauthorized(_)) => {}
            Err(error) => panic!("dial to a refusing peer must answer at once: {error}"),
        }

        let deadline = web_time::Instant::now() + std::time::Duration::from_millis(500);
        while web_time::Instant::now() < deadline {
            let connected = transport_b
                .connected_peers()
                .await
                .expect("endpoint b connected_peers");
            assert!(
                connected.is_empty(),
                "a peer refused by the allowlist must never appear connected"
            );
            p2p::rt::yield_now().await;
        }

        // Clear a's stale local view of the refused attempt before redialing,
        // so the next `connect_peer` cannot short-circuit on it as "already
        // connected".
        adapter_a
            .disconnect_peer(&dial_addr)
            .await
            .expect("clear stale attempt");

        let peer_a =
            TransportPeerId::new(transport_a.local_peer_id().as_str()).expect("canonical peer id");
        adapter_b
            .allow_peer(&peer_a)
            .await
            .expect("authorize a at runtime");

        adapter_a
            .connect_peer(&dial_addr)
            .await
            .expect("connect after authorization");
        transport_b
            .poll_until_connected(
                transport_a.local_peer_id(),
                std::time::Duration::from_secs(5),
            )
            .await
            .expect("endpoint b sees the authorized peer connected");
    }

    /// `add_replicator` shares the rationale: installing a replicator over an
    /// already-live connection must not redial. The undialable address proves
    /// the internal `transport.dial` is skipped; registration still succeeds
    /// and the replicator is listed.
    #[nuclei::test]
    async fn add_replicator_skips_dial_when_already_connected() {
        let key_a = load_or_generate_secret_key(None).await.expect("key a");
        let key_b = load_or_generate_secret_key(None).await.expect("key b");
        let (command_tx_a, _events_a, _replicators_a, _task_a) =
            spawn_endpoint(test_endpoint_config(key_a.clone()), edge::testing::edge())
                .await
                .expect("endpoint a");
        let (command_tx_b, _events_b, _replicators_b, _task_b) =
            spawn_endpoint(test_endpoint_config(key_b.clone()), edge::testing::edge())
                .await
                .expect("endpoint b");
        let transport_a = IrohTransport::new(command_tx_a, key_a);
        let transport_b = IrohTransport::new(command_tx_b, key_b);
        let adapter = IrohP2PAdapter::<NoopBlockstore>::for_tests(transport_a);

        let dial_addr = dialable_ticket(&transport_b).await;
        adapter
            .connect_peer(&dial_addr)
            .await
            .expect("initial dial");

        // Undialable address for the connected peer: with no doc pusher the
        // provided collection tokens are used as-is, and with no coordinator
        // the replicator registers at the transport.
        let undialable = format!("{}@127.0.0.1:1", transport_b.local_peer_id());
        adapter
            .add_replicator(
                vec!["Collection1".to_string()],
                Some(&undialable),
                ReplicationFilters::new(),
                Vec::new(),
                None,
            )
            .await
            .expect("add_replicator over a live connection must not redial");

        let replicators = adapter.get_replicators().await.expect("list replicators");
        assert!(
            replicators
                .iter()
                .any(|r| r.id.as_deref() == Some(transport_b.local_peer_id().as_str())),
            "replicator registered without a redial: {replicators:?}"
        );
    }

    /// #1299, against a real transport: with a peer that never replies, iroh's
    /// send awaits a reply that never comes and fails, so nothing reached any
    /// peer and the sync must report an error.
    ///
    /// The peer is made unresponsive by dropping its `DocSyncRequest` event —
    /// and with it the reply token, the peer's half of the bidirectional
    /// stream. That resets the stream, so the sender's await fails in
    /// milliseconds rather than waiting out iroh's 30s request-response
    /// timeout, which keeps this runnable by default.
    ///
    /// This fails if iroh's send ever becomes fire-and-forget like libp2p's: a
    /// one-way send ignores what the peer does with the stream and returns
    /// `Ok`, which would turn this sync into a silent success.
    #[nuclei::test]
    async fn doc_sync_with_unresponsive_peer_errors() {
        let key_a = load_or_generate_secret_key(None).await.expect("key a");
        let key_b = load_or_generate_secret_key(None).await.expect("key b");
        let (command_tx_a, _events_a, _replicators_a, _task_a) =
            spawn_endpoint(test_endpoint_config(key_a.clone()), edge::testing::edge())
                .await
                .expect("endpoint a");
        let (command_tx_b, mut events_b, _replicators_b, _task_b) =
            spawn_endpoint(test_endpoint_config(key_b.clone()), edge::testing::edge())
                .await
                .expect("endpoint b");
        let transport_a = IrohTransport::new(command_tx_a, key_a);
        let transport_b = IrohTransport::new(command_tx_b, key_b);

        let adapter = IrohP2PAdapter::<NoopBlockstore> {
            transport: transport_a,
            sync_coordinator: None,
            doc_pusher: Some(crate::doc_sync::test_support::StubPusher::arc()),
            event_bus: Some(Arc::new(events::ChannelBus::default())),
            version_syncer: None,
            replicator_push_options: ReplicatorPushOptionsState::default(),
            peer_addresses: Arc::new(HopscotchMap::with_hasher(RandomState::default())),
            tracked_documents: Arc::new(HopscotchMap::with_hasher(RandomState::default())),
            nac_checker: None,
            network: p2p::network::Network::on(edge::testing::edge()),
        };

        // Endpoint B has no coordinator behind it, so it accepts the doc-sync
        // request at the transport layer and never produces a reply or a merge.
        // Dropping each event drops the reply token with it.
        let drain_b = p2p::rt::spawn(async move { while events_b.recv().await.is_some() {} });

        let dial_addr = dialable_ticket(&transport_b).await;
        adapter.connect_peer(&dial_addr).await.expect("dial b");

        let result = p2p::rt::time::timeout(
            std::time::Duration::from_secs(10),
            adapter.sync_documents("Users", vec!["bae-does-not-matter".to_string()], None),
        )
        .await
        .expect("sync must fail on the reset stream, not wait out the 30s response timeout");
        drain_b.abort();

        let error = result.expect_err("no request reached a peer, so sync must fail");
        assert!(
            error
                .to_string()
                .contains("no doc-sync request could be sent"),
            "expected a no-send error, got: {error}"
        );
    }
}
