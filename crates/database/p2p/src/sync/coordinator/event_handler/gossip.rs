//! Gossip (topic head hint) message handling.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use cid::Cid;
use futures::FutureExt;

use super::super::parked_hints::ParkOutcome;
use super::super::{SyncAccessState, SyncCoordinator, SyncShutdownSignal};
use crate::error::{Error, Result};
use crate::message::PushLogBroadcast;
use crate::sync::SyncManager;
use crate::transport::PeerId;

/// What `authorize_gossip_hint` concluded about a received head hint.
pub(super) enum GossipHintAuthorization {
    /// The topic or policy does not accept this hint; drop it.
    Ignore,
    /// The authenticated origin has a live transport route and can serve the
    /// announced head.
    Recovery(PeerId),
    /// The authenticated origin is not connected yet: park the hint until it
    /// connects and can be replayed through the same checks.
    UnroutableOrigin(String),
}

/// What handling one gossip head hint did with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GossipHintDisposition {
    /// The hint became an obligation in the normal gossip path, or was kept
    /// durably when the pending table was full.
    Kept,
    /// The hint is parked awaiting its origin's connection.
    Parked,
    /// The hint was filtered, refused, or already settled without an
    /// obligation.
    Ignored,
}

/// What one pass through gossip authorization, the receive gate and
/// processing did with a hint before any parking decision.
enum GossipHintAttempt {
    Ignored,
    Kept,
    UnroutableOrigin(String),
}

/// The shared state the gossip path needs, without the coordinator or its
/// task registry. A background replay task holds this instead of a whole
/// `SyncCoordinator`, so a tracked task's future cannot keep the shutdown
/// state that owns the task alive through a cycle.
#[derive(Clone)]
struct GossipContext {
    manager: Arc<SyncManager>,
    access: Arc<SyncAccessState>,
    live_collections: Arc<super::super::subscriptions::CollectionSet>,
}

impl SyncCoordinator {
    fn gossip_context(&self) -> GossipContext {
        GossipContext {
            manager: Arc::clone(&self.manager),
            access: Arc::clone(&self.access),
            live_collections: self.subscriptions.collections.live_set(),
        }
    }

    pub(super) async fn handle_gossip_message(
        &self,
        propagation_source: PeerId,
        message: PushLogBroadcast,
        topic: String,
    ) -> Result<()> {
        self.handle_gossip_message_with_outcome(&propagation_source, &message, &topic)
            .await
            .map(|_| ())
    }

    async fn handle_gossip_message_with_outcome(
        &self,
        propagation_source: &PeerId,
        message: &PushLogBroadcast,
        topic: &str,
    ) -> Result<GossipHintDisposition> {
        let context = self.gossip_context();
        match context
            .attempt_gossip_hint(propagation_source, message, topic)
            .await?
        {
            GossipHintAttempt::Ignored => Ok(GossipHintDisposition::Ignored),
            GossipHintAttempt::Kept => Ok(GossipHintDisposition::Kept),
            GossipHintAttempt::UnroutableOrigin(origin) => {
                let outcome = self.park_gossip_hint(
                    origin,
                    propagation_source.clone(),
                    message.clone(),
                    topic.to_string(),
                    false,
                );
                Ok(match outcome {
                    ParkOutcome::Inserted | ParkOutcome::Duplicate => GossipHintDisposition::Parked,
                    ParkOutcome::Oversized | ParkOutcome::Expired | ParkOutcome::AtCapacity => {
                        GossipHintDisposition::Ignored
                    }
                })
            }
        }
    }

    /// Park a hint for `origin` and close the connect/park race: if the
    /// origin connected after authorization checked it and before this park
    /// landed, the connect handler's drain already ran and missed this hint,
    /// so schedule another replay now. `already_counted` is true when the
    /// hint was parked before and is being re-parked after a disconnect
    /// during replay.
    pub(super) fn park_gossip_hint(
        &self,
        origin: String,
        propagation_source: PeerId,
        message: PushLogBroadcast,
        topic: String,
        already_counted: bool,
    ) -> ParkOutcome {
        let canonical_origin = crate::transport::canonical_peer_id(&origin).into_owned();
        let outcome = self.gossip_context().park_gossip_hint(
            origin,
            propagation_source,
            message,
            topic,
            already_counted,
        );
        if matches!(outcome, ParkOutcome::Inserted | ParkOutcome::Duplicate)
            && self.access.peer_state.is_connected(&canonical_origin)
        {
            self.spawn_parked_hint_replay(PeerId::new(canonical_origin));
        }
        outcome
    }

