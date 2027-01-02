//! Transport event handling for the sync coordinator.

mod block_sync;
mod branchable_sync;
pub(crate) mod car;
mod doc_sync;
mod gossip;
mod pubsub_raw;
mod pushlog;
mod topic_missed;

use std::time::Duration;

use super::SyncCoordinator;
use crate::error::{Error, Result, AT_CAPACITY_MESSAGE, RATE_LIMITED_MESSAGE};
use crate::message::{BranchableSyncReply, DocSyncReply, PushLogReply};
use crate::signing::sign_with_transport;
use crate::sync::rate_limiter::RateLimitDecision;
use crate::transport::{DynResponseToken, P2PTransport, PeerId, TransportEvent};

impl SyncCoordinator {
    async fn handle_peer_connected(&self, peer_id: PeerId) {
        tracing::debug!(peer_id = %peer_id, "Peer connected");
        self.access.peer_state.peer_connected(peer_id.as_str());
        self.runtime
            .push_backlog
            .peer_connected(&peer_id, std::sync::Arc::clone(&self.access.peer_state));
        self.redrive_pending_dags_for_peer(&peer_id);
        // A head hint parked while its authenticated origin had no route can
        // now run through the normal gossip path. It runs off the transport
        // completion lane so replay never starves in-flight CAR completions.
        self.spawn_parked_hint_replay(peer_id.clone());
        // Durable registrations without an in-memory entry can only complete
        // once a provider is reachable again: reconcile them now
        // (single-flight; a no-op while another sweep runs).
        self.manager.resync_persisted_pending_dags().await;
    }

    /// A newly connected peer may be able to complete pending DAGs it
    /// provided (or ones whose fetches exhausted providers): make them
    /// promptly due and let the retry clock dispatch, so simultaneous
    /// connects cannot re-drive the same root more than once per tick.
    fn redrive_pending_dags_for_peer(&self, peer_id: &PeerId) {
        let peer_key = peer_id.to_string();
        for (root_cid, _dag) in self.manager.pending_dags_needing_redrive(&peer_key) {
            self.manager.expedite_pending_dag_retry(&root_cid);
        }
    }

    fn handle_peer_disconnected(&self, peer_id: PeerId) {
        tracing::debug!(peer_id = %peer_id, "Peer disconnected");
        self.access.peer_state.peer_disconnected(peer_id.as_str());
        self.runtime.rate_limiter.remove_peer(&peer_id);
        self.runtime.request_rate_limiter.remove_peer(&peer_id);
    }

    fn handle_peer_subscribed(&self, peer_id: PeerId, topic: String) {
        tracing::debug!(peer_id = %peer_id, topic = %topic, "Peer subscribed to topic");
        // A key request waiting for an encryption-topic subscriber looks again.
        #[cfg(feature = "kms")]
        if let Some(transport) = self.kms_transport.get() {
            transport.peer_subscribed(&topic);
        }
        self.access
            .peer_state
            .peer_subscribed(peer_id.as_str(), topic);
    }

    fn handle_peer_unsubscribed(&self, peer_id: PeerId, topic: String) {
        tracing::debug!(peer_id = %peer_id, topic = %topic, "Peer unsubscribed from topic");
        self.access
            .peer_state
            .peer_unsubscribed(peer_id.as_str(), &topic);
    }

    fn rate_limited_error(peer_id: &PeerId) -> Error {
        Error::RateLimited {
            peer_id: peer_id.to_string(),
        }
    }

    fn saturated_error(peer_id: &PeerId) -> Error {
        Error::RequestWorkersSaturated {
            peer_id: peer_id.to_string(),
        }
    }

    /// Consume one token from `limiter` for `peer_id`, returning the
    /// synthetic rate-limit error when the peer is over budget.
    ///
    /// Two limiters exist on purpose and must stay separate: gossip has no
    /// reply channel, so refusals are silent drops governed by the long abuse
    /// ladder; request events are nacked with `RATE_LIMITED_MESSAGE` (via the
    /// `reject_rate_limited_*` helpers) and use the paced limiter, whose
    /// retry horizon is ~one token refill — a long lockout here wedges any
    /// receiver-owned recovery deeper than the burst (see `p2p_deep_catchup`).
    /// Nack-on-overload is the Go-aligned behavior: Go's direct replicator
    /// channel drives its retry ladder off error replies; overload replies
    /// are orthogonal to its trust/ACP bypasses.
    fn check_rate_limit(
        &self,
        limiter: &crate::sync::rate_limiter::PeerRateLimiter,
        peer_id: &PeerId,
        event_kind: &'static str,
    ) -> Result<()> {
        match limiter.check(peer_id) {
            RateLimitDecision::Allowed => Ok(()),
            RateLimitDecision::Limited {
                retry_after,
                consecutive_failures,
            } => {
                tracing::debug!(
                    peer_id = %peer_id,
                    event_kind,
                    retry_after_ms = retry_after.as_millis(),
                    consecutive_failures,
                    "Rate limit exceeded, rejecting event"
                );
                Err(Self::rate_limited_error(peer_id))
            }
        }
    }

    async fn reject_pushlog(
        &self,
        request: &crate::message::PushLogRequest,
        token: DynResponseToken,
        reply_message: &str,
        error: Error,
        delay: Duration,
    ) -> Error {
        let reply = PushLogReply::error(&request.message_id, reply_message)
            .with_retry_after(request.supports_retry_after, delay);
        // Best-effort: if the nack cannot be sent, the pusher times out and
        // lands in the same retry path; no state was discarded.
        if let Err(send_err) = self
            .runtime
            .transport
            .send_pushlog_response(token, reply)
            .await
        {
            tracing::debug!(error = %send_err, "Failed to send PushLog backpressure nack");
        }
        error
    }

    async fn reject_two_stream(
        &self,
        peer_id: &PeerId,
        request: &crate::message::PushLogRequest,
        token: Option<DynResponseToken>,
        reply_message: &str,
        error: Error,
        delay: Duration,
    ) -> Error {
        let mut reply = PushLogReply::error(&request.message_id, reply_message)
            .with_retry_after(request.supports_retry_after, delay);
        // Best-effort: send_two_stream_reply logs its own failures; an unsent
        // nack degrades to a pusher-side timeout on the same retry path.
        if let Err(sign_err) = sign_with_transport(&self.runtime.transport, &mut reply) {
            tracing::debug!(error = %sign_err, "Failed to sign two-stream backpressure nack");
        }
        self.send_two_stream_reply(peer_id, reply, token).await;
        error
    }

    async fn reject_doc_sync(
        &self,
        message_id: &str,
        token: Option<DynResponseToken>,
        reply_message: &str,
        error: Error,
    ) -> Error {
        let mut reply = DocSyncReply::error(message_id, reply_message);
        if let Err(sign_err) = sign_with_transport(&self.runtime.transport, &mut reply) {
            tracing::debug!(error = %sign_err, "Failed to sign DocSync backpressure nack");
        }
        let send_result = match token {
            Some(token) => {
                self.runtime
                    .transport
                    .send_doc_sync_response_token(token, reply)
                    .await
            }
            None => Err(crate::transport::no_reply_stream("doc sync")),
        };
        if let Err(send_err) = send_result {
            tracing::debug!(error = %send_err, "Failed to send DocSync backpressure nack");
        }
        error
    }

    async fn reject_branchable_sync(
        &self,
        message_id: &str,
        collection_id: &str,
        token: Option<DynResponseToken>,
        reply_message: &str,
        error: Error,
    ) -> Error {
        let mut reply = BranchableSyncReply::error(message_id, collection_id, reply_message);
        if let Err(sign_err) = sign_with_transport(&self.runtime.transport, &mut reply) {
            tracing::debug!(error = %sign_err, "Failed to sign BranchableSync backpressure nack");
        }
        let send_result = match token {
            Some(token) => {
                self.runtime
                    .transport
                    .send_branchable_sync_response_token(token, reply)
                    .await
            }
            None => Err(crate::transport::no_reply_stream("branchable sync")),
        };
        if let Err(send_err) = send_result {
            tracing::debug!(error = %send_err, "Failed to send BranchableSync backpressure nack");
        }
        error
    }

    async fn reject_car_fetch(
        &self,
        root_cid: &cid::Cid,
        token: Option<DynResponseToken>,
        error: Error,
    ) -> Error {
        // Busy, not empty: the requester rotates now instead of charging this
        // provider a stalled window. Zero bytes is the legacy fallback.
        let reply = crate::sync::car::encode_car_busy(root_cid).unwrap_or_default();
        let send_result = match token {
            Some(token) => {
                self.runtime
                    .transport
                    .send_car_response_token(token, reply)
                    .await
            }
            None => Err(crate::transport::no_reply_stream("CAR")),
        };
        if let Err(send_err) = send_result {
            tracing::debug!(error = %send_err, "Failed to send CAR backpressure rejection");
        }
        error
    }

    /// Apply the shared request-worker admission result. Saturated requests
    /// are rejected immediately; terminal, reply, and state events never take
    /// this path and therefore cannot be hidden behind request work.
    pub async fn handle_transport_event_with_admission(
        &self,
        event: TransportEvent<DynResponseToken>,
        admission: crate::sync::DispatchAdmission,
    ) -> Result<()> {
        if admission == crate::sync::DispatchAdmission::Admitted {
            return self.handle_transport_event(event).await;
        }

        let event_kind = event.kind();
        tracing::debug!(event_kind, "Rejecting transport request at worker capacity");
        match event {
            TransportEvent::PushLogRequest {
                peer_id,
                request,
                token,
            } => {
                let error = Self::saturated_error(&peer_id);
                Err(self
                    .reject_pushlog(
                        &request,
                        token,
                        AT_CAPACITY_MESSAGE,
                        error,
                        Duration::from_secs(2),
                    )
                    .await)
            }
            TransportEvent::TwoStreamRequest {
                peer_id,
                request,
                token,
                ..
            } => {
                let error = Self::saturated_error(&peer_id);
                Err(self
                    .reject_two_stream(
                        &peer_id,
                        &request,
                        token,
                        AT_CAPACITY_MESSAGE,
                        error,
                        Duration::from_secs(2),
                    )
                    .await)
            }
            TransportEvent::DocSyncRequest {
                peer_id,
                request,
                token,
            } => {
                let error = Self::saturated_error(&peer_id);
                Err(self
                    .reject_doc_sync(&request.message_id, token, AT_CAPACITY_MESSAGE, error)
                    .await)
            }
            TransportEvent::BranchableSyncRequest {
                peer_id,
                request,
                token,
            } => {
                let error = Self::saturated_error(&peer_id);
                Err(self
                    .reject_branchable_sync(
                        &request.message_id,
                        &request.collection_id,
                        token,
                        AT_CAPACITY_MESSAGE,
                        error,
                    )
                    .await)
            }
            TransportEvent::CarFetchRequest {
                peer_id,
                request,
                token,
            } => {
                let error = Self::saturated_error(&peer_id);
                Err(self.reject_car_fetch(&request.root_cid, token, error).await)
            }
            // A head hint has no reply and is never re-announced: keep it
            // durably rather than drop it with the workers saturated (#2489).
            TransportEvent::GossipMessage {
                propagation_source,
                message,
                topic,
                ..
            } => {
                let error = Self::saturated_error(&propagation_source);
                if admission == crate::sync::DispatchAdmission::Dropped {
                    self.report_dropped_gossip(propagation_source, message, topic)
                        .await;
                } else {
                    self.defer_refused_gossip(propagation_source, message, topic)
                        .await;
                }
                Err(error)
            }
            TransportEvent::GossipRawMessage {
                propagation_source, ..
            } => Err(Self::saturated_error(&propagation_source)),
            TransportEvent::SEQueryRequest {
                peer_id,
                request,
                token,
            } => {
                let error = Self::saturated_error(&peer_id);
                let reply = crate::message::QuerySEArtifactsReply::error(
                    &request.message_id,
                    AT_CAPACITY_MESSAGE,
                );
                if let Err(send_error) = self
                    .runtime
                    .transport
                    .send_se_query_response(&peer_id, token, reply)
                    .await
                {
                    tracing::debug!(%peer_id, error = %send_error, "Failed to send SE query capacity nack");
                }
                Err(error)
            }
            TransportEvent::ManageRequest {
                peer_id,
                request,
                token,
            } => {
                let error = Self::saturated_error(&peer_id);
                let reply =
                    crate::message::ManageReply::error(&request.message_id, AT_CAPACITY_MESSAGE);
                if let Err(send_error) = self
                    .runtime
                    .transport
                    .send_manage_response(&peer_id, token, reply)
                    .await
                {
                    tracing::debug!(%peer_id, error = %send_error, "Failed to send management capacity nack");
                }
                Err(error)
            }
            TransportEvent::ManageQueryRequest {
                peer_id,
                request,
                token,
            } => {
                let error = Self::saturated_error(&peer_id);
                let reply = crate::message::ManageQueryReply::error(
                    &request.message_id,
                    AT_CAPACITY_MESSAGE,
                );
                if let Err(send_error) = self
                    .runtime
                    .transport
                    .send_manage_query_response(&peer_id, token, reply)
                    .await
                {
                    tracing::debug!(%peer_id, error = %send_error, "Failed to send management query capacity nack");
                }
                Err(error)
            }
            TransportEvent::SEArtifactsReceived { peer_id, .. } => {
                // pinc has already ended the sender's stream for this push, so
                // the sender counts it delivered and records no retry: these
                // artifacts are dropped.
                Err(Self::saturated_error(&peer_id))
            }
            other => self.handle_transport_event(other).await,
        }
    }

