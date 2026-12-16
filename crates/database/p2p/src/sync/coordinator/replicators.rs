//! Replicator management for the sync coordinator.

use blockstore::Blockstore;

use super::result_types::{CreateReplicatorResult, LoadReplicatorsResult};
use super::SyncCoordinator;
use crate::error::Result;
use crate::replicator::{ReplicationFilters, ReplicatorInfo};
use crate::transport::{P2PTransport, PeerId};

impl<B, T> SyncCoordinator<B, T>
where
    B: Blockstore + 'static,
    T: P2PTransport,
{
    /// Set (add/update) a replicator for the specified collections.
    pub async fn create_replicator(
        &self,
        peer_id: &PeerId,
        collections: Vec<String>,
        auto_subscribe: bool,
    ) -> Result<CreateReplicatorResult> {
        let info = ReplicatorInfo::from_raw(peer_id.to_string(), collections, Vec::new());
        self.create_replicator_info(peer_id, info, auto_subscribe)
            .await
    }

    /// Set (add/update) a replicator with per-collection filters.
    pub async fn create_replicator_with_filters(
        &self,
        peer_id: &PeerId,
        collections: Vec<String>,
        filters: ReplicationFilters,
        auto_subscribe: bool,
    ) -> Result<CreateReplicatorResult> {
        let info = ReplicatorInfo::from_raw_with_filters(
            peer_id.to_string(),
            collections,
            Vec::new(),
            filters,
        );
        self.create_replicator_info(peer_id, info, auto_subscribe)
            .await
    }

    /// Set (add/update) a replicator from a full metadata record.
    pub async fn create_replicator_info(
        &self,
        peer_id: &PeerId,
        mut info: ReplicatorInfo,
        auto_subscribe: bool,
    ) -> Result<CreateReplicatorResult> {
        info.id = peer_id.to_string();
        let collections = info.collections.clone();
        self.runtime
            .transport
            .create_replicator_info(peer_id, info.clone())
            .await?;

        let filtered_collections: Vec<String> = info.filters.keys().cloned().collect();
        self.register_replicator_access(info);

        if !filtered_collections.is_empty() {
            if let Ok(subscribed) = self.get_subscribed_collections().await {
                let bypassed: Vec<&String> = filtered_collections
                    .iter()
                    .filter(|collection_id| subscribed.contains(collection_id))
                    .collect();
                if !bypassed.is_empty() {
                    tracing::warn!(
                        peer_id = %peer_id,
                        collections = ?bypassed,
                        "filtered replicator added for collection(s) this node also gossip-subscribes; \
                         filtered replication is push-path selectivity, not an access boundary \
                         (subscribed peers receive all documents) — use ACP/encryption for confidentiality"
                    );
                }
            }
        }

        let mut result = CreateReplicatorResult {
            subscribed: Vec::new(),
            failed_subscriptions: Vec::new(),
        };

        if auto_subscribe {
            for collection_id in &collections {
                if self
                    .access
                    .replicators
                    .is_filtered_replicator(collection_id, peer_id.as_str())
                {
                    continue;
                }
                match self.subscribe_collection(collection_id).await {
                    Ok(_) => {
                        result.subscribed.push(collection_id.clone());
                    }
                    Err(e) => {
                        tracing::warn!(
                            collection_id = %collection_id,
                            error = %e,
                            "Failed to auto-subscribe to collection for replicator"
                        );
                        result
                            .failed_subscriptions
                            .push((collection_id.clone(), e.to_string()));
                    }
                }
            }
        }

        if result.has_failures() {
            tracing::warn!(
                peer_id = %peer_id,
                subscribed = ?result.subscribed,
                failed = ?result.failed_subscriptions,
                "Create replicator with subscription failures"
            );
        } else {
            tracing::info!(
                peer_id = %peer_id,
                collections = ?collections,
                "Created replicator"
            );
        }

        Ok(result)
    }

    /// Set a replicator from the exact record a peerstore transaction wrote at
    /// `generation`, so an older mutation finishing later cannot undo it.
    pub async fn create_replicator_info_at(
        &self,
        peer_id: &PeerId,
        mut info: ReplicatorInfo,
        auto_subscribe: bool,
        generation: u64,
    ) -> Result<CreateReplicatorResult> {
        info.id = peer_id.to_string();
        if let Some(existing) = self.runtime.transport.get_replicator(peer_id).await? {
            info.status = existing.status;
            info.last_status_change = existing.last_status_change;
        }
        let collections = info.collections.clone();
        self.runtime
            .transport
            .set_replicator_info_at(peer_id, Some(info.clone()), generation, None)
            .await?;

        let filtered_collections: Vec<String> = info.filters.keys().cloned().collect();
        if !self
            .access
            .replicators
            .set_replicator_info_at(info, generation)
            .is_applied()
        {
            return Ok(CreateReplicatorResult {
                subscribed: Vec::new(),
                failed_subscriptions: Vec::new(),
            });
        }

        if !filtered_collections.is_empty() {
            if let Ok(subscribed) = self.get_subscribed_collections().await {
                let bypassed: Vec<&String> = filtered_collections
                    .iter()
                    .filter(|collection_id| subscribed.contains(collection_id))
                    .collect();
                if !bypassed.is_empty() {
                    tracing::warn!(
                        peer_id = %peer_id,
                        collections = ?bypassed,
                        "filtered replicator added for collection(s) this node also gossip-subscribes; \
                         filtered replication is push-path selectivity, not an access boundary \
                         (subscribed peers receive all documents) — use ACP/encryption for confidentiality"
                    );
                }
            }
        }

        let mut result = CreateReplicatorResult {
            subscribed: Vec::new(),
            failed_subscriptions: Vec::new(),
        };
        if auto_subscribe {
            for collection_id in &collections {
                if self
                    .access
                    .replicators
                    .is_filtered_replicator(collection_id, peer_id.as_str())
                {
                    continue;
                }
                match self.subscribe_collection(collection_id).await {
                    Ok(_) => {
                        // A newer removal can commit and apply while this add
                        // was subscribing: the topic then belongs to a
                        // collection the accepted record no longer names, and
                        // keeping it would report a subscription this peer's
                        // replicator no longer justifies.
                        if !self.access.replicators.names_collection_at(
                            collection_id,
                            peer_id.as_str(),
                            generation,
                        ) {
                            self.undo_superseded_subscription(collection_id).await;
                            continue;
                        }
                        result.subscribed.push(collection_id.clone());
                    }
                    Err(error) => {
                        tracing::warn!(
                            collection_id = %collection_id,
                            error = %error,
                            "Failed to auto-subscribe to collection for replicator"
                        );
                        result
                            .failed_subscriptions
                            .push((collection_id.clone(), error.to_string()));
                    }
                }
            }
        }
        Ok(result)
    }

    /// Drop a topic whose subscription a newer replicator change superseded,
    /// unless another live replicator still names its collection: the topic is
    /// shared, and only the last replicator naming it may take it away.
    async fn undo_superseded_subscription(&self, collection_id: &str) {
        tracing::debug!(
            collection_id = %collection_id,
            "Undoing an auto-subscription a newer replicator change superseded"
        );
        self.unsubscribe_orphaned_collections(&[collection_id.to_owned()])
            .await;
    }

    /// Apply the exact disk record left by a removal committed at `generation`.
    /// `removed_collections` is the complete set that transaction removed, or
    /// an empty list when the caller is removing every collection and has no
    /// prior record to name. `remaining` is every collection the row keeps on
    /// disk, even when `info` is `None` because it could not be paired.
    pub async fn replace_replicator_info_at(
        &self,
        peer_id: &PeerId,
        info: Option<ReplicatorInfo>,
        remaining: Vec<String>,
        generation: u64,
        removed_collections: &[String],
    ) -> Result<()> {
        let transport_displaced = self
            .runtime
            .transport
            .set_replicator_info_at(peer_id, info.clone(), generation, Some(remaining))
            .await?;
        let update = match info {
            Some(info) => self
                .access
                .replicators
                .set_replicator_info_at(info, generation),
            None => self
                .access
                .replicators
                .remove_peer_at(peer_id.as_str(), generation),
        };

        // The transaction's deleted row names what it owned on disk. The live
        // entry this same fenced update displaced names what was live, which
        // can differ: an add committed on disk and not yet applied live, or a
        // row that could not be decoded. Both are candidates; the orphan check
        // keeps any a live replicator still names. The displaced entry is
        // taken from the update rather than read again so a newer entry cannot
        // supply it. A transport that shares this registry (pinc) applied the
        // update first, so its displaced record is the one that holds it.
        let displaced = update.into_displaced().or(transport_displaced);
        match displaced {
            Some(displaced) => {
                let mut candidates = displaced.collections;
                for collection_id in removed_collections {
                    if !candidates.contains(collection_id) {
                        candidates.push(collection_id.clone());
                    }
                }
                self.unsubscribe_orphaned_collections(&candidates).await;
            }
            None => {
                self.unsubscribe_orphaned_collections(removed_collections)
                    .await;
            }
        }
        Ok(())
    }

    /// Delete a replicator.
    pub async fn delete_replicator(&self, peer_id: &PeerId) -> Result<()> {
        let removed_collections = match self.runtime.transport.get_replicator(peer_id).await? {
            Some(info) => info.collections,
            None => Vec::new(),
        };

        self.runtime.transport.delete_replicator(peer_id).await?;
        self.access.replicators.remove_peer(peer_id.as_str());
        tracing::info!(peer_id = %peer_id, "Deleted replicator");

        self.unsubscribe_orphaned_collections(&removed_collections)
            .await;

        Ok(())
    }

    /// Remove specific collections from a replicator.
    pub async fn remove_replicator_collections(
        &self,
        peer_id: &PeerId,
        collections: Vec<String>,
    ) -> Result<bool> {
        if collections.is_empty() {
            let removed_collections = match self.runtime.transport.get_replicator(peer_id).await? {
                Some(info) => info.collections,
                None => Vec::new(),
            };

            self.runtime.transport.delete_replicator(peer_id).await?;
            self.access.replicators.remove_peer(peer_id.as_str());
            tracing::info!(peer_id = %peer_id, "Deleted replicator (empty collections = delete all)");

            self.unsubscribe_orphaned_collections(&removed_collections)
                .await;

            return Ok(true);
        }

        let fully_deleted = self
            .runtime
            .transport
            .remove_replicator_collections(peer_id, collections.clone())
            .await?;

        for collection_id in &collections {
            self.access
                .replicators
                .remove_replicator(collection_id, peer_id.as_str());
        }

        if fully_deleted {
            tracing::info!(
                peer_id = %peer_id,
                collections = ?collections,
                "Replicator fully deleted (no collections remain after removal)"
            );
        } else {
            tracing::info!(
                peer_id = %peer_id,
                collections = ?collections,
                "Removed collections from replicator (replicator still has other collections)"
            );
        }

        self.unsubscribe_orphaned_collections(&collections).await;

        Ok(fully_deleted)
    }

    /// Unsubscribe from collection topics that no longer have any replicators.
    async fn unsubscribe_orphaned_collections(&self, collections: &[String]) {
        for collection_id in collections {
            if !self.collection_is_replicated(collection_id).await {
                self.release_orphaned_collection(collection_id).await;
            }
        }
    }

    /// Take away the subscription of a collection no live replicator named
    /// when it was checked, and hand it back when a replicator registered for
    /// the collection meanwhile.
    ///
    /// An add can apply between that check and the unsubscribe committing. The
    /// add registers its peer before it returns, so reading the registry again
    /// after the commit sees it, and the subscription this cleanup took away is
    /// put back. What it took away is the durable subscription it found before
    /// unsubscribing, or a topic the transport removed; a collection that had
    /// neither stays unsubscribed, as adds that do not auto-subscribe never
    /// asked for one. A removal of that add's peer can apply and finish its own
    /// cleanup before the restore commits, so the owner is read once more after
    /// the restore and the subscription is taken away again when it is gone. A
    /// removal applying after that read runs its cleanup after the restore
    /// committed, and finds the subscription itself.
    async fn release_orphaned_collection(&self, collection_id: &str) {
        loop {
            let desired = match self.is_collection_subscribed(collection_id).await {
                Ok(desired) => desired,
                Err(e) => {
                    tracing::warn!(
                        collection_id = %collection_id,
                        error = %e,
                        "Failed to read whether an orphaned collection is subscribed; \
                         going by the transport's answer alone"
                    );
                    false
                }
            };
            // The durable removal commits before the transport is called, so
            // a failed or timed-out transport call still owes the re-check.
            let removed = match self.unsubscribe_collection(collection_id).await {
                Ok(removed) => removed,
                Err(e) => {
                    tracing::warn!(
                        collection_id = %collection_id,
                        error = %e,
                        "Failed to unsubscribe from orphaned collection"
                    );
                    false
                }
            };
            if !(desired || removed) || !self.collection_is_replicated(collection_id).await {
                return;
            }
            tracing::debug!(
                collection_id = %collection_id,
                "A replicator registered while the orphan was unsubscribed; restoring the subscription"
            );
            if let Err(e) = self.subscribe_collection(collection_id).await {
                tracing::warn!(
                    collection_id = %collection_id,
                    error = %e,
                    "Failed to restore a subscription an add registered for"
                );
            }
            if self.collection_is_replicated(collection_id).await {
                return;
            }
        }
    }

    /// Whether any live replicator names `collection_id`. A registry that
    /// cannot be read answers yes, which keeps a subscription.
    async fn collection_is_replicated(&self, collection_id: &str) -> bool {
        match self.runtime.transport.list_replicators().await {
            Ok(replicators) => replicators
                .iter()
                .any(|replicator| replicator.collections.iter().any(|id| id == collection_id)),
            Err(error) => {
                tracing::warn!(
                    collection_id = %collection_id,
                    error = %error,
                    "Failed to list replicators; keeping the collection's subscription"
                );
                true
            }
        }
    }

    /// Get all registered replicators.
    pub async fn list_replicators(&self) -> Result<Vec<ReplicatorInfo>> {
        self.runtime.transport.list_replicators().await
    }

    /// Get replicator info for a specific peer.
    pub async fn get_replicator(&self, peer_id: &PeerId) -> Result<Option<ReplicatorInfo>> {
        self.runtime.transport.get_replicator(peer_id).await
    }

    /// Load replicators from stored ReplicatorInfo records.
    pub async fn load_replicators(
        &self,
        infos: &[ReplicatorInfo],
        auto_subscribe: bool,
    ) -> LoadReplicatorsResult {
        let mut result = LoadReplicatorsResult::default();

        for info in infos {
            let peer_id_str = info.peer_id_str();
            if peer_id_str.is_empty() {
                result.skipped_invalid_ids.push(peer_id_str.to_string());
                continue;
            }

            let peer_id = PeerId::new(peer_id_str.to_string());
            match self
                .create_replicator_info(&peer_id, info.clone(), auto_subscribe)
                .await
            {
                Ok(set_result) => {
                    result.loaded += 1;
                    result
                        .failed_subscriptions
                        .extend(set_result.failed_subscriptions);
                }
                Err(e) => {
                    tracing::error!(
                        peer_id = %peer_id,
                        error = %e,
                        "Failed to load replicator"
                    );
                    result.failed.push((peer_id.to_string(), e.to_string()));
                }
            }
        }

        if result.failed.is_empty() && result.skipped_invalid_ids.is_empty() {
            tracing::info!(
                loaded = result.loaded,
                auto_subscribe = auto_subscribe,
                "Loaded replicators from storage"
            );
        } else {
            tracing::warn!(
                loaded = result.loaded,
                skipped = result.skipped_invalid_ids.len(),
                failed = result.failed.len(),
                failed_subscriptions = result.failed_subscriptions.len(),
                auto_subscribe = auto_subscribe,
                "Loaded replicators from storage with some failures"
            );
        }

        result
    }

    fn register_replicator_access(&self, info: ReplicatorInfo) {
        self.access.replicators.set_replicator_info(info);
    }
}