    /// Replay parked hints for `origin` on a background task, off the
    /// transport completion lane.
    pub(super) fn spawn_parked_hint_replay(&self, origin: PeerId) {
        if !self.access.parked_hints.has_origin(origin.as_str()) {
            return;
        }
        let context = self.gossip_context();
        let shutdown = self.runtime.shutdown.cancellation_signal();
        self.spawn_background_task("replay_parked_head_hints", async move {
            context.replay_parked_head_hints(&origin, shutdown).await;
        });
    }

    /// Keep a gossip head the edge refused for rate or worker saturation:
    /// the same checks an admitted hint passes, then a durable-only pending
    /// record the resync sweep promotes later (#2489). The caller still
    /// reports the refusal itself; only a failure to keep the head is logged
    /// here, and a full durable store is also counted by the manager.
    pub(super) async fn defer_refused_gossip(
        &self,
        propagation_source: PeerId,
        message: PushLogBroadcast,
        topic: String,
    ) {
        if self.drop_unfollowed_document_gossip(&propagation_source, &message, &topic) {
            return;
        }
        let authorization = match self.authorize_gossip_hint(&propagation_source, &message, &topic)
        {
            Ok(authorization) => authorization,
            Err(error) => {
                tracing::debug!(
                    peer_id = %propagation_source,
                    doc_id = %message.doc_id,
                    error = %error,
                    "Refused gossip head was not kept"
                );
                return;
            }
        };
        if matches!(authorization, GossipHintAuthorization::Ignore) {
            return;
        }
        // A head the receive gate refuses is not stored, kept or counted.
        if self.arrival_refusal(&message).await.is_some() {
            return;
        }
        match self.gate_arrival(&message).await {
            Ok(true) => {}
            Ok(false) => return,
            Err(Error::ReceiveGateUnavailable(_)) => {
                let origin = match authorization {
                    GossipHintAuthorization::Ignore => return,
                    GossipHintAuthorization::Recovery(peer) => peer.as_str().to_owned(),
                    GossipHintAuthorization::UnroutableOrigin(origin) => origin,
                };
                self.park_gossip_hint(origin, propagation_source, message, topic, false);
                return;
            }
            Err(error) => {
                tracing::debug!(
                    peer_id = %propagation_source,
                    doc_id = %message.doc_id,
                    error = %error,
                    "Refused gossip head was not kept"
                );
                return;
            }
        }
        let kept = match authorization {
            GossipHintAuthorization::Ignore => Ok(()),
            GossipHintAuthorization::UnroutableOrigin(origin) => {
                self.park_gossip_hint(
                    origin,
                    propagation_source.clone(),
                    message.clone(),
                    topic.clone(),
                    false,
                );
                Ok(())
            }
            GossipHintAuthorization::Recovery(recovery_source) => self
                .manager
                .defer_gossip_head(&message, recovery_source.as_str())
                .await
                .map(|_| ()),
        };
        if let Err(error) = kept {
            tracing::debug!(
                peer_id = %propagation_source,
                doc_id = %message.doc_id,
                error = %error,
                "Refused gossip head was not kept"
            );
        }
    }

