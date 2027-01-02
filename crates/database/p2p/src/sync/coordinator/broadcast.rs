//! Broadcasting local updates to the network.
//!
//! Replicator pushes are admitted into the bounded push backlog as compact
//! job specs; the fixed worker pool (`push_worker`) authorizes rooted CAR, signs, and
//! sends. Admission happens before any task is spawned or payload captured,
//! so outbound resident state stays bounded under sustained writes (#1099).

use bytes::Bytes;
use cid::Cid;
use serde_json::Value as JsonValue;
use std::sync::Arc;

use super::push_worker::{report_observed_head, report_push_failure};
use super::SyncCoordinator;
use crate::error::Result;
use crate::message::{PushSEArtifactsRequest, SEArtifact};
use crate::replicator::Admission;
use crate::sync::broadcaster::Broadcaster;
use crate::sync::push_backlog::{EnqueueOutcome, PushJobSpec};
use crate::sync::BroadcastResult;
use crate::transport::{P2PTransport, PeerId};

struct PendingPush {
    cid: Cid,
    block: Bytes,
    doc_id: String,
    collection_id: String,
    creator: String,
    document: Option<Arc<JsonValue>>,
    // The collection whose filter decides this head. For a chunk, its parent's.
    decided_in: String,
}

impl SyncCoordinator {
    async fn list_replicators_for_push(&self) -> Result<Vec<crate::replicator::ReplicatorInfo>> {
        if self.runtime.shutdown.is_shutting_down() {
            return Err(crate::error::Error::DurableHeadMarker(
                "coordinator is shutting down".to_string(),
            ));
        }

        self.runtime
            .transport
            .list_replicators()
            .await
            .map_err(|error| {
                crate::error::Error::DurableHeadMarker(format!(
                    "failed to enumerate durable replicators: {error}"
                ))
            })
    }

    /// Admit one replicator push into the bounded backlog. Overflow is an
    /// explicit outcome: it is counted, logged, and handed to the persisted
    /// retry ladder — never a silent drop and never another waiting task.
    async fn enqueue_replicator_push(&self, job: PushJobSpec) {
        let peer_id = job.peer_id.clone();
        let doc_id = job.doc_id.clone();
        let collection_id = job.collection_id.clone();
        let root_cid = job.root_cid;
        let head_priority = job.head_priority();
        let outcome = self.runtime.push_backlog.try_enqueue(job.clone()).await;
        match outcome {
            EnqueueOutcome::Enqueued => {}
            EnqueueOutcome::Coalesced | EnqueueOutcome::RetiredStale => {}
            EnqueueOutcome::RejectedItems | EnqueueOutcome::RejectedBytes => {
                tracing::warn!(
                    peer_id = %peer_id,
                    doc_id = %doc_id,
                    collection_id = %collection_id,
                    outcome = ?outcome,
                    "Outbound push backlog full; deferring push to persisted retry"
                );
                let _ = report_push_failure(
                    &self.runtime.failure_tx,
                    &peer_id,
                    doc_id,
                    collection_id,
                    Some(root_cid),
                    head_priority,
                )
                .await;
            }
            EnqueueOutcome::Closed => {
                tracing::debug!(
                    peer_id = %peer_id,
                    doc_id = %doc_id,
                    "Skipping replicator push because the backlog is closed"
                );
            }
        }
    }

    /// Membership only: a replicator with no collections replicates none, as
    /// Go's per-collection push map (internal/db/p2p/p2p.go) never lists it.
    fn replicator_in_collection(
        rep: &crate::replicator::ReplicatorInfo,
        collection_id: &str,
    ) -> bool {
        rep.collections.iter().any(|id| id == collection_id)
    }

    fn peer_id_for_replicator(rep: &crate::replicator::ReplicatorInfo) -> Option<PeerId> {
        let peer_id_str = rep.peer_id_str();
        if peer_id_str.is_empty() {
            None
        } else {
            Some(PeerId::new(peer_id_str.to_string()))
        }
    }

    /// Broadcast a local update to the network.
    pub async fn broadcast_local_update(
        &self,
        cid: &Cid,
        block: &[u8],
        doc_id: &str,
        collection_id: &str,
    ) -> Result<BroadcastResult> {
        self.broadcast_local_update_with_creator(cid, block, doc_id, collection_id, None)
            .await
    }

