//! Gossip (topic head hint) message handling.

use std::sync::atomic::Ordering;

use blockstore::Blockstore;
use cid::Cid;

use super::super::SyncCoordinator;
use crate::error::{Error, Result};
use crate::message::PushLogBroadcast;
use crate::transport::{P2PTransport, PeerId};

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

impl<B, T> SyncCoordinator<B, T>
where
    B: Blockstore + 'static,
    T: P2PTransport,
{
    pub(super) async fn handle_gossip_message(
        &self,
        propagation_source: PeerId,
        message: PushLogBroadcast,
        topic: String,
    ) -> Result<()> {
        self.handle_gossip_message_with_outcome(&propagation_source, &message, &topic, false)
            .await
            .map(|_| ())
    }

    async fn handle_gossip_message_with_outcome(
        &self,
        propagation_source: &PeerId,
        message: &PushLogBroadcast,
        topic: &str,
        from_replay: bool,
    ) -> Result<GossipHintDisposition> {
        if self.drop_unfollowed_document_gossip(propagation_source, message, topic) {
            return Ok(GossipHintDisposition::Ignored);
        }
        let recovery_source =
            match self.authorize_gossip_hint(propagation_source, message, topic)? {
                GossipHintAuthorization::Ignore => return Ok(GossipHintDisposition::Ignored),
                GossipHintAuthorization::UnroutableOrigin(origin) => {
                    self.park_gossip_hint(
                        origin,
                        propagation_source.clone(),
                        message.clone(),
                        topic.to_string(),
                        from_replay,
                    );
                    return Ok(GossipHintDisposition::Parked);
                }
                GossipHintAuthorization::Recovery(recovery_source) => recovery_source,
            };

        // Gossip authenticates the propagation hop and the signed origin, but
        // it is not the explicit-replicator handshake. In particular, a
        // configured relay must not confer its merge authorization on a
        // different origin principal carried by the envelope.
        // Gossip has no reply: a head refused for good is dropped and counted.
        if self.arrival_refusal(message).await.is_some() || !self.gate_arrival(message).await {
            return Ok(GossipHintDisposition::Ignored);
        }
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
                Ok(GossipHintDisposition::Kept)
            }
            Ok(()) => Ok(GossipHintDisposition::Kept),
            Err(error) => Err(error),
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
    ) {
        if already_counted {
            self.access.parked_hints.repark(
                origin.clone(),
                propagation_source,
                message,
                topic,
            );
        } else {
            self.access.parked_hints.park(
                origin.clone(),
                propagation_source,
                message,
                topic,
            );
        }
        if self.access.peer_state.is_connected(&origin) {
            self.spawn_parked_hint_replay(PeerId::new(origin));
        }
    }

    /// Replay parked hints for `origin` on a background task, off the
    /// transport completion lane.
    pub(super) fn spawn_parked_hint_replay(&self, origin: PeerId) {
        let coordinator = self.clone();
        self.spawn_background_task("replay_parked_head_hints", async move {
            coordinator.replay_parked_head_hints(&origin).await;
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
        let kept = match self.authorize_gossip_hint(&propagation_source, &message, &topic) {
            // A head the receive gate refuses is not stored, kept or counted.
            Ok(GossipHintAuthorization::Ignore) => Ok(()),
            Ok(GossipHintAuthorization::UnroutableOrigin(origin)) => {
                self.park_gossip_hint(
                    origin,
                    propagation_source.clone(),
                    message.clone(),
                    topic.clone(),
                    false,
                );
                Ok(())
            }
            Ok(GossipHintAuthorization::Recovery(_))
                if self.arrival_refusal(&message).await.is_some()
                    || !self.gate_arrival(&message).await =>
            {
                Ok(())
            }
            Ok(GossipHintAuthorization::Recovery(recovery_source)) => self
                .manager
                .defer_gossip_head(&message, recovery_source.as_str())
                .await
                .map(|_| ()),
            Err(error) => Err(error),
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
        let recovery_source =
            match self.authorize_gossip_hint(&propagation_source, &message, &topic) {
                Ok(GossipHintAuthorization::Recovery(recovery_source)) => recovery_source,
                Ok(GossipHintAuthorization::UnroutableOrigin(origin)) => {
                    self.park_gossip_hint(
                        origin,
                        propagation_source,
                        message,
                        topic,
                        false,
                    );
                    return;
                }
                _ => return,
            };
        // A head the receive gate refuses was never owed, so it is no drop.
        if self.arrival_refusal(&message).await.is_some() || !self.gate_arrival(&message).await {
            return;
        }
        let _ = self
            .manager
            .report_dropped_gossip_head(
                &message,
                recovery_source.as_str(),
                "refusal workers busy past the deadline",
            )
            .await;
    }

    /// Check a gossip head hint against the replication policy and its
    /// authenticated origin. A direction-filtered hint has no recovery provider.
    pub(super) fn authorize_gossip_hint(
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
        // reports as connected can serve a rooted fetch.
        let origin_is_routable = self.access.peer_state.is_connected(authenticated_origin);
        if !origin_is_routable {
            tracing::debug!(
                peer_id = %propagation_source,
                authenticated_origin,
                authenticated_hop = %authenticated_hop,
                topic = %topic,
                collection_id = %message.collection_id,
                doc_id = %message.doc_id,
                "Parking relayed head hint whose content origin is not routable"
            );
            return Ok(GossipHintAuthorization::UnroutableOrigin(
                authenticated_origin.to_owned(),
            ));
        }
        let recovery_source = PeerId::new(authenticated_origin.to_owned());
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

    /// Replay the hints parked for `origin` now that it is transport-routable.
    pub(super) async fn replay_parked_head_hints(&self, origin: &PeerId) {
        let hints = self.access.parked_hints.take_origin(origin.as_str());
        if hints.is_empty() {
            return;
        }
        tracing::debug!(
            peer_id = %origin,
            hints = hints.len(),
            "Replaying parked head hints for connected origin"
        );
        let mut replayed = 0u64;
        for hint in hints {
            match self
                .handle_gossip_message_with_outcome(
                    &hint.propagation_source,
                    &hint.message,
                    &hint.topic,
                    true,
                )
                .await
            {
                Ok(GossipHintDisposition::Kept) => replayed += 1,
                Ok(GossipHintDisposition::Parked) => {
                    tracing::debug!(
                        peer_id = %origin,
                        "Parked head hint re-parked because its origin disconnected during replay"
                    );
                }
                Ok(GossipHintDisposition::Ignored) => {}
                Err(error) => {
                    tracing::debug!(
                        peer_id = %origin,
                        error = %error,
                        "Parked head hint was not replayed"
                    );
                }
            }
        }
        if replayed > 0 {
            self.access.parked_hints.record_replayed(replayed);
        }
    }
}