    /// Report a gossip head the dispatcher dropped with no refusal worker
    /// free in time: the same checks a kept head passes, then the drop is
    /// counted, logged and emitted as `p2p-gossip-head-dropped` (#2489).
    pub(super) async fn report_dropped_gossip(
        &self,
        propagation_source: PeerId,
        message: PushLogBroadcast,
        topic: String,
    ) {
        if self.drop_unfollowed_document_gossip(&propagation_source, &message, &topic) {
            return;
        }
        let authorization = match self.authorize_gossip_hint(&propagation_source, &message, &topic)
        {
            Ok(authorization) => authorization,
            Err(_) => return,
        };
        if matches!(authorization, GossipHintAuthorization::Ignore) {
            return;
        }
        // A head the receive gate refuses was never owed, so it is no drop.
        if self.arrival_refusal(&message).await.is_some() {
            return;
        }
        match self.gate_arrival(&message).await {
            Ok(true) => {}
            Ok(false) => return,
            Err(Error::ReceiveGateUnavailable(_)) => {
                let origin = match authorization {
                    GossipHintAuthorization::Ignore => return,
                    GossipHintAuthorization::Recovery(peer) => peer.as_str().to_owned(),
                    GossipHintAuthorization::UnroutableOrigin(origin) => origin,
                };
                self.park_gossip_hint(origin, propagation_source, message, topic, false);
                return;
            }
            Err(error) => {
                tracing::warn!(
                    peer_id = %propagation_source,
                    doc_id = %message.doc_id,
                    %error,
                    "Receive gate could not decide about a dropped gossip head"
                );
                return;
            }
        }
        match authorization {
            GossipHintAuthorization::Ignore => {}
            GossipHintAuthorization::UnroutableOrigin(origin) => {
                self.park_gossip_hint(origin, propagation_source, message, topic, false);
            }
            GossipHintAuthorization::Recovery(recovery_source) => {
                let _ = self
                    .manager
                    .report_dropped_gossip_head(
                        &message,
                        recovery_source.as_str(),
                        "refusal workers busy past the deadline",
                    )
                    .await;
            }
        }
    }

    /// Drop a document-topic hint for a document this node does not follow.
    /// Returns `true` when it was dropped and counted.
    fn drop_unfollowed_document_gossip(
        &self,
        propagation_source: &PeerId,
        message: &PushLogBroadcast,
        topic: &str,
    ) -> bool {
        self.gossip_context()
            .drop_unfollowed_document_gossip(propagation_source, message, topic)
    }

    /// Check a gossip head hint against the replication policy and its
    /// authenticated origin. A direction-filtered hint has no recovery provider.
    pub(super) fn authorize_gossip_hint(
        &self,
        propagation_source: &PeerId,
        message: &PushLogBroadcast,
        topic: &str,
    ) -> Result<GossipHintAuthorization> {
        self.gossip_context()
            .authorize_gossip_hint(propagation_source, message, topic)
    }
}

impl GossipContext {
    fn is_locally_subscribed_collection(&self, collection_id: &str) -> bool {
        self.live_collections.contains_key(collection_id)
    }

    fn is_followed_document(&self, doc_id: &str) -> bool {
        self.access.followed_documents.contains_key(doc_id)
    }

    fn is_registered_replicator(&self, peer_id: &str, collection_id: &str) -> bool {
        self.access
            .replicators
            .is_replicator(collection_id, peer_id)
    }

    async fn arrival_refusal(&self, message: &PushLogBroadcast) -> Option<Error> {
        super::super::receive_gate::arrival_refusal(&self.manager, message).await
    }

    async fn gate_arrival(&self, message: &PushLogBroadcast) -> Result<bool> {
        super::super::receive_gate::gate_arrival(&self.manager, message).await
    }

    fn park_gossip_hint(
        &self,
        origin: String,
        propagation_source: PeerId,
        message: PushLogBroadcast,
        topic: String,
        already_counted: bool,
    ) -> ParkOutcome {
        if already_counted {
            self.access
                .parked_hints
                .repark(origin, propagation_source, message, topic)
        } else {
            self.access
                .parked_hints
                .park(origin, propagation_source, message, topic)
        }
    }

    /// Drop a document-topic hint for a document this node does not follow.
    /// Returns `true` when it was dropped and counted.
    fn drop_unfollowed_document_gossip(
        &self,
        propagation_source: &PeerId,
        message: &PushLogBroadcast,
        topic: &str,
    ) -> bool {
        let is_subscribed = self.is_locally_subscribed_collection(&message.collection_id);
        if !message.doc_id.is_empty()
            && topic == message.doc_id
            && !is_subscribed
            && !self.is_followed_document(&message.doc_id)
        {
            self.access
                .gossip_unfollowed_dropped
                .fetch_add(1, Ordering::Relaxed);
            tracing::debug!(
                peer_id = %propagation_source,
                doc_id = %message.doc_id,
                collection_id = %message.collection_id,
                "Dropping document-topic gossip message for an unfollowed document"
            );
            return true;
        }
        false
    }