    /// Rate-limit broadcast failure summary logs independently per coordinator
    /// and per severity (expected transport/topic failures vs unexpected
    /// internal errors), returning `Some(suppressed)` when a summary should
    /// be emitted.
    pub fn admit_broadcast_failure_log(
        &self,
        expected: bool,
        window: std::time::Duration,
    ) -> Option<u64> {
        self.runtime.broadcast_failure_gates.admit(expected, window)
    }

    async fn has_connected_peers(&self) -> Result<bool> {
        if self.access.peer_state.has_connected_peers() {
            return Ok(true);
        }
        let peers = self
            .network()
            .timeout(
                self.runtime.broadcast_wait_deadline,
                self.runtime.transport.connected_peers(),
            )
            .await??;
        Ok(!peers.is_empty())
    }

    /// Broadcast a local update with an optional creator override.
    ///
    /// When `creator_override` is Some, the PushLog Creator field uses the
    /// given DID instead of this node's PeerId. This enables ACP owner
    /// registration on the receiving node during merge.
    pub async fn broadcast_local_update_with_creator(
        &self,
        cid: &Cid,
        block: &[u8],
        doc_id: &str,
        collection_id: &str,
        creator_override: Option<&str>,
    ) -> Result<BroadcastResult> {
        if self.collection_is_local(collection_id).await? {
            tracing::debug!(collection_id, "Skipping gossip for local-only collection");
            return Ok(BroadcastResult::LocalOnly);
        }
        if !self.has_connected_peers().await? {
            return Ok(BroadcastResult::NoSubscribers);
        }
        let creator = creator_override.unwrap_or(&self.access.local_peer_id);
        let mut broadcast =
            Broadcaster::create_broadcast(cid, block, doc_id, collection_id, creator);
        // Carry and sign the publisher so a receiver authenticates the DAG
        // owner however the hint reached it: a receiver connected to the
        // owner recovers from it, and one that is not rejects the hint.
        broadcast.source_peer_id = Some(self.access.local_peer_id.clone());
        broadcast.source_public_key =
            Some(self.runtime.transport.local_public_key_proto().to_vec());
        let origin_bytes = broadcast.origin_signing_bytes()?;
        broadcast.origin_signature = Some(self.runtime.transport.sign(&origin_bytes)?);
        let broadcaster = self.runtime.broadcaster.clone();
        let publish_document_topics = self.runtime.publish_document_topics;
        // Go announces a write once, when it commits, to the peers subscribed
        // to its topics then (internal/db/p2p/p2p.go SendUpdate). With no
        // subscriber there is no one to coalesce for, and holding the write
        // for the window would hand it to a peer that subscribes meanwhile,
        // which Go never does (#2841). A connected peer is not yet a
        // subscriber: its subscription lands 90 to 130 ms later.
        let peers = &self.access.peer_state;
        let has_subscriber = peers.has_subscriber(collection_id)
            || (publish_document_topics && !doc_id.is_empty() && peers.has_subscriber(doc_id));
        if !has_subscriber {
            let Some(_slot) = self.publish_slot().await else {
                return Err(crate::error::Error::TopicPublish(
                    crate::error::BROADCAST_SLOT_ELAPSED.to_string(),
                ));
            };
            return broadcaster
                .broadcast_update_with_policy(&broadcast, publish_document_topics)
                .await;
        }
        // The slot is taken after the coalescing window, only for the publish:
        // held across the window, 32 slots capped gossip near 128/s (#2489).
        self.runtime
            .broadcast_coalescer
            .run(broadcast, move |latest| async move {
                if !self
                    .has_connected_peers()
                    .await
                    .map_err(crate::sync::broadcast_coalescer::CoalescedError::from)?
                {
                    return Ok(BroadcastResult::NoSubscribers);
                }
                let Some(_slot) = self.publish_slot().await else {
                    return Err(
                        crate::sync::broadcast_coalescer::CoalescedError::TopicPublish(
                            crate::error::BROADCAST_SLOT_ELAPSED.to_string(),
                        ),
                    );
                };
                broadcaster
                    .broadcast_update_with_policy(&latest, publish_document_topics)
                    .await
                    .map_err(Into::into)
            })
            .await
            .map_err(Into::into)
    }

    /// Announce one current head block to replicator peers. The receiver pulls
    /// missing linked blocks through the rooted CAR path.
    pub async fn push_to_replicators(
        &self,
        cid: &Cid,
        block: &[u8],
        doc_id: &str,
        collection_id: &str,
    ) -> Result<()> {
        self.push_to_replicators_with_creator(cid, block, doc_id, collection_id, None)
            .await
    }

