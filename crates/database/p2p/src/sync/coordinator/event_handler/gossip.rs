//! Gossip (topic head hint) message handling.

use std::sync::atomic::Ordering;

use blockstore::Blockstore;
use cid::Cid;

use super::super::SyncCoordinator;
use crate::error::{Error, Result};
use crate::message::PushLogBroadcast;
use crate::transport::{P2PTransport, PeerId};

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
            return Ok(());
        }
        let Some(recovery_source) =
            self.authorize_gossip_hint(&propagation_source, &message, &topic)?
        else {
            return Ok(());
        };

        // Gossip authenticates the propagation hop and the signed origin, but
        // it is not the explicit-replicator handshake. In particular, a
        // configured relay must not confer its merge authorization on a
        // different origin principal carried by the envelope.
        // Gossip has no reply: a head refused for good is dropped and counted.
        if self.arrival_refusal(&message).await.is_some() {
            return Ok(());
        }
        match self.gate_arrival(&message).await {
            Ok(true) => {}
            Ok(false) => return Ok(()),
            Err(error) => return Err(error),
        }
        let outcome = if recovery_source.as_str() == propagation_source.as_str() {
            self.manager
                .process_pushlog_from_dag_provider(
                    &message,
                    Some(recovery_source.as_str()),
                    false,
                    None,
                )
                .await
        } else {
            self.manager
                .process_pushlog(&message, Some(recovery_source.as_str()), false, None)
                .await
        };
        // Gossip has no reply for a capacity nack and the origin never
        // re-announces, so the refusal is kept durably instead (#2489).
        match outcome {
            Err(Error::PendingDagCapacity { .. }) => {
                self.manager
                    .defer_gossip_head(&message, recovery_source.as_str())
                    .await
            }
            other => other,
        }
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
        let kept = match self.authorize_gossip_hint(&propagation_source, &message, &topic) {
            // A head the receive gate refuses is not stored, kept or counted.
            Ok(None) => Ok(()),
            Ok(Some(recovery_source)) => {
                if self.arrival_refusal(&message).await.is_some() {
                    Ok(())
                } else {
                    match self.gate_arrival(&message).await {
                        Ok(true) => {
                            self.manager
                                .defer_gossip_head(&message, recovery_source.as_str())
                                .await
                        }
                        Ok(false) => Ok(()),
                        Err(error) => Err(error),
                    }
                }
            }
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
        let Ok(Some(recovery_source)) =
            self.authorize_gossip_hint(&propagation_source, &message, &topic)
        else {
            return;
        };
        // A head the receive gate refuses was never owed, so it is no drop.
        if self.arrival_refusal(&message).await.is_some() {
            return;
        }
        match self.gate_arrival(&message).await {
            Ok(true) => {}
            Ok(false) => return,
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
    fn authorize_gossip_hint(
        &self,
        propagation_source: &PeerId,
        message: &PushLogBroadcast,
        topic: &str,
    ) -> Result<Option<PeerId>> {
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
            return Ok(None);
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
        // is advisory and must not create a success-acked receiver obligation.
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
        // Being the propagation hop is not routability evidence. pinc carries
        // topics through hubs and can hand us a hint straight from its origin
        // over a connection the transport never made, and a durable
        // obligation bound to an unreachable origin defers until it
        // "reconnects" — which never happens. Only a peer the transport
        // reports as connected can serve a rooted fetch.
        let origin_is_routable = self.access.peer_state.is_connected(authenticated_origin);
        if !origin_is_routable {
            tracing::warn!(
                peer_id = %propagation_source,
                authenticated_origin,
                authenticated_hop = %authenticated_hop,
                topic = %topic,
                collection_id = %message.collection_id,
                doc_id = %message.doc_id,
                "Dropping relayed head hint whose content origin is not routable"
            );
            return Err(crate::error::Error::Unauthorized(
                "authenticated head-hint origin is not transport-routable".to_string(),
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

        // Parse CID
        match Cid::try_from(message.cid.as_ref()) {
            Ok(cid) => {
                self.access
                    .peer_state
                    .peer_has_cid(recovery_source.as_str(), cid);
            }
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
        }

        Ok(Some(recovery_source))
    }
}