    /// Check a gossip head hint against the replication policy and its
    /// authenticated origin. A direction-filtered hint has no recovery provider.
    fn authorize_gossip_hint(
        &self,
        propagation_source: &PeerId,
        message: &PushLogBroadcast,
        topic: &str,
    ) -> Result<GossipHintAuthorization> {
        tracing::debug!(
            peer_id = %propagation_source,
            source_peer_id = ?message.source_peer_id,
            doc_id = %message.doc_id,
            collection_id = %message.collection_id,
            topic = %topic,
            "Received gossip message"
        );

        let topic_matches_collection = topic == message.collection_id;
        let topic_matches_document = !message.doc_id.is_empty() && topic == message.doc_id;
        let is_subscribed = self.is_locally_subscribed_collection(&message.collection_id);
        let is_open_access = self.access.access_mode.is_open();
        let is_outbound_replicator_target =
            self.is_registered_replicator(propagation_source.as_str(), &message.collection_id);
        let is_direction_filtered = !topic_matches_document
            && topic_matches_collection
            && is_outbound_replicator_target
            && !is_subscribed;

        if is_direction_filtered {
            self.access
                .gossip_direction_filtered
                .fetch_add(1, Ordering::Relaxed);
            tracing::debug!(
                peer_id = %propagation_source,
                collection_id = %message.collection_id,
                doc_id = %message.doc_id,
                "Ignoring collection gossip from an outbound replicator target"
            );
            return Ok(GossipHintAuthorization::Ignore);
        }

        if !topic_matches_document
            && (!topic_matches_collection || (!is_open_access && !is_subscribed))
        {
            tracing::warn!(
                peer_id = %propagation_source,
                topic = %topic,
                collection_id = %message.collection_id,
                doc_id = %message.doc_id,
                topic_matches_collection,
                topic_matches_document,
                is_subscribed,
                is_outbound_replicator_target,
                "Dropping GossipSub message outside accepted replication policy"
            );
            return Err(crate::error::Error::AccessDenied {
                peer_id: propagation_source.to_string(),
                collection_id: message.collection_id.clone(),
            });
        }

        // The propagation peer remains the authenticated ingress principal,
        // but it is not necessarily a content provider. A gossip relay can
        // hold the announced root while none of its linked descendants are in
        // its blockstore. Durable recovery therefore binds only to the
        // independently authenticated publisher, and only while the transport
        // has a route to that publisher. A relayed hint without such a route
        // is parked for replay until the publisher connects.
        let authenticated_hop = message
            .authenticated_source_peer_id()
            .filter(|peer_id| !peer_id.is_empty())
            .map(|peer_id| PeerId::new(peer_id.to_owned()))
            .ok_or_else(|| {
                tracing::warn!(
                    peer_id = %propagation_source,
                    claimed_source_peer_id = ?message.source_peer_id,
                    topic = %topic,
                    collection_id = %message.collection_id,
                    doc_id = %message.doc_id,
                    "Dropping head hint without an authenticated recovery provider"
                );
                crate::error::Error::Unauthorized(
                    "head hint has no authenticated recovery provider".to_string(),
                )
            })?;
        let authenticated_origin = message
            .authenticated_origin_peer_id()
            .filter(|peer_id| !peer_id.is_empty())
            .ok_or_else(|| {
                tracing::warn!(
                    peer_id = %propagation_source,
                    authenticated_hop = %authenticated_hop,
                    topic = %topic,
                    collection_id = %message.collection_id,
                    doc_id = %message.doc_id,
                    "Dropping head hint without an authenticated content origin"
                );
                crate::error::Error::Unauthorized(
                    "head hint has no authenticated content origin".to_string(),
                )
            })?;

        // Reject a malformed CID before parking: it can never pass replay and
        // must not consume a slot or evict a valid parked hint.
        let cid = match Cid::try_from(message.cid.as_ref()) {
            Ok(cid) => cid,
            Err(e) => {
                tracing::warn!(
                    peer_id = %propagation_source,
                    cid_bytes_len = message.cid.len(),
                    error = %e,
                    "Failed to parse CID from gossip message - skipping message"
                );
                return Err(crate::error::Error::InvalidCid(format!(
                    "Failed to parse CID from gossip message: {}",
                    e
                )));
            }
        };

        // Being the propagation hop is not routability evidence. pinc carries
        // topics through hubs and can hand us a hint straight from its origin
        // over a connection the transport never made, and a durable
        // obligation bound to an unreachable origin defers until it
        // "reconnects" — which never happens. Only a peer the transport
        // reports as connected can serve a rooted fetch. The signed origin
        // may use a non-canonical pinc spelling; compare and store its
        // canonical form so it matches transport peer ids and parked hints.
        let canonical_origin =
            crate::transport::canonical_peer_id(authenticated_origin).into_owned();
        let origin_is_routable = self.access.peer_state.is_connected(&canonical_origin);
        if !origin_is_routable {
            tracing::debug!(
                peer_id = %propagation_source,
                authenticated_origin,
                canonical_origin = %canonical_origin,
                authenticated_hop = %authenticated_hop,
                topic = %topic,
                collection_id = %message.collection_id,
                doc_id = %message.doc_id,
                "Parking relayed head hint whose content origin is not routable"
            );
            return Ok(GossipHintAuthorization::UnroutableOrigin(canonical_origin));
        }
        let recovery_source = PeerId::new(canonical_origin);
        tracing::debug!(
            propagation_source = %propagation_source,
            authenticated_origin,
            authenticated_hop = %authenticated_hop,
            origin_is_routable,
            recovery_source = %recovery_source,
            "Selected authenticated head-hint recovery provider"
        );
        self.access
            .peer_state
            .peer_has_cid(recovery_source.as_str(), cid);

        Ok(GossipHintAuthorization::Recovery(recovery_source))
    }