    /// Announce one current head with an optional creator override.
    pub async fn push_to_replicators_with_creator(
        &self,
        cid: &Cid,
        block: &[u8],
        doc_id: &str,
        collection_id: &str,
        creator_override: Option<&str>,
    ) -> Result<()> {
        if self.collection_is_local(collection_id).await? {
            tracing::debug!(
                collection_id,
                "Skipping replicator push for local-only collection"
            );
            return Ok(());
        }
        let creator = creator_override.unwrap_or(&self.access.local_peer_id);
        self.admit_replicator_push(PendingPush {
            cid: *cid,
            block: Bytes::copy_from_slice(block),
            doc_id: doc_id.to_string(),
            collection_id: collection_id.to_string(),
            creator: creator.to_string(),
            document: None,
            decided_in: collection_id.to_string(),
        })
        .await
    }

    /// Push a committed document update to replicators using document JSON to
    /// evaluate filtered peers. Matching peers receive the same bounded head
    /// hint and pull missing dependencies through selective CAR.
    pub async fn push_document_to_replicators_with_creator(
        &self,
        cid: &Cid,
        block: &[u8],
        doc_id: &str,
        collection_id: &str,
        document: &JsonValue,
        creator_override: Option<&str>,
    ) -> Result<()> {
        if self.collection_is_local(collection_id).await? {
            tracing::debug!(
                collection_id,
                "Skipping document push for local-only collection"
            );
            return Ok(());
        }
        let creator = creator_override.unwrap_or(&self.access.local_peer_id);
        crate::model_trace!(Commit {
            doc: doc_id,
            head: cid.to_string(),
            parents: crate::model_trace::parents_of(block),
        });
        self.admit_replicator_push(PendingPush {
            cid: *cid,
            block: Bytes::copy_from_slice(block),
            doc_id: doc_id.to_string(),
            collection_id: collection_id.to_string(),
            creator: creator.to_string(),
            document: Some(Arc::new(document.clone())),
            decided_in: collection_id.to_string(),
        })
        .await
    }

    /// Push a head that follows a parent, such as a `@chunk` chunk. Its own
    /// fields can't match the parent's filter, so the parent's decide it.
    #[allow(clippy::too_many_arguments)]
    pub async fn push_followed_document_to_replicators_with_creator(
        &self,
        cid: &Cid,
        block: &[u8],
        doc_id: &str,
        collection_id: &str,
        parent_collection_id: &str,
        parent_document: Option<&Arc<JsonValue>>,
        creator_override: Option<&str>,
    ) -> Result<()> {
        if self.collection_is_local(collection_id).await?
            || self.collection_is_local(parent_collection_id).await?
        {
            tracing::debug!(
                collection_id,
                parent_collection_id,
                "Skipping followed push for local-only collection"
            );
            return Ok(());
        }
        let creator = creator_override.unwrap_or(&self.access.local_peer_id);
        crate::model_trace!(Commit {
            doc: doc_id,
            head: cid.to_string(),
            parents: crate::model_trace::parents_of(block),
        });
        self.admit_replicator_push(PendingPush {
            cid: *cid,
            block: Bytes::copy_from_slice(block),
            doc_id: doc_id.to_string(),
            collection_id: collection_id.to_string(),
            creator: creator.to_string(),
            document: parent_document.cloned(),
            decided_in: parent_collection_id.to_string(),
        })
        .await
    }