    /// Handle an event from the transport layer.
    ///
    /// This should be called from the event loop that processes TransportEvents.
    pub async fn handle_transport_event(
        &self,
        event: TransportEvent<DynResponseToken>,
    ) -> Result<()> {
        if self.runtime.shutdown.is_shutting_down() {
            tracing::trace!("Ignoring transport event because coordinator is shutting down");
            return Ok(());
        }

        match event {
            TransportEvent::PeerConnected(peer_id) => {
                self.handle_peer_connected(peer_id).await;
            }
            TransportEvent::PeerDisconnected(peer_id) => {
                self.handle_peer_disconnected(peer_id);
            }
            TransportEvent::PeerSubscribed { peer_id, topic } => {
                self.handle_peer_subscribed(peer_id, topic);
            }
            TransportEvent::PeerUnsubscribed { peer_id, topic } => {
                self.handle_peer_unsubscribed(peer_id, topic);
            }
            TransportEvent::TopicMissed { topic, hub } => {
                self.handle_topic_missed(&topic, &hub).await;
            }
            TransportEvent::GossipMessage {
                propagation_source,
                message,
                topic,
                ..
            } => {
                // Over the rate, the hint skips processing but is kept
                // durably: gossip never re-announces it (#2489).
                if let Err(error) = self.check_rate_limit(
                    &self.runtime.rate_limiter,
                    &propagation_source,
                    "GossipMessage",
                ) {
                    self.defer_refused_gossip(propagation_source, message, topic)
                        .await;
                    return Err(error);
                }
                self.handle_gossip_message(propagation_source, message, topic)
                    .await?;
            }
            TransportEvent::GossipRawMessage {
                propagation_source,
                source,
                topic,
                data,
                ..
            } => {
                self.check_rate_limit(
                    &self.runtime.rate_limiter,
                    &propagation_source,
                    "GossipRawMessage",
                )?;
                self.handle_gossip_raw_message(source, topic, data).await?;
            }
            TransportEvent::PushLogRequest {
                peer_id,
                request,
                token,
            } => {
                if let RateLimitDecision::Limited { retry_after, .. } =
                    self.runtime.request_rate_limiter.check(&peer_id)
                {
                    let error = Self::rate_limited_error(&peer_id);
                    return Err(self
                        .reject_pushlog(&request, token, RATE_LIMITED_MESSAGE, error, retry_after)
                        .await);
                }
                self.handle_pushlog_request(peer_id, request, token).await?;
            }
            TransportEvent::TwoStreamRequest {
                peer_id,
                request,
                token,
                is_explicit_replicator,
                explicit_replay_authorization,
            } => {
                if let RateLimitDecision::Limited { retry_after, .. } =
                    self.runtime.request_rate_limiter.check(&peer_id)
                {
                    let error = Self::rate_limited_error(&peer_id);
                    return Err(self
                        .reject_two_stream(
                            &peer_id,
                            &request,
                            token,
                            RATE_LIMITED_MESSAGE,
                            error,
                            retry_after,
                        )
                        .await);
                }
                self.handle_two_stream_request(
                    peer_id,
                    request,
                    token,
                    is_explicit_replicator,
                    explicit_replay_authorization,
                )
                .await?;
            }
            TransportEvent::BlockSyncBlockReceived {
                query_id,
                cid,
                data,
            } => {
                self.handle_block_sync_block_received(query_id, cid, data)
                    .await?;
            }
            TransportEvent::BlockSyncComplete {
                query_id,
                provider_busy: true,
                ..
            } => {
                self.handle_block_sync_provider_busy(query_id).await?;
            }
            TransportEvent::BlockSyncComplete {
                query_id,
                success,
                cause,
                error,
                provider_busy: false,
            } => {
                let outcome = if success {
                    Ok(())
                } else {
                    Err(cause.unwrap_or(crate::transport::FetchFailureCause::Error))
                };
                self.handle_block_sync_complete(query_id, outcome, error)
                    .await?;
            }
            TransportEvent::DocSyncRequest {
                peer_id,
                request,
                token,
            } => {
                if let Err(error) = self.check_rate_limit(
                    &self.runtime.request_rate_limiter,
                    &peer_id,
                    "DocSyncRequest",
                ) {
                    return Err(self
                        .reject_doc_sync(&request.message_id, token, RATE_LIMITED_MESSAGE, error)
                        .await);
                }
                self.handle_doc_sync_request(peer_id, request, token)
                    .await?;
            }
            TransportEvent::DocSyncReply { peer_id, reply } => {
                self.handle_doc_sync_reply(peer_id, reply).await?;
            }
            TransportEvent::BranchableSyncRequest {
                peer_id,
                request,
                token,
            } => {
                if let Err(error) = self.check_rate_limit(
                    &self.runtime.request_rate_limiter,
                    &peer_id,
                    "BranchableSyncRequest",
                ) {
                    return Err(self
                        .reject_branchable_sync(
                            &request.message_id,
                            &request.collection_id,
                            token,
                            RATE_LIMITED_MESSAGE,
                            error,
                        )
                        .await);
                }
                self.handle_branchable_sync_request(peer_id, request, token)
                    .await?;
            }
            TransportEvent::BranchableSyncReply { peer_id, reply } => {
                self.handle_branchable_sync_reply(peer_id, reply).await?;
            }
            TransportEvent::CarFetchRequest {
                peer_id,
                request,
                token,
            } => {
                if let Err(error) = self.check_rate_limit(
                    &self.runtime.request_rate_limiter,
                    &peer_id,
                    "CarFetchRequest",
                ) {
                    return Err(self.reject_car_fetch(&request.root_cid, token, error).await);
                }
                self.handle_car_fetch_request(peer_id, request, token)
                    .await?;
            }
            TransportEvent::CarFetchResponse {
                query_id,
                peer_id,
                root_cid,
                car_data,
            } => {
                if crate::sync::car::is_car_busy(&car_data) {
                    // A block-sync query hears busy in the transport's aggregate
                    // completion instead, once every provider has answered.
                    self.manager.diagnostics.record_car_busy_response();
                    tracing::debug!(
                        root_cid = %root_cid,
                        peer_id = %peer_id,
                        "Provider shed the CAR request as busy"
                    );
                    return Ok(());
                }
                let has_blocks =
                    !car_data.is_empty() && crate::sync::car::car_has_any_block(&car_data);
                let has_notices = crate::sync::car::decode_car_oversized(&car_data)
                    .is_ok_and(|notices| !notices.is_empty());
                let result = self
                    .handle_car_fetch_response(peer_id.clone(), root_cid, car_data)
                    .await;
                let disposition = result.as_ref().ok().copied();
                // Block-sync success is query-correlated with the CAR
                // response and becomes observable only after response storage.
                // Header-only responses retain the transport's aggregate
                // failure completion after all providers have answered.
                if let Some(query_id) = query_id {
                    if has_blocks || has_notices {
                        match disposition {
                            Some(car::CarIngestDisposition::Completed) => {
                                let outcome = if has_blocks {
                                    Ok(())
                                } else {
                                    Err(crate::transport::FetchFailureCause::NoBlocks)
                                };
                                self.handle_block_sync_complete(query_id, outcome, None)
                                    .await?;
                            }
                            Some(car::CarIngestDisposition::StorageContended) => {
                                self.handle_block_sync_deferred(query_id).await?;
                            }
                            Some(car::CarIngestDisposition::SizeLimit(cid)) => {
                                self.handle_car_size_limit(query_id, cid).await?;
                            }
                            None => {
                                self.handle_block_sync_complete(
                                    query_id,
                                    Err(crate::transport::FetchFailureCause::Error),
                                    result.as_ref().err().map(ToString::to_string),
                                )
                                .await?;
                            }
                        }
                    }
                }
                result.map(|_| ())?;
            }
            other => {
                let _ = other;
                tracing::trace!("Ignoring non-sync transport event");
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use blockstore::Blockstore;
    use blockstore::DefraBlockstore;
    use bytes::Bytes;
    use cid::Cid;
    use defra_core::{Block, CompositeDeltaPayload, CrdtDelta, DAGLink, LwwDeltaPayload};
    use std::sync::Arc;
    use storage::RegolithStore;

    use crate::error::Result as P2PResult;
    use crate::message::{
        BranchableSyncReply, BranchableSyncRequest, DocSyncReply, DocSyncRequest, PushLogBroadcast,
        PushLogReply, PushLogRequest, PushSEArtifactsRequest,
    };
    use crate::sync::{SyncConfig, SyncCoordinator, SyncEvent};
    use crate::topics::DefraTopic;
    use crate::transport::{MessageId, PeerAddr};
    use crate::{QueryId, ReplicatorInfo};

    #[derive(Clone)]
    pub(super) struct TestTransport {
        peer_id: PeerId,
        pubkey: Vec<u8>,
        published_raw: Arc<kovan_queue::seg_queue::SegQueue<String>>,
        connected: Vec<PeerId>,
        /// The DocSync and BranchableSync requests sent, as
        /// `doc:<peer>:<doc IDs>` or `collection:<peer>:<collection>`.
        pub(super) pulls: Arc<kovan_queue::seg_queue::SegQueue<String>>,
    }

    impl TestTransport {
        pub(super) fn new() -> Self {
            Self::with_peer_id(PeerId::new("local-peer".to_string()))
        }

        fn with_peer_id(peer_id: PeerId) -> Self {
            Self {
                peer_id,
                pubkey: vec![1, 2, 3],
                published_raw: Arc::new(kovan_queue::seg_queue::SegQueue::new()),
                connected: Vec::new(),
                pulls: Arc::new(kovan_queue::seg_queue::SegQueue::new()),
            }
        }

        pub(super) fn with_connected(mut self, peers: Vec<PeerId>) -> Self {
            self.connected = peers;
            self
        }
    }

    #[cfg_attr(not(target_arch = "wasm32"), async_trait)]
    #[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
    impl P2PTransport for TestTransport {
        type ResponseToken = ();

        fn local_peer_id(&self) -> &PeerId {
            &self.peer_id
        }

        fn local_public_key_proto(&self) -> &[u8] {
            &self.pubkey
        }

        fn sign(&self, _data: &[u8]) -> P2PResult<Vec<u8>> {
            Ok(vec![0])
        }

        async fn dial(&self, _peer_id: &PeerId, _addrs: Vec<PeerAddr>) -> P2PResult<()> {
            Ok(())
        }

        async fn disconnect(&self, _peer_id: &PeerId) -> P2PResult<()> {
            Ok(())
        }

        async fn connected_peers(&self) -> P2PResult<Vec<PeerId>> {
            Ok(self.connected.clone())
        }

        async fn listen_addresses(&self) -> P2PResult<Vec<PeerAddr>> {
            Ok(Vec::new())
        }

        async fn poll_until_connected(
            &self,
            _peer_id: &PeerId,
            _timeout: Duration,
        ) -> P2PResult<()> {
            Ok(())
        }

        async fn peer_addresses(&self) -> P2PResult<Vec<String>> {
            Ok(Vec::new())
        }

        async fn subscribe(&self, _topic: DefraTopic) -> P2PResult<bool> {
            Ok(true)
        }

        async fn unsubscribe(&self, _topic: DefraTopic) -> P2PResult<bool> {
            Ok(true)
        }

        async fn subscribe_raw(&self, _topic: String) -> P2PResult<bool> {
            Ok(true)
        }

        async fn publish_raw(&self, topic: String, _data: Vec<u8>) -> P2PResult<MessageId> {
            self.published_raw.push(topic);
            Ok(MessageId::new("noop".to_string()))
        }

        async fn publish(
            &self,
            _topic: DefraTopic,
            _msg: PushLogBroadcast,
        ) -> P2PResult<MessageId> {
            Ok(MessageId::new("noop".to_string()))
        }

        async fn topic_peers(&self, _topic: DefraTopic) -> P2PResult<Vec<PeerId>> {
            Ok(Vec::new())
        }

        async fn send_pushlog_response(
            &self,
            _token: Self::ResponseToken,
            _reply: PushLogReply,
        ) -> P2PResult<()> {
            Ok(())
        }

        async fn send_two_stream_request(
            &self,
            _peer_id: &PeerId,
            _req: PushLogRequest,
        ) -> P2PResult<PushLogReply> {
            Ok(PushLogReply::success("noop"))
        }

        async fn send_doc_sync_request(
            &self,
            peer_id: &PeerId,
            req: DocSyncRequest,
        ) -> P2PResult<()> {
            let pull = match req.start_after {
                Some(start_after) => format!(
                    "doc:{peer_id}:{}:{start_after}:{}",
                    req.doc_ids.join(","),
                    req.signature.is_some()
                ),
                None => format!("doc:{peer_id}:{}", req.doc_ids.join(",")),
            };
            self.pulls.push(pull);
            Ok(())
        }

        async fn send_branchable_sync_request(
            &self,
            peer_id: &PeerId,
            req: BranchableSyncRequest,
        ) -> P2PResult<()> {
            self.pulls
                .push(format!("collection:{peer_id}:{}", req.collection_id));
            Ok(())
        }

        async fn send_car_response_token(
            &self,
            _token: Self::ResponseToken,
            _car_data: Vec<u8>,
        ) -> P2PResult<()> {
            Ok(())
        }

        async fn send_doc_sync_response_token(
            &self,
            _token: Self::ResponseToken,
            _reply: DocSyncReply,
        ) -> P2PResult<()> {
            Ok(())
        }

        async fn send_branchable_sync_response_token(
            &self,
            _token: Self::ResponseToken,
            _reply: BranchableSyncReply,
        ) -> P2PResult<()> {
            Ok(())
        }

        async fn send_se_artifacts(
            &self,
            _peer_id: &PeerId,
            _req: PushSEArtifactsRequest,
        ) -> P2PResult<()> {
            Ok(())
        }

        async fn sync_blocks(
            &self,
            _root: Cid,
            _providers: Vec<PeerId>,
            _missing: Vec<Cid>,
        ) -> P2PResult<QueryId> {
            Ok(QueryId(999))
        }

        async fn cancel_sync(&self, _query_id: QueryId) -> P2PResult<bool> {
            Ok(true)
        }

        async fn create_replicator(
            &self,
            _peer_id: &PeerId,
            _collections: Vec<String>,
        ) -> P2PResult<()> {
            Ok(())
        }

        async fn delete_replicator(&self, _peer_id: &PeerId) -> P2PResult<()> {
            Ok(())
        }

        async fn list_replicators(&self) -> P2PResult<Vec<ReplicatorInfo>> {
            Ok(Vec::new())
        }

        async fn get_replicator(&self, _peer_id: &PeerId) -> P2PResult<Option<ReplicatorInfo>> {
            Ok(None)
        }

        async fn remove_replicator_collections(
            &self,
            _peer_id: &PeerId,
            _collections: Vec<String>,
        ) -> P2PResult<bool> {
            Ok(false)
        }

        async fn shutdown(&self) -> P2PResult<()> {
            Ok(())
        }
    }

    pub(super) fn create_lww_block(field_name: &str) -> (Cid, Vec<u8>) {
        let block = Block::new(
            CrdtDelta::Lww(LwwDeltaPayload {
                field_name: field_name.to_string(),
                priority: 1,
                collection_version_id: "schema1".to_string(),
                data: b"value".to_vec(),
            }),
            vec![],
            vec![],
        );
        let bytes = block.to_dag_cbor().expect("encode lww block");
        let cid = block.generate_cid().expect("generate lww cid");
        (cid, bytes)
    }

    pub(super) fn create_composite_block(
        _doc_id: &str,
        field_name: &str,
        field_cid: Cid,
    ) -> (Cid, Vec<u8>) {
        let block = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: "schema1".to_string(),
                priority: 1,
                status: 1,
            }),
            vec![],
            vec![DAGLink::new(field_name, field_cid)],
        );
        let bytes = block.to_dag_cbor().expect("encode composite block");
        let cid = block.generate_cid().expect("generate composite cid");
        (cid, bytes)
    }