    /// Authorize, gate and process one gossip hint without making any parking
    /// decision. The receive gate runs before an unroutable origin can be
    /// parked, so a permanently refused head is dropped rather than retained.
    async fn attempt_gossip_hint(
        &self,
        propagation_source: &PeerId,
        message: &PushLogBroadcast,
        topic: &str,
    ) -> Result<GossipHintAttempt> {
        if self.drop_unfollowed_document_gossip(propagation_source, message, topic) {
            return Ok(GossipHintAttempt::Ignored);
        }
        let authorization = self.authorize_gossip_hint(propagation_source, message, topic)?;
        if matches!(authorization, GossipHintAuthorization::Ignore) {
            return Ok(GossipHintAttempt::Ignored);
        }
        // Gossip authenticates the propagation hop and the signed origin, but
        // it is not the explicit-replicator handshake. In particular, a
        // configured relay must not confer its merge authorization on a
        // different origin principal carried by the envelope.
        // Gossip has no reply: a head refused for good is dropped and counted.
        if self.arrival_refusal(message).await.is_some() || !self.gate_arrival(message).await? {
            return Ok(GossipHintAttempt::Ignored);
        }
        let recovery_source = match authorization {
            GossipHintAuthorization::Ignore => return Ok(GossipHintAttempt::Ignored),
            GossipHintAuthorization::UnroutableOrigin(origin) => {
                return Ok(GossipHintAttempt::UnroutableOrigin(origin));
            }
            GossipHintAuthorization::Recovery(recovery_source) => recovery_source,
        };
        let outcome = if recovery_source.as_str() == propagation_source.as_str() {
            self.manager
                .process_pushlog_from_dag_provider(
                    message,
                    Some(recovery_source.as_str()),
                    false,
                    None,
                )
                .await
        } else {
            self.manager
                .process_pushlog(message, Some(recovery_source.as_str()), false, None)
                .await
        };
        // Gossip has no reply for a capacity nack and the origin never
        // re-announces, so the refusal is kept durably instead (#2489).
        // An inconclusive admission lookup loses the head just as a refusal
        // does: gossip has no reply and the origin never re-announces.
        match outcome {
            Err(
                error @ (Error::PendingDagCapacity { .. } | Error::PendingDagLookupInconclusive),
            ) => {
                let retained = self
                    .manager
                    .defer_gossip_head(message, recovery_source.as_str())
                    .await?;
                if !retained && matches!(error, Error::PendingDagLookupInconclusive) {
                    return Err(error);
                }
                Ok(GossipHintAttempt::Kept)
            }
            Ok(()) => Ok(GossipHintAttempt::Kept),
            Err(error) => Err(error),
        }
    }