    async fn admit_replicator_push(&self, push: PendingPush) -> Result<()> {
        if self.collection_is_local(&push.collection_id).await?
            || self.collection_is_local(&push.decided_in).await?
        {
            return Ok(());
        }
        // Register every peer/scope obligation before queueing. The bounded
        // backlog owns newest-head coalescing; a second debounce owner here
        // would hold every local commit open even with no replication peers.
        // Register the observed head before enqueueing so its generation can
        // fence any later ACK against a newer update to the same scope.
        // Each peer's registration stands alone: a removed, re-added or
        // failing replicator must not cost the other peers their obligation.
        // Submitting them together lets the recorder commit them concurrently
        // and share WAL syncs across peers (#3471).
        let mut jobs = self.push_jobs(&push).await?;
        let generations = futures::future::join_all(
            jobs.iter()
                .map(|job| report_observed_head(&self.runtime.failure_tx, job)),
        )
        .await;
        let mut unregistered = Vec::new();
        for (job, generation) in jobs.iter_mut().zip(generations) {
            let Some(generation) = generation else {
                crate::model_trace!(RegFail {
                    doc: &push.doc_id,
                    receiver: job.peer_id.as_str(),
                    head: push.cid.to_string(),
                    dropped: Vec::new(),
                });
                self.runtime.push_backlog.record_head_hint_failure(
                    crate::sync::push_backlog::HeadHintFailureReason::Local,
                );
                tracing::error!(
                    peer_id = %job.peer_id,
                    collection_id = %job.collection_id,
                    doc_id = %job.doc_id,
                    "Committed head has no durable sender marker"
                );
                unregistered.push(format!(
                    "peer {} scope {}/{}",
                    job.peer_id, job.collection_id, job.doc_id
                ));
                continue;
            };
            crate::model_trace!(Register {
                doc: &push.doc_id,
                receiver: job.peer_id.as_str(),
                head: push.cid.to_string(),
            });
            job.marker_generation = Some(generation);
        }

        for job in jobs {
            if job.marker_generation.is_some() {
                self.enqueue_replicator_push(job).await;
            }
        }
        if unregistered.is_empty() {
            return Ok(());
        }
        Err(crate::error::Error::DurableHeadMarker(format!(
            "failed to register {}",
            unregistered.join(", ")
        )))
    }

    async fn push_jobs(&self, push: &PendingPush) -> Result<Vec<PushJobSpec>> {
        let replicators = self.list_replicators_for_push().await?;
        let filtered_document = if push.document.is_none()
            && push.collection_id == push.decided_in
            && !push.doc_id.is_empty()
            && replicators
                .iter()
                .any(|rep| rep.is_filtered_for_collection(&push.decided_in))
        {
            match self
                .subscriptions
                .head_provider
                .get_document_json(&push.collection_id, &push.doc_id)
                .await
            {
                Ok(document) => document,
                Err(error) => {
                    tracing::warn!(
                        collection_id = %push.collection_id,
                        doc_id = %push.doc_id,
                        %error,
                        "Failed to read a document for filtered replicators"
                    );
                    None
                }
            }
        } else {
            None
        };
        let mut jobs = Vec::new();
        let mut collection_misses = 0usize;
        let mut missing_documents = 0usize;
        let mut filter_misses = 0usize;
        for rep in &replicators {
            if !Self::replicator_in_collection(rep, &push.collection_id) {
                collection_misses += 1;
                continue;
            }
            let Some(peer_id) = Self::peer_id_for_replicator(rep) else {
                continue;
            };
            // Only a `@branchable` collection pushes collection heads.
            if push.doc_id.is_empty()
                && rep.ack_scope(&push.collection_id, true) != crate::AckScope::Collection
            {
                missing_documents += 1;
                continue;
            }
            let admission = rep.admission(
                self.runtime.filter_matcher.as_ref(),
                &push.collection_id,
                &push.decided_in,
                push.document.as_deref().or(filtered_document.as_ref()),
            );
            if admission != Admission::Admit
                && (push.decided_in != push.collection_id
                    || rep.is_filtered_chunk(&push.collection_id))
            {
                tracing::debug!(
                    target: "p2p::sync::delivery_admission",
                    peer_id = %peer_id,
                    chunks = %push.collection_id,
                    parent = %push.decided_in,
                    doc_id = %push.doc_id,
                    outcome = ?admission,
                    "Followed head not pushed to a filtered replicator"
                );
            }
            match admission {
                Admission::Admit => {}
                Admission::NoDocument => {
                    missing_documents += 1;
                    continue;
                }
                Admission::FilterMiss => {
                    filter_misses += 1;
                    continue;
                }
            }
            jobs.push(PushJobSpec::new(
                peer_id,
                push.doc_id.clone(),
                push.collection_id.clone(),
                push.creator.clone(),
                push.cid,
                push.block.clone(),
            ));
        }
        tracing::debug!(
            target: "p2p::sync::delivery_admission",
            doc_id = %push.doc_id,
            collection_id = %push.collection_id,
            cid = %push.cid,
            replicators = replicators.len(),
            jobs = jobs.len(),
            collection_misses,
            missing_documents,
            filter_misses,
            "Committed head sender selection"
        );
        Ok(jobs)
    }

    /// Artifacts stay here for a local-only collection, and when the policy
    /// cannot tell.
    async fn withholds_se_artifacts(&self, collection_id: &str) -> bool {
        match self.collection_is_local(collection_id).await {
            Ok(local) => local,
            Err(error) => {
                tracing::error!(collection_id, %error, "Could not tell whether the collection is local-only; its search artifacts were not pushed");
                true
            }
        }
    }