    pub(super) fn make_broadcast(
        doc_id: &str,
        cid: Cid,
        block: Vec<u8>,
        collection_id: &str,
    ) -> PushLogBroadcast {
        PushLogBroadcast::new(
            doc_id.to_string(),
            Bytes::from(cid.to_bytes()),
            collection_id.to_string(),
            "creator1".to_string(),
            Bytes::from(block),
        )
    }

    /// A capacity refusal and an undecidable lookup are different outcomes, but
    /// gossip must keep the head for both: it has no reply and the origin never
    /// re-announces.
    #[nuclei::test(threads = 0)]
    async fn gossip_head_is_deferred_when_frontier_lookup_is_inconclusive() {
        check_gossip_deferral("doc0", "collection1", 0).await;
    }

    #[nuclei::test(threads = 0)]
    async fn gossip_head_is_deferred_when_an_unrelated_document_is_at_capacity() {
        check_gossip_deferral("doc1", "collection2", 1).await;
    }

    async fn check_gossip_deferral(offered_doc: &str, collection: &str, expected_sheds: u64) {
        use crate::sync::pending_store::{PendingDagStorage, PendingDagStore};

        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let transport = TestTransport::new();
        let (coordinator, _events) = SyncCoordinator::new(
            transport,
            blockstore.clone(),
            crate::network::test_network(),
            SyncConfig {
                // One slot, one link per root: the resident head below fills
                // both the slot and the origin's whole durable share.
                max_pending_dags: 1,
                max_pending_frontier_per_root: 1,
                ..SyncConfig::default()
            },
        )
        .await
        .expect("coordinator");
        let pending_store = Arc::new(PendingDagStore::new(Arc::new(
            RegolithStore::in_memory().unwrap(),
        )));
        coordinator
            .install_pending_dag_store(pending_store.clone())
            .await;
        // The hint's origin must be routable for an authenticated hint to be
        // kept.
        coordinator.peer_state().peer_connected("origin-peer");

        // The resident head: two distinct absent links, from the origin.
        let (first_leaf_cid, first_leaf) = create_lww_block("first");
        let (second_leaf_cid, second_leaf) = create_lww_block("second");
        // Two distinct absent links against a window of one: the resident
        // root's frontier is truncated, so it is searched for an omitted link.
        let resident_block = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: "schema1".to_string(),
                priority: 1,
                status: 1,
            }),
            vec![],
            vec![
                DAGLink::new("first", first_leaf_cid),
                DAGLink::new("second", second_leaf_cid),
            ],
        )
        .to_dag_cbor()
        .expect("encode resident head");
        let resident_cid = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: "schema1".to_string(),
                priority: 1,
                status: 1,
            }),
            vec![],
            vec![
                DAGLink::new("first", first_leaf_cid),
                DAGLink::new("second", second_leaf_cid),
            ],
        )
        .generate_cid()
        .expect("resident cid");
        let mut resident = make_broadcast("doc0", resident_cid, resident_block, "collection1");
        resident.source_peer_id = Some("origin-peer".to_string());
        resident.authenticate_origin_peer("origin-peer".to_string());
        resident.authenticate_source_peer("origin-peer".to_string());
        coordinator
            .handle_gossip_message(
                PeerId::new("origin-peer".to_string()),
                resident,
                "collection1".to_string(),
            )
            .await
            .expect("the resident head is kept");
        assert_eq!(coordinator.pending_dag_count(), 1, "the slot is filled");
        let resident_dag = coordinator
            .manager()
            .pending_dag_snapshot(&resident_cid)
            .expect("resident");
        assert_eq!(resident_dag.missing.len(), 1, "the window is truncated");
        assert!(resident_dag.omitted_links, "the truncation is recorded");

        // The resident head's block is gone, so a lookup cannot decide.
        blockstore.delete(&resident_cid).await.expect("delete");
        // A retry of the missing root is equally inconclusive: it cannot stand
        // in for a walk, so it must not clear the record.
        assert!(
            !coordinator
                .manager()
                .retry_pending_dag(&resident_cid)
                .await
                .unwrap(),
            "a missing root is not ready"
        );
        assert!(
            coordinator
                .manager()
                .pending_dag_snapshot(&resident_cid)
                .unwrap()
                .omitted_links,
            "retry does not prove the frontier is complete"
        );

        let shed_before = coordinator
            .manager()
            .diagnostics()
            .snapshot()
            .pending_dag_capacity_shed;
        let deferred_before = coordinator
            .manager()
            .diagnostics()
            .snapshot()
            .gossip_heads_deferred;

        if expected_sheds == 0 {
            let (cid, bytes) = if resident_dag.missing.contains(&first_leaf_cid) {
                (second_leaf_cid, second_leaf)
            } else {
                (first_leaf_cid, first_leaf)
            };
            let mut leaf = make_broadcast("doc0", cid, bytes, "collection1");
            leaf.source_peer_id = Some("origin-peer".to_string());
            leaf.authenticate_origin_peer("origin-peer".to_string());
            leaf.authenticate_source_peer("origin-peer".to_string());
            let result = coordinator
                .handle_gossip_message(
                    PeerId::new("origin-peer".to_string()),
                    leaf,
                    "collection1".to_string(),
                )
                .await;
            assert!(matches!(
                result,
                Err(crate::error::Error::PendingDagLookupInconclusive)
            ));
            assert!(!blockstore.has(&cid).await.unwrap());
        }

        // Only a sibling in the same collection probes the unreadable root.
        let (field_cid, _) = create_lww_block("other");
        let (other_cid, other_block) = create_composite_block(offered_doc, "other", field_cid);
        let mut message = make_broadcast(offered_doc, other_cid, other_block, collection);
        message.source_peer_id = Some("origin-peer".to_string());
        message.authenticate_origin_peer("origin-peer".to_string());
        message.authenticate_source_peer("origin-peer".to_string());
        let outcome = coordinator
            .handle_gossip_message(
                PeerId::new("origin-peer".to_string()),
                message,
                collection.to_string(),
            )
            .await;
        assert!(
            outcome.is_ok(),
            "the head is kept, not refused: {outcome:?}"
        );

        let kept = pending_store.load_all().await.unwrap();
        assert!(
            kept.iter().any(|(root, _)| *root == other_cid),
            "the head is kept durably: {kept:?}"
        );
        let diagnostics = coordinator.manager().diagnostics().snapshot();
        assert_eq!(
            diagnostics.gossip_heads_deferred - deferred_before,
            1,
            "kept by the deferral, not by ordinary admission"
        );
        assert_eq!(
            diagnostics.pending_dag_capacity_shed - shed_before,
            expected_sheds,
            "only an unrelated offer is refused for capacity"
        );
    }

    #[nuclei::test(threads = 0)]
    async fn gossip_root_only_relay_cannot_become_durable_recovery_provider() {
        use crate::sync::pending_store::{PendingDagStorage, PendingDagStore};

        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let transport = TestTransport::new();
        let (coordinator, mut events) = SyncCoordinator::new(
            transport,
            blockstore,
            crate::network::test_network(),
            SyncConfig::default(),
        )
        .await
        .expect("coordinator");
        let pending_store = Arc::new(PendingDagStore::new(Arc::new(
            RegolithStore::in_memory().unwrap(),
        )));
        coordinator
            .install_pending_dag_store(pending_store.clone())
            .await;

        let (field_cid, _field_block) = create_lww_block("name");
        let (root_cid, root_block) = create_composite_block("doc123", "name", field_cid);
        let mut message = make_broadcast("doc123", root_cid, root_block, "collection1");
        message.source_peer_id = Some("origin-peer".to_string());
        message.authenticate_origin_peer("origin-peer".to_string());
        message.authenticate_source_peer("relay-peer".to_string());

        let result = coordinator
            .handle_gossip_message(
                PeerId::new("relay-peer".to_string()),
                message,
                "collection1".to_string(),
            )
            .await;

        assert!(
            result.is_ok(),
            "an unroutable origin's hint is parked, not refused: {result:?}"
        );
        assert_eq!(coordinator.sync_status().await.gossip_hints_parked_total, 1);
        assert!(events.try_recv().is_err());
        assert!(pending_store.load_all().await.unwrap().is_empty());
    }

    /// pinc carries topics through hubs and can deliver a hint straight from
    /// its signed origin even though the transport never dialed that peer. The
    /// propagation hop then *is* the origin, but it is not a peer the fetcher
    /// can use: `transport.connected_peers()` does not list it, so a durable
    /// obligation bound to it defers "until the provider reconnects" forever.
    /// Such a hint must stay advisory.
    #[nuclei::test(threads = 0)]
    async fn gossip_origin_unknown_to_transport_does_not_create_durable_obligation() {
        use crate::sync::pending_store::{PendingDagStorage, PendingDagStore};

        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let transport = TestTransport::new();
        let (coordinator, mut events) = SyncCoordinator::new(
            transport,
            blockstore,
            crate::network::test_network(),
            SyncConfig::default(),
        )
        .await
        .expect("coordinator");
        let pending_store = Arc::new(PendingDagStore::new(Arc::new(
            RegolithStore::in_memory().unwrap(),
        )));
        coordinator
            .install_pending_dag_store(pending_store.clone())
            .await;
        // Deliberately no `peer_connected("origin-peer")`: the transport has
        // no route to the peer that is handing us the hint.

        let (field_cid, _field_block) = create_lww_block("name");
        let (root_cid, root_block) = create_composite_block("doc123", "name", field_cid);
        let mut message = make_broadcast("doc123", root_cid, root_block, "collection1");
        message.source_peer_id = Some("origin-peer".to_string());
        message.authenticate_origin_peer("origin-peer".to_string());
        message.authenticate_source_peer("origin-peer".to_string());

        let result = coordinator
            .handle_gossip_message(
                PeerId::new("origin-peer".to_string()),
                message,
                "collection1".to_string(),
            )
            .await;

        assert!(
            result.is_ok(),
            "an unroutable origin's hint is parked for replay, got {result:?}"
        );
        assert!(events.try_recv().is_err());
        assert!(
            pending_store.load_all().await.unwrap().is_empty(),
            "no durable fetch obligation may be bound to an unreachable origin"
        );
        assert_eq!(coordinator.sync_status().await.gossip_hints_parked_total, 1);

        // The origin connects: the parked hint is replayed through the normal
        // gossip path and becomes an ordinary durable recovery obligation.
        coordinator
            .handle_transport_event(TransportEvent::PeerConnected(PeerId::new(
                "origin-peer".to_string(),
            )))
            .await
            .expect("peer connected handled");

        wait_for_replayed(&coordinator, 1).await;
        let status = coordinator.sync_status().await;
        assert_eq!(status.gossip_hints_parked_total, 1);
        assert_eq!(status.gossip_hints_replayed_total, 1);
        assert_eq!(
            coordinator.dispatch_due_pending_dag_fetches_for_test(crate::rt::time::Instant::now()),
            1
        );
        match events.try_recv().expect("clock-driven DagNeedsFetch event") {
            SyncEvent::DagNeedsFetch {
                root_cid: event_root,
                sender_peer,
                providers,
                ..
            } => {
                assert_eq!(event_root, root_cid);
                assert_eq!(sender_peer.as_deref(), Some("origin-peer"));
                assert_eq!(providers, vec!["origin-peer".to_string()]);
            }
            other => panic!("expected DagNeedsFetch, got {other:?}"),
        }
        let records = pending_store.load_all().await.expect("load pending roots");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].0, root_cid);
        assert_eq!(records[0].1.source_peer.as_deref(), Some("origin-peer"));
    }

    /// A full parked-head-hint table evicts the oldest hint of the origin
    /// (per-origin cap) or the oldest overall (total cap) and counts it, while
    /// the surviving hints still replay when their origins connect.
    #[nuclei::test(threads = 0)]
    async fn parked_head_hint_caps_evict_the_oldest_hint() {
        use crate::sync::pending_store::{PendingDagStorage, PendingDagStore};

        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let (coordinator, _events) = SyncCoordinator::new(
            TestTransport::new(),
            blockstore,
            crate::network::test_network(),
            SyncConfig {
                gossip_hint_max_per_origin: 2,
                gossip_hint_max_total: 3,
                ..SyncConfig::default()
            },
        )
        .await
        .expect("coordinator");
        let pending_store = Arc::new(PendingDagStore::new(Arc::new(
            RegolithStore::in_memory().unwrap(),
        )));
        coordinator
            .install_pending_dag_store(pending_store.clone())
            .await;

        let hint = |doc: &str, origin: &str| {
            let (field_cid, _) = create_lww_block(doc);
            let (root_cid, root_block) = create_composite_block(doc, doc, field_cid);
            let mut message = make_broadcast(doc, root_cid, root_block, "collection1");
            message.source_peer_id = Some(origin.to_string());
            message.authenticate_origin_peer(origin.to_string());
            message.authenticate_source_peer(origin.to_string());
            (root_cid, message)
        };

        // Three hints from origin-a against a per-origin cap of two: the
        // oldest (a1) is evicted.
        let (a1, a1_msg) = hint("doc-a1", "origin-a");
        let (a2, a2_msg) = hint("doc-a2", "origin-a");
        let (a3, a3_msg) = hint("doc-a3", "origin-a");
        for msg in [a1_msg, a2_msg] {
            coordinator
                .handle_gossip_message(
                    PeerId::new("origin-a".to_string()),
                    msg,
                    "collection1".to_string(),
                )
                .await
                .expect("parked");
        }
        coordinator
            .handle_gossip_message(
                PeerId::new("origin-a".to_string()),
                a3_msg,
                "collection1".to_string(),
            )
            .await
            .expect("parked");
        assert_eq!(
            coordinator.sync_status().await.gossip_hints_evicted_total,
            1
        );

        // Two hints from origin-b against a total cap of three: the oldest
        // overall (a2) is evicted.
        let (b1, b1_msg) = hint("doc-b1", "origin-b");
        let (b2, b2_msg) = hint("doc-b2", "origin-b");
        for msg in [b1_msg, b2_msg] {
            coordinator
                .handle_gossip_message(
                    PeerId::new("origin-b".to_string()),
                    msg,
                    "collection1".to_string(),
                )
                .await
                .expect("parked");
        }
        let status = coordinator.sync_status().await;
        assert_eq!(status.gossip_hints_parked_total, 5);
        assert_eq!(status.gossip_hints_evicted_total, 2);

        for origin in ["origin-a", "origin-b"] {
            coordinator
                .handle_transport_event(TransportEvent::PeerConnected(PeerId::new(
                    origin.to_string(),
                )))
                .await
                .expect("peer connected handled");
        }
        wait_for_replayed(&coordinator, 3).await;
        let status = coordinator.sync_status().await;
        assert_eq!(status.gossip_hints_replayed_total, 3);

        let roots: Vec<_> = pending_store
            .load_all()
            .await
            .expect("load pending roots")
            .into_iter()
            .map(|(root, _)| root)
            .collect();
        assert!(roots.contains(&a3), "the newest origin-a hint survives");
        assert!(roots.contains(&b1), "b1 survives within the total cap");
        assert!(roots.contains(&b2), "b2 survives within the total cap");
        assert!(!roots.contains(&a1), "the oldest origin-a hint was evicted");
        assert!(!roots.contains(&a2), "a2 was evicted by the total cap");
        assert_eq!(roots.len(), 3, "a3, b1 and b2 remain: {roots:?}");
    }

    /// The same head hint arriving twice for an unroutable origin is parked
    /// once and replayed once when that origin connects.
    #[nuclei::test(threads = 0)]
    async fn duplicate_parked_head_hint_is_not_parked_twice() {
        use crate::sync::pending_store::{PendingDagStorage, PendingDagStore};

        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let (coordinator, _events) = SyncCoordinator::new(
            TestTransport::new(),
            blockstore,
            crate::network::test_network(),
            SyncConfig::default(),
        )
        .await
        .expect("coordinator");
        let pending_store = Arc::new(PendingDagStore::new(Arc::new(
            RegolithStore::in_memory().unwrap(),
        )));
        coordinator
            .install_pending_dag_store(pending_store.clone())
            .await;

        let (field_cid, _) = create_lww_block("name");
        let (root_cid, root_block) = create_composite_block("doc123", "name", field_cid);
        let mut message = make_broadcast("doc123", root_cid, root_block, "collection1");
        message.source_peer_id = Some("origin-peer".to_string());
        message.authenticate_origin_peer("origin-peer".to_string());
        message.authenticate_source_peer("relay-peer".to_string());
        for _ in 0..2 {
            coordinator
                .handle_gossip_message(
                    PeerId::new("relay-peer".to_string()),
                    message.clone(),
                    "collection1".to_string(),
                )
                .await
                .expect("parked");
        }
        let status = coordinator.sync_status().await;
        assert_eq!(status.gossip_hints_parked_total, 1);

        coordinator
            .handle_transport_event(TransportEvent::PeerConnected(PeerId::new(
                "origin-peer".to_string(),
            )))
            .await
            .expect("peer connected handled");
        wait_for_replayed(&coordinator, 1).await;
        let status = coordinator.sync_status().await;
        assert_eq!(status.gossip_hints_replayed_total, 1);
        assert_eq!(pending_store.load_all().await.unwrap().len(), 1);
    }

    /// Poll until the background replay has counted `expected` hints as
    /// replayed, under a deadline instead of assuming the connect handler
    /// replayed them inline.
    async fn wait_for_replayed(coordinator: &SyncCoordinator, expected: u64) {
        crate::rt::time::timeout(Duration::from_secs(5), async {
            loop {
                if coordinator.sync_status().await.gossip_hints_replayed_total >= expected {
                    break;
                }
                crate::rt::yield_now().await;
            }
        })
        .await
        .expect("parked head hints were not replayed before the deadline");
    }

    /// A retryable processing failure during replay keeps the hint with its
    /// original expiry and byte charge; the next scheduled attempt replays it.
    #[nuclei::test(threads = 0)]
    async fn transient_replay_failure_retains_parked_hint_until_retry() {
        use crate::sync::manager::BlockingPendingDagStore;
        use crate::sync::pending_store::PendingDagStorage;

        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store.clone(), true));
        let (coordinator, _events) = SyncCoordinator::new(
            TestTransport::new(),
            blockstore,
            crate::network::test_network(),
            SyncConfig::default(),
        )
        .await
        .expect("coordinator");
        let (field_cid, _) = create_lww_block("name");
        let (root_cid, root_block) = create_composite_block("doc123", "name", field_cid);
        let pending_store = Arc::new(BlockingPendingDagStore::refusing_once(
            store.clone(),
            root_cid,
        ));
        coordinator
            .install_pending_dag_store(pending_store.clone())
            .await;

        let mut message = make_broadcast("doc123", root_cid, root_block, "collection1");
        message.source_peer_id = Some("origin-peer".to_string());
        message.authenticate_origin_peer("origin-peer".to_string());
        message.authenticate_source_peer("relay-peer".to_string());
        coordinator
            .handle_gossip_message(
                PeerId::new("relay-peer".to_string()),
                message,
                "collection1".to_string(),
            )
            .await
            .expect("parked");

        coordinator
            .handle_transport_event(TransportEvent::PeerConnected(PeerId::new(
                "origin-peer".to_string(),
            )))
            .await
            .expect("peer connected handled");

        // First registration is blocked and refused: a transient failure.
        crate::rt::time::timeout(
            Duration::from_secs(2),
            pending_store.register_entered.notified(),
        )
        .await
        .expect("replay reached storage");
        pending_store.register_release.notify_one();

        crate::rt::time::timeout(Duration::from_secs(2), async {
            loop {
                if coordinator.access.parked_hints.has_origin("origin-peer") {
                    break;
                }
                crate::rt::yield_now().await;
            }
        })
        .await
        .expect("a retryable replay failure must retain the hint");

        // The retained hint is retried on the bounded schedule and succeeds.
        wait_for_replayed(&coordinator, 1).await;
        let status = coordinator.sync_status().await;
        assert_eq!(status.gossip_hints_parked_total, 1);
        assert_eq!(status.gossip_hints_replayed_total, 1);
        assert_eq!(status.gossip_hints_evicted_total, 0);
        let records = pending_store.load_all().await.expect("load pending roots");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].0, root_cid);
    }

    /// A permanent validation failure during replay is terminal: the hint is
    /// taken and dropped rather than retained for retry.
    #[nuclei::test(threads = 0)]
    async fn permanent_replay_failure_drops_parked_hint() {
        use crate::sync::pending_store::{PendingDagStorage, PendingDagStore};

        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let (coordinator, _events) = SyncCoordinator::new(
            TestTransport::new(),
            blockstore,
            crate::network::test_network(),
            SyncConfig::default(),
        )
        .await
        .expect("coordinator");
        let pending_store = Arc::new(PendingDagStore::new(Arc::new(
            RegolithStore::in_memory().unwrap(),
        )));
        coordinator
            .install_pending_dag_store(pending_store.clone())
            .await;

        // A composite head with the reserved priority is rejected at
        // processing with a permanent error before any durable registration.
        let (field_cid, _) = create_lww_block("name");
        let block = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: "schema1".to_string(),
                priority: u64::MAX,
                status: 1,
            }),
            vec![],
            vec![DAGLink::new("name", field_cid)],
        );
        let root_block = block.to_dag_cbor().expect("encode composite block");
        let root_cid = block.generate_cid().expect("generate composite cid");
        let mut message = make_broadcast("doc123", root_cid, root_block, "collection1");
        message.source_peer_id = Some("origin-peer".to_string());
        message.authenticate_origin_peer("origin-peer".to_string());
        message.authenticate_source_peer("relay-peer".to_string());
        coordinator
            .handle_gossip_message(
                PeerId::new("relay-peer".to_string()),
                message,
                "collection1".to_string(),
            )
            .await
            .expect("parked");
        assert_eq!(coordinator.sync_status().await.gossip_hints_parked_total, 1);

        coordinator
            .handle_transport_event(TransportEvent::PeerConnected(PeerId::new(
                "origin-peer".to_string(),
            )))
            .await
            .expect("peer connected handled");

        // The permanent failure must release the hint's reservation and
        // leave no durable registration.
        crate::rt::time::timeout(Duration::from_secs(2), async {
            loop {
                if !coordinator.access.parked_hints.has_origin("origin-peer")
                    && coordinator.access.parked_hints.bytes_len() == 0
                {
                    break;
                }
                crate::rt::yield_now().await;
            }
        })
        .await
        .expect("a permanent replay failure must drop the hint");

        let status = coordinator.sync_status().await;
        assert_eq!(status.gossip_hints_parked_total, 1);
        assert_eq!(status.gossip_hints_replayed_total, 0);
        assert_eq!(status.gossip_hints_evicted_total, 0);
        assert!(pending_store.load_all().await.unwrap().is_empty());
    }

    /// A signed origin may use a non-canonical pinc spelling; it is parked and
    /// replayed under the canonical spelling the transport connects with.
    #[nuclei::test(threads = 0)]
    async fn non_canonical_origin_spelling_is_canonicalized_and_replayed_on_connect() {
        use crate::sync::pending_store::{PendingDagStorage, PendingDagStore};

        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let (coordinator, _events) = SyncCoordinator::new(
            TestTransport::new(),
            blockstore,
            crate::network::test_network(),
            SyncConfig::default(),
        )
        .await
        .expect("coordinator");
        let pending_store = Arc::new(PendingDagStore::new(Arc::new(
            RegolithStore::in_memory().unwrap(),
        )));
        coordinator
            .install_pending_dag_store(pending_store.clone())
            .await;

        let upper = "A".repeat(64);
        let lower = "a".repeat(64);
        let (field_cid, _) = create_lww_block("name");
        let (root_cid, root_block) = create_composite_block("doc123", "name", field_cid);
        let mut message = make_broadcast("doc123", root_cid, root_block, "collection1");
        message.source_peer_id = Some(upper.clone());
        message.authenticate_origin_peer(upper);
        message.authenticate_source_peer("relay-peer".to_string());
        coordinator
            .handle_gossip_message(
                PeerId::new("relay-peer".to_string()),
                message,
                "collection1".to_string(),
            )
            .await
            .expect("parked");
        assert_eq!(coordinator.sync_status().await.gossip_hints_parked_total, 1);
        assert!(
            coordinator.access.parked_hints.has_origin(&lower),
            "the non-canonical origin is parked under its canonical spelling"
        );

        coordinator
            .handle_transport_event(TransportEvent::PeerConnected(PeerId::new(lower)))
            .await
            .expect("peer connected handled");
        wait_for_replayed(&coordinator, 1).await;
        let records = pending_store.load_all().await.expect("load pending roots");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].0, root_cid);
    }

    /// A hint larger than the whole parked byte cap is counted as oversized
    /// and is neither parked nor evicting another hint.
    #[nuclei::test(threads = 0)]
    async fn oversized_parked_hint_is_counted_oversized_and_not_parked() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let (coordinator, _events) = SyncCoordinator::new(
            TestTransport::new(),
            blockstore,
            crate::network::test_network(),
            SyncConfig {
                gossip_hint_max_bytes: 1,
                ..SyncConfig::default()
            },
        )
        .await
        .expect("coordinator");

        let (field_cid, _) = create_lww_block("name");
        let (root_cid, root_block) = create_composite_block("doc123", "name", field_cid);
        let mut message = make_broadcast("doc123", root_cid, root_block, "collection1");
        message.source_peer_id = Some("origin-peer".to_string());
        message.authenticate_origin_peer("origin-peer".to_string());
        message.authenticate_source_peer("relay-peer".to_string());
        coordinator
            .handle_gossip_message(
                PeerId::new("relay-peer".to_string()),
                message,
                "collection1".to_string(),
            )
            .await
            .expect("handled");
        let status = coordinator.sync_status().await;
        assert_eq!(status.gossip_hints_oversized_total, 1);
        assert_eq!(status.gossip_hints_parked_total, 0);
        assert_eq!(status.gossip_hints_evicted_total, 0);
        assert!(!coordinator.access.parked_hints.has_origin("origin-peer"));
    }

    /// A hint the receive gate refuses is not parked even when its origin is
    /// unroutable.
    #[nuclei::test(threads = 0)]
    async fn receive_gate_refused_unroutable_hint_is_not_parked() {
        struct RefuseAll;

        #[async_trait]
        impl crate::sync::receive_gate::ReceiveGate for RefuseAll {
            async fn allows(
                &self,
                _collection_id: &str,
                _doc_id: &str,
                _head: &[u8],
                _blocks: &dyn crate::sync::receive_gate::GateBlocks,
            ) -> crate::error::Result<bool> {
                Ok(false)
            }
        }

        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let (coordinator, _events) = SyncCoordinator::new(
            TestTransport::new(),
            blockstore,
            crate::network::test_network(),
            SyncConfig::default(),
        )
        .await
        .expect("coordinator");
        coordinator.set_receive_gate(Arc::new(RefuseAll));

        let (field_cid, _) = create_lww_block("name");
        let (root_cid, root_block) = create_composite_block("doc123", "name", field_cid);
        let mut message = make_broadcast("doc123", root_cid, root_block, "collection1");
        message.source_peer_id = Some("origin-peer".to_string());
        message.authenticate_origin_peer("origin-peer".to_string());
        message.authenticate_source_peer("relay-peer".to_string());
        coordinator
            .handle_gossip_message(
                PeerId::new("relay-peer".to_string()),
                message,
                "collection1".to_string(),
            )
            .await
            .expect("handled");

        let status = coordinator.sync_status().await;
        assert_eq!(status.gossip_hints_parked_total, 0);
        assert_eq!(status.receive_gate_refusals, 1);
        assert_eq!(status.gossip_hints_evicted_total, 0);
        assert!(!coordinator.access.parked_hints.has_origin("origin-peer"));
    }

    /// An idle node reports expired parked hints as evictions when sync status
    /// is read, without waiting for a park or take to prune them.
    #[nuclei::test(start_paused = true)]
    async fn expired_parked_hint_is_counted_when_sync_status_is_read() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let (coordinator, _events) = SyncCoordinator::new(
            TestTransport::new(),
            blockstore,
            crate::network::test_network(),
            SyncConfig {
                gossip_hint_ttl: Duration::from_secs(1),
                ..SyncConfig::default()
            },
        )
        .await
        .expect("coordinator");

        let (field_cid, _) = create_lww_block("name");
        let (root_cid, root_block) = create_composite_block("doc123", "name", field_cid);
        let mut message = make_broadcast("doc123", root_cid, root_block, "collection1");
        message.source_peer_id = Some("origin-peer".to_string());
        message.authenticate_origin_peer("origin-peer".to_string());
        message.authenticate_source_peer("relay-peer".to_string());
        coordinator
            .handle_gossip_message(
                PeerId::new("relay-peer".to_string()),
                message,
                "collection1".to_string(),
            )
            .await
            .expect("parked");
        assert_eq!(
            coordinator.sync_status().await.gossip_hints_evicted_total,
            0
        );

        nuclei::time::advance(Duration::from_secs(2)).await;
        let status = coordinator.sync_status().await;
        assert_eq!(status.gossip_hints_evicted_total, 1);
        assert_eq!(status.gossip_hints_parked_total, 1);
        assert!(!coordinator.access.parked_hints.has_origin("origin-peer"));
        assert_eq!(
            coordinator.sync_status().await.gossip_hints_evicted_total,
            1,
            "an expired hint is counted once"
        );
    }

    /// A connect that lands between the authorization check and the park
    /// must still wake the hint: the connect's drain already ran and missed
    /// it, so the park sees the live route and schedules replay itself.
    #[nuclei::test(threads = 0)]
    async fn parked_hint_after_concurrent_origin_connect_is_replayed() {
        use crate::sync::pending_store::{PendingDagStorage, PendingDagStore};

        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let (coordinator, _events) = SyncCoordinator::new(
            TestTransport::new(),
            blockstore,
            crate::network::test_network(),
            SyncConfig::default(),
        )
        .await
        .expect("coordinator");
        let pending_store = Arc::new(PendingDagStore::new(Arc::new(
            RegolithStore::in_memory().unwrap(),
        )));
        coordinator
            .install_pending_dag_store(pending_store.clone())
            .await;

        let (field_cid, _) = create_lww_block("name");
        let (root_cid, root_block) = create_composite_block("doc123", "name", field_cid);
        let mut message = make_broadcast("doc123", root_cid, root_block, "collection1");
        message.source_peer_id = Some("origin-peer".to_string());
        message.authenticate_origin_peer("origin-peer".to_string());
        message.authenticate_source_peer("relay-peer".to_string());
        let propagation_source = PeerId::new("relay-peer".to_string());

        // The gossip task authorizes while the origin is still unroutable.
        let unauthorized = coordinator
            .authorize_gossip_hint(&propagation_source, &message, "collection1")
            .expect("authorized headline checks");
        let origin = match unauthorized {
            super::gossip::GossipHintAuthorization::UnroutableOrigin(origin) => origin,
            _ => panic!("expected an unroutable origin"),
        };

        // The connect handler runs and drains an empty table before the
        // gossip task gets to park.
        coordinator
            .handle_transport_event(TransportEvent::PeerConnected(PeerId::new(origin.clone())))
            .await
            .expect("peer connected handled");
        coordinator.park_gossip_hint(
            origin,
            propagation_source,
            message,
            "collection1".to_string(),
            false,
        );

        wait_for_replayed(&coordinator, 1).await;
        let records = pending_store.load_all().await.expect("load pending roots");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].0, root_cid);
    }

    #[nuclei::test(threads = 0)]
    #[mantra_macros::req_test("defra.net.local_only")]
    async fn a_catalog_failure_parks_both_overflow_paths() {
        struct Unavailable;

        #[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
        #[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
        impl crate::sync::collection_policy::CollectionReplicationPolicy for Unavailable {
            async fn is_local_collection(&self, _: &str) -> crate::error::Result<bool> {
                Err(crate::error::Error::ReceiveGateUnavailable(
                    "catalog offline".into(),
                ))
            }

            async fn is_local_collection_version(&self, _: &str) -> crate::error::Result<bool> {
                Err(crate::error::Error::ReceiveGateUnavailable(
                    "catalog offline".into(),
                ))
            }
        }

        for dropped in [false, true] {
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            let blockstore = Arc::new(DefraBlockstore::new(store, true));
            let (coordinator, _events) = SyncCoordinator::new(
                TestTransport::new(),
                blockstore,
                crate::network::test_network(),
                SyncConfig::default(),
            )
            .await
            .expect("coordinator");

            let (field_cid, _) = create_lww_block("name");
            let (root_cid, root_block) = create_composite_block("doc123", "name", field_cid);
            let mut message = make_broadcast("doc123", root_cid, root_block, "collection1");
            message.source_peer_id = Some("origin-peer".to_string());
            message.authenticate_origin_peer("origin-peer".to_string());
            message.authenticate_source_peer("relay-peer".to_string());
            let relay = PeerId::new("relay-peer".to_string());

            assert!(coordinator.set_collection_replication_policy(Arc::new(Unavailable)));
            coordinator
                .handle_transport_event(TransportEvent::PeerConnected(PeerId::new(
                    "origin-peer".into(),
                )))
                .await
                .unwrap();
            if dropped {
                coordinator
                    .report_dropped_gossip(relay, message, "collection1".into())
                    .await;
            } else {
                coordinator
                    .defer_refused_gossip(relay, message, "collection1".into())
                    .await;
            }
            assert_eq!(coordinator.sync_status().await.gossip_hints_parked_total, 1);
        }
    }

    /// A refused or dropped document-topic hint for an unfollowed document is
    /// filtered before authorization, so it is neither parked nor counted as
    /// parked on either deferred path.
    #[nuclei::test(threads = 0)]
    async fn refused_and_dropped_unfollowed_document_gossip_is_not_parked() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let (coordinator, _events) = SyncCoordinator::new(
            TestTransport::new(),
            blockstore,
            crate::network::test_network(),
            SyncConfig::default(),
        )
        .await
        .expect("coordinator");

        let (field_cid, _) = create_lww_block("name");
        let (root_cid, root_block) = create_composite_block("doc123", "name", field_cid);
        let mut message = make_broadcast("doc123", root_cid, root_block, "collection1");
        message.source_peer_id = Some("origin-peer".to_string());
        message.authenticate_origin_peer("origin-peer".to_string());
        message.authenticate_source_peer("relay-peer".to_string());
        let relay = PeerId::new("relay-peer".to_string());

        coordinator
            .defer_refused_gossip(relay.clone(), message.clone(), "doc123".to_string())
            .await;
        coordinator
            .report_dropped_gossip(relay, message, "doc123".to_string())
            .await;

        let status = coordinator.sync_status().await;
        assert_eq!(status.gossip_hints_parked_total, 0);
        assert_eq!(status.gossip_unfollowed_dropped_total, 2);
    }

    /// Connecting a peer returns without waiting for parked-hint replay:
    /// replay runs on a tracked background task, so the peer-connected
    /// completion slot is free while a hint's storage work is still pending.
    #[nuclei::test(threads = 0)]
    async fn peer_connect_does_not_wait_for_parked_hint_replay_storage() {
        use crate::sync::manager::BlockingPendingDagStore;

        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store.clone(), true));
        let (coordinator, _events) = SyncCoordinator::new(
            TestTransport::new(),
            blockstore,
            crate::network::test_network(),
            SyncConfig::default(),
        )
        .await
        .expect("coordinator");
        let pending_store = Arc::new(BlockingPendingDagStore::blocking_all(store));
        coordinator
            .install_pending_dag_store(pending_store.clone())
            .await;

        let (field_cid, _) = create_lww_block("name");
        let (root_cid, root_block) = create_composite_block("doc123", "name", field_cid);
        let mut message = make_broadcast("doc123", root_cid, root_block, "collection1");
        message.source_peer_id = Some("origin-peer".to_string());
        message.authenticate_origin_peer("origin-peer".to_string());
        message.authenticate_source_peer("relay-peer".to_string());
        coordinator
            .handle_gossip_message(
                PeerId::new("relay-peer".to_string()),
                message,
                "collection1".to_string(),
            )
            .await
            .expect("parked");

        crate::rt::time::timeout(Duration::from_secs(2), async {
            coordinator
                .handle_transport_event(TransportEvent::PeerConnected(PeerId::new(
                    "origin-peer".to_string(),
                )))
                .await
                .expect("peer connected handled");
        })
        .await
        .expect("peer connected must return before replay storage finishes");
        // The replay task is now blocked in storage, holding the hint out of
        // the parked table: it was spawned off the completion lane.
        crate::rt::time::timeout(
            Duration::from_secs(2),
            pending_store.register_entered.notified(),
        )
        .await
        .expect("replay reached storage on its background task");
        assert_eq!(
            coordinator.sync_status().await.gossip_hints_replayed_total,
            0
        );
        pending_store.register_release.notify_one();
        wait_for_replayed(&coordinator, 1).await;
    }

    /// A hint whose origin disconnects during replay is re-parked without
    /// counting it as parked twice or as replayed, then replays once on the
    /// next connect.
    #[nuclei::test(threads = 0)]
    async fn parked_hint_re_parked_on_disconnect_is_counted_once() {
        use crate::sync::pending_store::{PendingDagStorage, PendingDagStore};

        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let (coordinator, _events) = SyncCoordinator::new(
            TestTransport::new(),
            blockstore,
            crate::network::test_network(),
            SyncConfig::default(),
        )
        .await
        .expect("coordinator");
        let pending_store = Arc::new(PendingDagStore::new(Arc::new(
            RegolithStore::in_memory().unwrap(),
        )));
        coordinator
            .install_pending_dag_store(pending_store.clone())
            .await;

        let (field_cid, _) = create_lww_block("name");
        let (root_cid, root_block) = create_composite_block("doc123", "name", field_cid);
        let mut message = make_broadcast("doc123", root_cid, root_block, "collection1");
        message.source_peer_id = Some("origin-peer".to_string());
        message.authenticate_origin_peer("origin-peer".to_string());
        message.authenticate_source_peer("relay-peer".to_string());
        let relay = PeerId::new("relay-peer".to_string());
        coordinator
            .handle_gossip_message(relay.clone(), message.clone(), "collection1".to_string())
            .await
            .expect("parked");
        assert_eq!(coordinator.sync_status().await.gossip_hints_parked_total, 1);

        // Simulate replay taking the hint and finding the origin gone.
        let taken = coordinator.access.parked_hints.take_origin("origin-peer");
        assert_eq!(taken.len(), 1);
        coordinator
            .handle_transport_event(TransportEvent::PeerDisconnected(PeerId::new(
                "origin-peer".to_string(),
            )))
            .await
            .expect("peer disconnected handled");
        coordinator.park_gossip_hint(
            "origin-peer".to_string(),
            relay,
            message,
            "collection1".to_string(),
            true,
        );
        let status = coordinator.sync_status().await;
        assert_eq!(status.gossip_hints_parked_total, 1);
        assert_eq!(status.gossip_hints_replayed_total, 0);

        coordinator
            .handle_transport_event(TransportEvent::PeerConnected(PeerId::new(
                "origin-peer".to_string(),
            )))
            .await
            .expect("peer connected handled");
        wait_for_replayed(&coordinator, 1).await;
        let records = pending_store.load_all().await.expect("load pending roots");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].0, root_cid);
    }

    /// A malformed CID is rejected before parking and does not consume a
    /// parked slot or evict a valid hint.
    #[nuclei::test(threads = 0)]
    async fn malformed_cid_is_not_parked_and_does_not_evict_valid_hint() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let (coordinator, _events) = SyncCoordinator::new(
            TestTransport::new(),
            blockstore,
            crate::network::test_network(),
            SyncConfig {
                gossip_hint_max_per_origin: 1,
                gossip_hint_max_total: 1,
                ..SyncConfig::default()
            },
        )
        .await
        .expect("coordinator");

        let (field_cid, _) = create_lww_block("name");
        let (root_cid, root_block) = create_composite_block("doc123", "name", field_cid);
        let mut valid = make_broadcast("doc123", root_cid, root_block.clone(), "collection1");
        valid.source_peer_id = Some("origin-peer".to_string());
        valid.authenticate_origin_peer("origin-peer".to_string());
        valid.authenticate_source_peer("relay-peer".to_string());
        coordinator
            .handle_gossip_message(
                PeerId::new("relay-peer".to_string()),
                valid,
                "collection1".to_string(),
            )
            .await
            .expect("valid hint parked");
        assert_eq!(coordinator.sync_status().await.gossip_hints_parked_total, 1);

        let mut malformed = make_broadcast("doc123", root_cid, root_block, "collection1");
        malformed.cid = Bytes::from_static(&[0xff, 0xff, 0xff]);
        malformed.source_peer_id = Some("origin-peer".to_string());
        malformed.authenticate_origin_peer("origin-peer".to_string());
        malformed.authenticate_source_peer("relay-peer".to_string());
        let result = coordinator
            .handle_gossip_message(
                PeerId::new("relay-peer".to_string()),
                malformed,
                "collection1".to_string(),
            )
            .await;
        assert!(matches!(result, Err(crate::error::Error::InvalidCid(_))));
        let status = coordinator.sync_status().await;
        assert_eq!(status.gossip_hints_parked_total, 1);
        assert_eq!(status.gossip_hints_evicted_total, 0);
    }

    #[nuclei::test(threads = 0)]
    async fn gossip_routable_authenticated_origin_is_the_durable_recovery_provider() {
        use crate::sync::pending_store::{PendingDagStorage, PendingDagStore};

        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let transport = TestTransport::new();
        let (coordinator, mut events) = SyncCoordinator::new(
            transport,
            blockstore,
            crate::network::test_network(),
            SyncConfig::default(),
        )
        .await
        .expect("coordinator");
        let pending_store = Arc::new(PendingDagStore::new(Arc::new(
            RegolithStore::in_memory().unwrap(),
        )));
        coordinator
            .install_pending_dag_store(pending_store.clone())
            .await;
        coordinator.access.peer_state.peer_connected("origin-peer");
        coordinator
            .access
            .peer_state
            .peer_connected("root-only-peer");

        let (field_cid, _field_block) = create_lww_block("name");
        let (root_cid, root_block) = create_composite_block("doc123", "name", field_cid);
        coordinator
            .access
            .peer_state
            .peer_has_cid("root-only-peer", root_cid);
        let mut message = make_broadcast("doc123", root_cid, root_block, "collection1");
        message.source_peer_id = Some("origin-peer".to_string());
        message.authenticate_origin_peer("origin-peer".to_string());
        message.authenticate_source_peer("relay-peer".to_string());

        coordinator
            .handle_gossip_message(
                PeerId::new("relay-peer".to_string()),
                message,
                "collection1".to_string(),
            )
            .await
            .expect("head hint should register receiver ownership");

        assert!(events.try_recv().is_err());
        assert_eq!(
            coordinator.dispatch_due_pending_dag_fetches_for_test(crate::rt::time::Instant::now()),
            1
        );
        match events.try_recv().expect("clock-driven DagNeedsFetch event") {
            SyncEvent::DagNeedsFetch {
                root_cid: event_root,
                sender_peer,
                providers,
                ..
            } => {
                assert_eq!(event_root, root_cid);
                assert_eq!(sender_peer.as_deref(), Some("origin-peer"));
                assert_eq!(providers, vec!["origin-peer".to_string()]);
            }
            other => panic!("expected DagNeedsFetch, got {other:?}"),
        }

        let records = pending_store.load_all().await.expect("load pending roots");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].0, root_cid);
        assert_eq!(records[0].1.source_peer.as_deref(), Some("origin-peer"));
    }

    #[nuclei::test(threads = 0)]
    async fn unsigned_gossip_origin_cannot_become_a_durable_recovery_provider() {
        use crate::sync::pending_store::{PendingDagStorage, PendingDagStore};

        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let transport = TestTransport::new();
        let (coordinator, mut events) = SyncCoordinator::new(
            transport,
            blockstore,
            crate::network::test_network(),
            SyncConfig::default(),
        )
        .await
        .expect("coordinator");
        let pending_store = Arc::new(PendingDagStore::new(Arc::new(
            RegolithStore::in_memory().unwrap(),
        )));
        coordinator
            .install_pending_dag_store(pending_store.clone())
            .await;

        let (field_cid, _field_block) = create_lww_block("name");
        let (root_cid, root_block) = create_composite_block("doc123", "name", field_cid);
        let mut message = make_broadcast("doc123", root_cid, root_block, "collection1");
        message.source_peer_id = Some("forged-origin".to_string());

        let result = coordinator
            .handle_gossip_message(
                PeerId::new("authenticated-relay".to_string()),
                message,
                "collection1".to_string(),
            )
            .await;
        assert!(matches!(result, Err(crate::error::Error::Unauthorized(_))));
        assert!(events.try_recv().is_err());
        assert!(pending_store.load_all().await.unwrap().is_empty());
    }

    /// #1116 stage 2: a peer connect must not dispatch `DagNeedsFetch`
    /// directly anymore — it only expedites the root's retry clock, and the
    /// clock (a single dispatch site) performs the actual fetch. This
    /// prevents simultaneous connects from re-driving the same root more
    /// than once per tick.
    #[nuclei::test(start_paused = true)]
    async fn peer_connect_expedites_and_clock_dispatches_once() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let transport = TestTransport::new();
        let (coordinator, mut events) = SyncCoordinator::new(
            transport,
            blockstore,
            crate::network::test_network(),
            SyncConfig::default(),
        )
        .await
        .expect("coordinator");

        let (field_cid, _field_block) = create_lww_block("name");
        let (root_cid, root_block) = create_composite_block("doc123", "name", field_cid);

        coordinator
            .manager()
            .process_pushlog(
                &make_broadcast("doc123", root_cid, root_block, "collection1"),
                Some("peer-1"),
                false,
                None,
            )
            .await
            .expect("root pushlog");

        assert!(events.try_recv().is_err());
        assert_eq!(
            coordinator.dispatch_due_pending_dag_fetches_for_test(crate::rt::time::Instant::now()),
            1
        );
        match events.try_recv().expect("clock-driven DagNeedsFetch event") {
            SyncEvent::DagNeedsFetch {
                root_cid: event_root,
                ..
            } => assert_eq!(event_root, root_cid),
            other => panic!("expected DagNeedsFetch, got {other:?}"),
        }
        let dispatched_after_registration = coordinator
            .manager()
            .diagnostics()
            .snapshot()
            .pending_dag_retry_dispatched;

        // Exhausted providers so this root qualifies for redrive on any
        // peer connect, not just its original source peer.
        coordinator
            .manager()
            .record_pending_dag_fetch_failure(&root_cid, "synthetic exhaustion");

        // Less than the first backoff rung (4s after one claim): not due yet.
        nuclei::time::advance(std::time::Duration::from_secs(2)).await;

        // Act: a peer connects. Connect must only expedite, never dispatch.
        coordinator
            .handle_transport_event(TransportEvent::PeerConnected(PeerId::new(
                "peer-2".to_string(),
            )))
            .await
            .expect("peer connected handled");
        assert!(
            events.try_recv().is_err(),
            "connect must expedite only, not dispatch directly"
        );

        // One clock tick: the expedited root is now due.
        let due = coordinator
            .manager()
            .claim_due_pending_dag_retries(crate::rt::time::Instant::now());
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].0, root_cid);
        for (due_root, dag) in &due {
            coordinator.dispatch_pending_dag_fetch_for_test(*due_root, dag);
        }
        match events.try_recv().expect("redrive DagNeedsFetch event") {
            SyncEvent::DagNeedsFetch {
                root_cid: event_root,
                ..
            } => assert_eq!(event_root, root_cid),
            other => panic!("expected DagNeedsFetch, got {other:?}"),
        }
        assert_eq!(
            coordinator
                .manager()
                .diagnostics()
                .snapshot()
                .pending_dag_retry_dispatched,
            dispatched_after_registration + 1,
            "clock tick should dispatch exactly once"
        );

        // A second tick without advancing time re-claims nothing: the claim
        // above already re-armed the root to the next backoff rung.
        let due_again = coordinator
            .manager()
            .claim_due_pending_dag_retries(crate::rt::time::Instant::now());
        assert!(due_again.is_empty());
        assert!(
            events.try_recv().is_err(),
            "second tick must dispatch nothing"
        );
        assert_eq!(
            coordinator
                .manager()
                .diagnostics()
                .snapshot()
                .pending_dag_retry_dispatched,
            dispatched_after_registration + 1,
            "second tick must not add another dispatch"
        );
    }

    /// #1116 stage 2: `SyncStatus` must surface the retry-clock counters and
    /// the earliest due retry time so operators can see the clock's state
    /// without instrumenting the manager directly.
    #[nuclei::test(start_paused = true)]
    async fn sync_status_surfaces_pending_dag_retry_clock() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let transport = TestTransport::new();
        let (coordinator, mut events) = SyncCoordinator::new(
            transport,
            Arc::clone(&blockstore),
            crate::network::test_network(),
            SyncConfig::default(),
        )
        .await
        .expect("coordinator");

        // No pending DAGs registered yet: the clock has nothing due.
        assert_eq!(
            coordinator.sync_status().await.next_pending_retry_in_ms,
            None
        );

        let (field_cid, field_block) = create_lww_block("name");
        let (root_cid, root_block) = create_composite_block("doc123", "name", field_cid);

        coordinator
            .manager()
            .process_pushlog(
                &make_broadcast("doc123", root_cid, root_block, "collection1"),
                Some("peer-1"),
                false,
                None,
            )
            .await
            .expect("root pushlog");

        assert!(events.try_recv().is_err());
        let before_clock = coordinator.sync_status().await;
        assert_eq!(before_clock.pending_dag_retry_dispatched, 0);
        assert!(before_clock.next_pending_retry_in_ms.is_some());
        assert_eq!(
            coordinator.dispatch_due_pending_dag_fetches_for_test(crate::rt::time::Instant::now()),
            1
        );
        match events.try_recv().expect("clock-driven DagNeedsFetch event") {
            SyncEvent::DagNeedsFetch {
                root_cid: event_root,
                ..
            } => assert_eq!(event_root, root_cid),
            other => panic!("expected DagNeedsFetch, got {other:?}"),
        }

        let status = coordinator.sync_status().await;
        assert_eq!(status.pending_dag_retry_dispatched, 1);
        let occupancy = &status.pending_dag_peer_occupancy;
        assert_eq!(occupancy.len(), 1, "the dispatch pass sampled occupancy");
        assert_eq!(
            (occupancy[0].peer.as_str(), occupancy[0].held),
            ("peer-1", 1)
        );
        assert_eq!(occupancy[0].occupancy_q8, 256);
        assert_eq!(status.pending_dag_attempt_ewma_median_ms, None);
        let json = serde_json::to_value(&status).expect("status serializes");
        for field in [
            "pending_dag_attempt_ewma_median_ms",
            "pending_dag_attempt_ewma_max_ms",
            "pending_dag_no_progress_median_ppm",
            "pending_dag_tie_reorders",
            "pending_dag_peer_occupancy",
        ] {
            assert!(json.get(field).is_some(), "{field} is exported");
        }
        let next_retry_ms = status
            .next_pending_retry_in_ms
            .expect("incomplete pending DAG must report a due time");
        assert!(
            next_retry_ms <= 60_000,
            "next retry must respect the backoff cap, got {next_retry_ms}"
        );

        // A same-instant claim attempt is suppressed.
        assert!(!coordinator
            .manager()
            .try_claim_pending_dag_dispatch(&root_cid, crate::rt::time::Instant::now()));
        assert_eq!(
            coordinator.sync_status().await.pending_dag_retry_suppressed,
            1
        );

        // Feed the missing field block: the DAG is ready, but remains owned
        // by the same clock until merge/mark reaches a terminal outcome.
        blockstore
            .put(&field_cid, &field_block)
            .await
            .expect("store field block");
        let completed = coordinator
            .manager()
            .retry_pending_dags_waiting_on(&field_cid)
            .await
            .expect("retry on field arrival");
        assert_eq!(completed, vec![root_cid]);
        match events.try_recv().expect("DagReady event") {
            SyncEvent::DagReady {
                root_cid: event_root,
                ..
            } => assert_eq!(event_root, root_cid),
            other => panic!("expected DagReady, got {other:?}"),
        }

        assert!(
            coordinator
                .sync_status()
                .await
                .next_pending_retry_in_ms
                .is_some(),
            "a complete but unmerged receiver obligation remains scheduled"
        );
    }

    #[nuclei::test(start_paused = true)]
    async fn receiver_clock_rejects_zero_interval_before_and_after_shutdown() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let (coordinator, _events) = SyncCoordinator::new(
            TestTransport::new(),
            blockstore,
            crate::network::test_network(),
            SyncConfig::default(),
        )
        .await
        .expect("coordinator");
        let error = coordinator
            .run_pending_dag_retry_clock(Duration::ZERO)
            .await
            .expect_err("zero interval must be rejected");
        assert!(matches!(error, crate::error::Error::InvalidConfig(_)));
        assert_eq!(
            coordinator.sync_status().await.pending_dag_retry_dispatched,
            0
        );
        coordinator.shutdown().await;
        assert!(matches!(
            coordinator
                .run_pending_dag_retry_clock(Duration::ZERO)
                .await,
            Err(crate::error::Error::InvalidConfig(_))
        ));
        coordinator
            .run_pending_dag_retry_clock(Duration::from_secs(2))
            .await
            .unwrap();
    }

    #[nuclei::test(start_paused = true)]
    async fn receiver_clock_wakes_for_new_work_without_waiting_for_retry_tick() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let (coordinator, mut events) = SyncCoordinator::new(
            TestTransport::new(),
            blockstore,
            crate::network::test_network(),
            SyncConfig::default(),
        )
        .await
        .expect("coordinator");
        let coordinator = Arc::new(coordinator);
        let runner = Arc::clone(&coordinator);
        let clock = crate::rt::spawn(async move {
            runner
                .run_pending_dag_retry_clock(Duration::from_secs(60))
                .await
                .expect("retry interval is nonzero");
        });
        // Let the initial tick run before admitting work. No virtual time
        // advances until after the assertion below.
        crate::rt::yield_now().await;
        let now = crate::rt::time::Instant::now();
        let (field_cid, _) = create_lww_block("name");
        let (root_cid, root_block) = create_composite_block("wake", "name", field_cid);
        coordinator
            .manager()
            .process_pushlog(
                &make_broadcast("wake", root_cid, root_block, "collection1"),
                Some("peer-1"),
                false,
                None,
            )
            .await
            .expect("register pending root");
        crate::rt::yield_now().await;
        assert!(
            matches!(events.try_recv(), Ok(SyncEvent::DagNeedsFetch { root_cid: root, .. }) if root == root_cid)
        );
        assert_eq!(crate::rt::time::Instant::now(), now);
        assert_eq!(
            coordinator.sync_status().await.pending_dag_retry_dispatched,
            1
        );
        coordinator.shutdown().await;
        clock.join().await.expect("retry owner exits on shutdown");
    }

    #[nuclei::test(threads = 0)]
    async fn receiver_clock_does_not_claim_behind_the_fetch_task_bound() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let transport = TestTransport::new();
        let config = SyncConfig {
            max_concurrent_dag_fetches: 1,
            ..SyncConfig::default()
        };
        let (coordinator, mut events) = SyncCoordinator::new(
            transport,
            blockstore,
            crate::network::test_network(),
            config,
        )
        .await
        .expect("coordinator");

        for (doc_id, field_name) in [("doc-1", "name"), ("doc-2", "age")] {
            let (field_cid, _field_block) = create_lww_block(field_name);
            let (root_cid, root_block) = create_composite_block(doc_id, field_name, field_cid);
            coordinator
                .manager()
                .process_pushlog(
                    &make_broadcast(doc_id, root_cid, root_block, "collection1"),
                    Some("peer-1"),
                    false,
                    None,
                )
                .await
                .expect("durably register pending root");
        }

        let retained_before = coordinator.sync_status().await.retained_background_tasks;
        let now = crate::rt::time::Instant::now();
        assert_eq!(
            coordinator.dispatch_due_pending_dag_fetches_for_test(now),
            1
        );
        assert_eq!(
            coordinator.dispatch_due_pending_dag_fetches_for_test(now),
            0,
            "the second root must remain due instead of queueing behind the owner"
        );
        assert_eq!(
            coordinator.sync_status().await.pending_dag_retry_dispatched,
            1
        );
        assert_eq!(
            coordinator.sync_status().await.retained_background_tasks,
            retained_before + 1
        );
        assert!(matches!(
            events.try_recv(),
            Ok(SyncEvent::DagNeedsFetch { .. })
        ));
        assert!(events.try_recv().is_err());
    }

    /// A KMS request a neighbour relayed is authorized and answered as its
    /// publisher (`source`), never as the relay (`propagation_source`), #2773.
    #[cfg(feature = "kms")]
    #[test]
    fn relayed_kms_request_reaches_the_handler_as_its_publisher() {
        workers::block_on(relayed_kms_request()).unwrap();
    }

    #[cfg(feature = "kms")]
    async fn relayed_kms_request() {
        use kms::{
            FetchEncryptionKeyReply, FetchEncryptionKeyRequest, IncomingHandler, KeyTransport,
        };
        use kovan::AtomOption;

        struct NoIdentity;
        #[cfg_attr(not(target_arch = "wasm32"), async_trait)]
        #[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
        impl crate::peer_identity::PeerIdentityResolver for NoIdentity {
            async fn resolve(&self, _peer_id: &PeerId) -> Option<identity::Did> {
                None
            }
        }

        struct SeenBy(Arc<AtomOption<String>>);
        #[cfg_attr(not(target_arch = "wasm32"), async_trait)]
        #[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
        impl IncomingHandler for SeenBy {
            async fn handle(
                &self,
                from: kms::PeerIdentity,
                _req: FetchEncryptionKeyRequest,
            ) -> kms::Result<FetchEncryptionKeyReply> {
                self.0.store_some(from.peer_id);
                Ok(FetchEncryptionKeyReply {
                    links: Vec::new(),
                    blocks: Vec::new(),
                    ephemeral_public_key: vec![1; 32],
                })
            }
        }

        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let (coordinator, _events) = SyncCoordinator::new(
            TestTransport::new(),
            blockstore,
            crate::network::test_network(),
            SyncConfig::default(),
        )
        .await
        .expect("coordinator");
        let kms_transport = crate::kms::PubsubKeyTransport::new(
            TestTransport::new(),
            Arc::new(NoIdentity),
            edge::testing::edge(),
        )
        .await
        .expect("kms transport");
        let seen = Arc::new(AtomOption::none());
        kms_transport.install_handler(Arc::new(SeenBy(seen.clone())));
        coordinator.install_kms_transport(kms_transport);

        let request = FetchEncryptionKeyRequest {
            identity: Vec::new(),
            links: vec![vec![1]],
            ephemeral_public_key: vec![2; 32],
            explicit_replay_capability: None,
        };
        coordinator
            .handle_transport_event(TransportEvent::GossipRawMessage {
                propagation_source: PeerId::new("relay-peer".to_string()),
                source: PeerId::new("asker-peer".to_string()),
                message_id: MessageId::new("m".to_string()),
                topic: crate::topics::HYBRID_ENCRYPTION_TOPIC.to_string(),
                data: defra_core::cbor::to_vec(&request).unwrap(),
            })
            .await
            .expect("handled");

        let seen_by = seen.load().map(|peer| (*peer).clone());
        assert_eq!(seen_by.as_deref(), Some("asker-peer"));
    }

    #[test]
    fn doc_sync_continuation_is_signed_and_sent_to_the_reply_peer() {
        workers::block_on(async {
            let transport = TestTransport::new();
            let pulls = Arc::clone(&transport.pulls);
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            let blockstore = Arc::new(DefraBlockstore::new(store, true));
            let (coordinator, _events) = SyncCoordinator::new(
                transport,
                blockstore,
                crate::network::test_network(),
                SyncConfig::default(),
            )
            .await
            .expect("coordinator");
            let peer = PeerId::new("source-peer".to_string());
            let mut request = DocSyncRequest::new(vec!["parent".to_string()]);
            request.message_id = "doc-sync".to_string();
            request.paging = true;
            request.followers_only = true;
            request.start_after = Some("parent:chunk-7".to_string());
            request.page = 1;
            request.snapshot = Some("sha256:first".to_string());
            coordinator.track_doc_sync_request(&peer, &request);
            let mut reply = DocSyncReply::success("doc-sync", Vec::new());
            reply.next_after = Some("parent:chunk-8".to_string());
            reply.next_doc_ids = vec!["parent".to_string()];
            reply.current_after = Some("parent:chunk-7".to_string());
            reply.page = 1;
            reply.snapshot = Some("sha256:first".to_string());

            coordinator
                .handle_transport_event(TransportEvent::DocSyncReply {
                    peer_id: peer,
                    reply,
                })
                .await
                .expect("continuation handled");

            assert_eq!(
                pulls.pop(),
                Some("doc:source-peer:parent:parent:chunk-8:true".to_string())
            );
        })
        .unwrap();
    }

    #[test]
    fn doc_sync_continuation_must_advance_its_cursor() {
        workers::block_on(async {
            let transport = TestTransport::new();
            let pulls = Arc::clone(&transport.pulls);
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            let blockstore = Arc::new(DefraBlockstore::new(store, true));
            let (coordinator, _events) = SyncCoordinator::new(
                transport,
                blockstore,
                crate::network::test_network(),
                SyncConfig::default(),
            )
            .await
            .expect("coordinator");
            let peer = PeerId::new("source-peer".to_string());
            let mut request = DocSyncRequest::new(vec!["parent".to_string()]);
            request.message_id = "doc-sync".to_string();
            request.paging = true;
            request.followers_only = true;
            request.start_after = Some("parent:chunk-8".to_string());
            request.page = 2;
            request.snapshot = Some("sha256:first".to_string());
            coordinator.track_doc_sync_request(&peer, &request);
            let mut reply = DocSyncReply::success("doc-sync", Vec::new());
            reply.next_after = Some("parent:chunk-8".to_string());
            reply.current_after = Some("parent:chunk-8".to_string());
            reply.next_doc_ids = vec!["parent".to_string()];
            reply.page = 2;
            reply.snapshot = Some("sha256:first".to_string());

            coordinator
                .handle_transport_event(TransportEvent::DocSyncReply {
                    peer_id: peer,
                    reply,
                })
                .await
                .expect("non-advancing continuation is dropped");

            assert_eq!(pulls.pop(), None);
        })
        .unwrap();
    }

    #[test]
    fn doc_sync_continuation_stops_at_the_page_bound() {
        workers::block_on(async {
            let transport = TestTransport::new();
            let pulls = Arc::clone(&transport.pulls);
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            let blockstore = Arc::new(DefraBlockstore::new(store, true));
            let (coordinator, _events) = SyncCoordinator::new(
                transport,
                blockstore,
                crate::network::test_network(),
                SyncConfig::default(),
            )
            .await
            .expect("coordinator");
            let peer = PeerId::new("source-peer".to_string());
            let mut request = DocSyncRequest::new(vec!["parent".to_string()]);
            request.message_id = "doc-sync".to_string();
            request.paging = true;
            request.followers_only = true;
            request.start_after = Some("parent:chunk-8".to_string());
            request.page = crate::sync::doc_sync_continuation::MAX_DOC_SYNC_CONTINUATION_PAGES;
            request.snapshot = Some("sha256:first".to_string());
            coordinator.track_doc_sync_request(&peer, &request);
            let mut reply = DocSyncReply::success("doc-sync", Vec::new());
            reply.next_after = Some("parent:chunk-9".to_string());
            reply.current_after = Some("parent:chunk-8".to_string());
            reply.next_doc_ids = vec!["parent".to_string()];
            reply.page = crate::sync::doc_sync_continuation::MAX_DOC_SYNC_CONTINUATION_PAGES;
            reply.snapshot = Some("sha256:first".to_string());

            coordinator
                .handle_transport_event(TransportEvent::DocSyncReply {
                    peer_id: peer,
                    reply,
                })
                .await
                .expect("bounded continuation is dropped");

            assert_eq!(pulls.pop(), None);
        })
        .unwrap();
    }

    #[test]
    fn doc_sync_request_eviction_is_counted() {
        workers::block_on(async {
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            let blockstore = Arc::new(DefraBlockstore::new(store, true));
            let (coordinator, _events) = SyncCoordinator::new(
                TestTransport::new(),
                blockstore,
                crate::network::test_network(),
                SyncConfig::default(),
            )
            .await
            .expect("coordinator");
            let peer = PeerId::new("source-peer".to_string());
            let track = |index: usize| {
                let mut request = DocSyncRequest::new(vec!["parent".to_string()]);
                request.message_id = format!("doc-sync-{index}");
                coordinator.track_doc_sync_request(&peer, &request);
            };
            let bound = crate::sync::doc_sync_continuation::MAX_TRACKED_DOC_SYNC_REQUESTS;

            (0..bound).for_each(track);
            assert_eq!(
                coordinator
                    .sync_status()
                    .await
                    .doc_sync_requests_evicted_total,
                0
            );

            track(bound);
            assert_eq!(
                coordinator
                    .sync_status()
                    .await
                    .doc_sync_requests_evicted_total,
                1
            );
        })
        .unwrap();
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit/car_ingest_held.rs"]
mod car_ingest_held;

#[cfg(test)]
#[path = "../../../../tests/unit/pending_capacity_wake.rs"]
mod pending_capacity_wake;

#[cfg(test)]
#[path = "../../../../tests/unit/doc_sync_held.rs"]
mod doc_sync_held;