    /// Replay the hints parked for `origin` now that it is transport-routable.
    /// Retryable processing failures are retained with their original expiry
    /// and retried on a capped exponential schedule; permanent validation
    /// failures are dropped. One claim at a time keeps an origin's retries from
    /// looping concurrently while it stays connected.
    async fn replay_parked_head_hints(&self, origin: &PeerId, shutdown: SyncShutdownSignal) {
        let origin = crate::transport::canonical_peer_id(origin.as_str()).into_owned();
        loop {
            // One claim at a time per origin: a concurrent connect event sees
            // the active replay and returns, and the active replay drains any
            // hint parked before it releases its claim.
            let Some(claim) = self.access.parked_hints.begin_replay(&origin) else {
                return;
            };
            let mut retry_round = 0u32;
            loop {
                if retry_round > 0 && !self.access.peer_state.is_connected(&origin) {
                    return;
                }
                let entries = self.access.parked_hints.take_origin_entries(&origin);
                if entries.is_empty() {
                    break;
                }
                tracing::debug!(
                    peer_id = %origin,
                    hints = entries.len(),
                    "Replaying parked head hints for connected origin"
                );
                let mut replayed = 0u64;
                let mut retry_entries = Vec::new();
                let mut origin_unroutable = false;
                for entry in entries {
                    let hint = &entry.hint;
                    match self
                        .attempt_gossip_hint(&hint.propagation_source, &hint.message, &hint.topic)
                        .await
                    {
                        Ok(GossipHintAttempt::Kept) => replayed += 1,
                        Ok(GossipHintAttempt::Ignored) => {}
                        Ok(GossipHintAttempt::UnroutableOrigin(_)) => {
                            // The origin disconnected during replay. Keep the
                            // original entry for the next connect without
                            // resetting its expiry or counting it parked twice.
                            self.access.parked_hints.requeue_retained(entry);
                            origin_unroutable = true;
                        }
                        Err(error) if replay_error_is_retryable(&error) => {
                            tracing::debug!(
                                peer_id = %origin,
                                error = %error,
                                "Retaining parked head hint after retryable replay failure"
                            );
                            retry_entries.push(entry);
                        }
                        Err(error) => {
                            tracing::debug!(
                                peer_id = %origin,
                                error = %error,
                                "Dropping parked head hint after permanent replay failure"
                            );
                        }
                    }
                }
                if replayed > 0 {
                    self.access.parked_hints.record_replayed(replayed);
                }
                if origin_unroutable || !self.access.peer_state.is_connected(&origin) {
                    for entry in retry_entries {
                        self.access.parked_hints.requeue_retained(entry);
                    }
                    // If the origin reconnected while this batch was being
                    // re-parked, keep draining under the same claim instead
                    // of leaving the requeued hints until another connect.
                    if self.access.peer_state.is_connected(&origin) {
                        continue;
                    }
                    return;
                }
                if retry_entries.is_empty() {
                    // A new hint may have been parked while processing; loop
                    // to take it before releasing the replay claim.
                    continue;
                }
                let mut requeued = false;
                for entry in retry_entries {
                    if self.access.parked_hints.requeue_retained(entry) == ParkOutcome::Inserted {
                        requeued = true;
                    }
                }
                if !requeued {
                    break;
                }
                let delay = crate::sync::manager::pending::retry_backoff(retry_round);
                retry_round = retry_round.saturating_add(1);
                futures::select! {
                    _ = shutdown.cancelled().fuse() => return,
                    _ = crate::rt::time::sleep(delay).fuse() => {}
                }
            }
            drop(claim);
            if !self.access.parked_hints.has_origin(&origin) {
                return;
            }
        }
    }
}

/// Whether a replay processing failure may succeed without changing inputs.
/// Only transient storage, in-flight and inconclusive admission failures are
/// retried; permanent validation and authorization failures are terminal.
fn replay_error_is_retryable(error: &Error) -> bool {
    matches!(
        error,
        Error::BlockstoreTxnConflict
            | Error::BlockstoreError(_)
            | Error::Storage(_)
            | Error::PushLogInFlight { .. }
            | Error::PushLogNotDurable { .. }
            | Error::PendingDagLookupInconclusive
            | Error::ReceiveGateUnavailable(_)
    )
}

#[test]
#[mantra_macros::req_test("defra.net.local_only")]
fn a_catalog_read_failure_keeps_the_parked_hint_retryable() {
    assert!(replay_error_is_retryable(&Error::ReceiveGateUnavailable(
        "catalog read failed".into(),
    )));
}