    /// Push searchable-encryption artifacts for a committed document to
    /// replicators of the collection. This mirrors Go's SE coordinator, which
    /// listens to committed update events independently of document access.
    pub async fn push_se_artifacts_to_replicators(
        &self,
        collection_id: &str,
        artifacts: Vec<SEArtifact>,
    ) {
        if self.withholds_se_artifacts(collection_id).await {
            return;
        }
        if artifacts.is_empty() {
            return;
        }

        let replicators = match self.list_replicators_for_push().await {
            Ok(replicators) => replicators,
            Err(error) => {
                tracing::warn!(%error, "Failed to enumerate replicators for SE artifact push");
                return;
            }
        };

        for rep in replicators {
            if !rep.collections.iter().any(|id| id == collection_id) {
                continue;
            }
            if rep.is_filtered_for_collection(collection_id) {
                continue;
            }

            let peer_id = PeerId::new(rep.id.clone());
            let request = PushSEArtifactsRequest::new(collection_id.to_string(), artifacts.clone());
            if let Err(error) = self
                .runtime
                .transport
                .send_se_artifacts(&peer_id, request)
                .await
            {
                tracing::warn!(
                    peer_id = %peer_id,
                    collection_id,
                    error = %error,
                    "Failed to push SE artifacts to replicator"
                );
                // Record a retry entry per (peer, doc) so the replicator retry
                // pass regenerates and re-pushes the SE artifacts once the peer
                // reconnects. Mirrors Go's independent `seRetryInfo`; the doc
                // block push failure is racy and may not fire when the SE push
                // does, so SE pushes must record their own retries.
                for doc_id in artifacts
                    .iter()
                    .map(|artifact| artifact.doc_id.clone())
                    .collect::<rapidhash::RapidHashSet<_>>()
                {
                    let _ = report_push_failure(
                        &self.runtime.failure_tx,
                        &peer_id,
                        doc_id,
                        collection_id.to_string(),
                        None,
                        0,
                    )
                    .await;
                }
            }
        }
    }

    /// SE artifacts for a document that may not have encoded: without it only
    /// unfiltered peers get them.
    pub async fn push_se_artifacts_with_found_document(
        &self,
        collection_id: &str,
        artifacts: Vec<SEArtifact>,
        document: Option<&JsonValue>,
    ) {
        match document {
            Some(document) => {
                self.push_se_artifacts_to_replicators_for_document(
                    collection_id,
                    artifacts,
                    document,
                )
                .await
            }
            None => {
                self.push_se_artifacts_to_replicators(collection_id, artifacts)
                    .await
            }
        }
    }

    /// Push SE artifacts with document-filter evaluation for filtered peers.
    pub async fn push_se_artifacts_to_replicators_for_document(
        &self,
        collection_id: &str,
        artifacts: Vec<SEArtifact>,
        document: &JsonValue,
    ) {
        if self.withholds_se_artifacts(collection_id).await {
            return;
        }
        if artifacts.is_empty() {
            return;
        }

        let replicators = match self.list_replicators_for_push().await {
            Ok(replicators) => replicators,
            Err(error) => {
                tracing::warn!(%error, "Failed to enumerate replicators for filtered SE artifact push");
                return;
            }
        };

        for rep in replicators {
            if !rep.collections.iter().any(|id| id == collection_id) {
                continue;
            }
            if !rep.matches_filter(
                self.runtime.filter_matcher.as_ref(),
                collection_id,
                document,
            ) {
                continue;
            }

            let Some(peer_id) = Self::peer_id_for_replicator(&rep) else {
                continue;
            };
            let request = PushSEArtifactsRequest::new(collection_id.to_string(), artifacts.clone());
            if let Err(error) = self
                .runtime
                .transport
                .send_se_artifacts(&peer_id, request)
                .await
            {
                tracing::warn!(
                    peer_id = %peer_id,
                    collection_id,
                    error = %error,
                    "Failed to push SE artifacts to replicator"
                );
                for doc_id in artifacts
                    .iter()
                    .map(|artifact| artifact.doc_id.clone())
                    .collect::<rapidhash::RapidHashSet<_>>()
                {
                    let _ = report_push_failure(
                        &self.runtime.failure_tx,
                        &peer_id,
                        doc_id,
                        collection_id.to_string(),
                        None,
                        0,
                    )
                    .await;
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "broadcast_tests.rs"]
pub(super) mod tests;
