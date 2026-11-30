//! `P2PTransport` implementation backed by iroh's QUIC-native networking.
//!
//! `IrohTransport` is a thin facade that sends commands to the background
//! `IrohEndpoint` event loop via an mpsc channel.

use std::sync::Arc;
use std::time::Duration;

use crate::rt::{mpsc, oneshot};
use async_trait::async_trait;
use cid::Cid;
use futures::FutureExt;
use iroh::SecretKey;

use crate::error::{Error, Result};
use crate::explicit_replay::ExplicitReplayCapabilityCache;
use crate::message::{
    BranchableSyncReply, BranchableSyncRequest, DocSyncReply, DocSyncRequest, ManageQueryReply,
    ManageQueryRequest, ManageReply, ManageRequest, PushLogBroadcast, PushLogReply, PushLogRequest,
    PushSEArtifactsRequest, QuerySEArtifactsReply, QuerySEArtifactsRequest,
};
use crate::replicator::ReplicatorInfo;
use crate::signing::sign_with_transport;
use crate::topics::DefraTopic;
use crate::transport::{MessageId, P2PTransport, PeerAddr, PeerId};
use crate::QueryId;

use super::command::{CommandSender, EndpointStopped, IrohCommand};
use super::endpoint_config::AdmissionAuthority;
use super::peer_map::endpoint_id_to_peer_id;
use super::protocol_stream::{ProtocolRecvStream, ProtocolSendStream};
use super::records::{ServiceProfile, ServiceRecord};
use super::stream_protocols::StreamProtocol;

/// Iroh-backed P2P transport.
///
/// Implements `P2PTransport` by sending commands to a background `IrohEndpoint`
/// task via an mpsc channel. The endpoint owns all iroh state (QUIC connections,
/// gossip subscriptions, etc.).
#[derive(Clone)]
pub struct IrohTransport {
    // Dropped before `command_tx`: the endpoint, woken by the last sender
    // going, must already see that no transport is left.
    stopped: EndpointStopped,
    command_tx: mpsc::Sender<IrohCommand>,
    local_peer_id: PeerId,
    local_public_key_bytes: Vec<u8>,
    secret_key: Arc<SecretKey>,
    explicit_replay_capabilities: ExplicitReplayCapabilityCache,
}

impl IrohTransport {
    /// The live service record this node holds for `peer_id`, or its own.
    pub async fn service_record(&self, peer_id: PeerId) -> Result<Option<ServiceRecord>> {
        self.send_command(|reply| IrohCommand::ServiceRecord { peer_id, reply })
            .await
    }

    /// Nodes whose service record offers to be a replicator, and holds
    /// `collection_id` when given, so an operator can pick one. Nothing here
    /// adds a replicator.
    pub async fn replicator_offers(&self, collection_id: Option<String>) -> Result<Vec<PeerId>> {
        let nodes = self
            .send_command(|reply| IrohCommand::ReplicatorOffers {
                collection_id,
                reply,
            })
            .await?;
        Ok(nodes.iter().map(endpoint_id_to_peer_id).collect())
    }

    /// Sets what this node advertises in its service record. Until it is
    /// set, the node advertises nothing but still reads other records.
    pub async fn set_service_profile(&self, profile: ServiceProfile) -> Result<()> {
        self.send_command(|reply| IrohCommand::SetServiceProfile { profile, reply })
            .await
    }

    /// Create a new `IrohTransport` with the given command channel and identity.
    pub fn new(command_tx: CommandSender, secret_key: SecretKey) -> Self {
        let (command_tx, stopped) = command_tx;
        let node_id = secret_key.public();
        let local_peer_id = PeerId::new(node_id.to_string());
        let local_public_key_bytes = node_id.as_bytes().to_vec();

        Self {
            stopped,
            command_tx,
            local_peer_id,
            local_public_key_bytes,
            secret_key: Arc::new(secret_key),
            explicit_replay_capabilities: ExplicitReplayCapabilityCache::default(),
        }
    }

    pub fn set_explicit_replay_capability(
        &self,
        peer_id: &PeerId,
        collection_id: &str,
        capability: &str,
    ) -> Result<()> {
        self.explicit_replay_capabilities.set(
            self.local_peer_id.as_str(),
            peer_id.as_str(),
            collection_id,
            capability,
        )
    }

    pub fn clear_explicit_replay_capabilities(&self, peer_id: &PeerId, collections: &[String]) {
        self.explicit_replay_capabilities
            .clear(peer_id.as_str(), collections);
    }

    pub fn explicit_replay_capability_matches(
        &self,
        peer_id: &PeerId,
        collection_id: &str,
        capability: Option<&str>,
    ) -> bool {
        self.explicit_replay_capabilities
            .matches(peer_id.as_str(), collection_id, capability)
    }

    /// Send a command and await the oneshot reply.
    async fn send_command<T>(
        &self,
        make_cmd: impl FnOnce(oneshot::Sender<Result<T>>) -> IrohCommand,
    ) -> Result<T> {
        let (tx, rx) = oneshot::channel();
        self.command_tx
            .clone()
            .send(make_cmd(tx))
            .await
            .map_err(|_| Error::ChannelSend)?;
        rx.await.map_err(|_| Error::ChannelReceive)?
    }

    /// Reply on the request's stream from the endpoint's task registry.
    async fn reply_on_stream<T: serde::Serialize>(
        &self,
        send_stream: iroh::endpoint::SendStream,
        reply: &T,
    ) -> Result<()> {
        let payload = super::protocols::encode(reply)?;
        self.send_command(|reply| IrohCommand::ReplyOnStream {
            send_stream,
            payload,
            reply,
        })
        .await
    }

    /// Notify iroh that the surrounding network may have changed.
    pub async fn network_change(&self) -> Result<()> {
        self.send_command(|reply| IrohCommand::NetworkChange { reply })
            .await
    }

    /// Authorize an inbound connection from `peer_id` while the endpoint is
    /// running, without a restart.
    ///
    /// Widening the allowlist is only meaningful when the endpoint was
    /// configured with an explicit inbound allowlist
    /// (`IrohAllowlistConfig::Explicit`); it is a no-op when the endpoint
    /// accepts every peer.
    ///
    /// Lifting a REVOCATION is different, and is why `authority` exists. That
    /// transition reverses a security decision, so it is refused unless the
    /// caller also holds the authority to revoke. The authority is resolved by
    /// the caller and applied inside the admission lock rather than checked
    /// beforehand, so a revoke racing this call cannot be undone by a decision
    /// made against the state as it was a moment earlier.
    pub async fn allow_peer(&self, peer_id: &PeerId, authority: AdmissionAuthority) -> Result<()> {
        self.send_command(|reply| IrohCommand::AllowPeer {
            peer_id: peer_id.clone(),
            authority,
            reply,
        })
        .await
    }

    /// Bar a peer from this node in both directions, while it is running and
    /// without a restart.
    ///
    /// Three things happen, and all three are needed for this to be a
    /// revocation rather than a pause:
    ///
    /// 1. The peer is recorded as revoked, which refuses its next inbound
    ///    connection.
    /// 2. The same record refuses this node's own outbound dials to it.
    ///    Without that, revocation does not hold: the replicator reconnect
    ///    sweep dials exactly the registered peers missing from
    ///    `connected_peers`, and step 3 is what makes the peer missing, so a
    ///    peer barred inbound-only is re-dialled BY US within seconds and
    ///    regains full stream service over the connection we opened.
    /// 3. Every connection it currently holds is closed: those retained in
    ///    the peer map, the cached outbound ones, the injected gossip
    ///    connection, and the gossip connections this node accepted.
    ///
    /// The bar is recorded before anything is closed, so a reconnect racing
    /// this call cannot be re-admitted in between. A connection being
    /// established concurrently is caught the other way round: the accept and
    /// dial paths re-check the bar after publishing their connection handle,
    /// so whichever of the two runs second observes the first.
    ///
    /// This closes the transport connection; it does not guarantee that a
    /// request already being served over that connection is aborted mid
    /// flight. A handler already reading or writing a stream when the close
    /// lands may still complete that one in-flight exchange before it
    /// observes the connection is gone.
    ///
    /// Meaningful under every allowlist configuration, including
    /// `IrohAllowlistConfig::AcceptAll`: the bar is its own set, so revoking
    /// one peer never narrows who else may connect.
    ///
    /// One residual, stated because it is a real limit and not a hypothetical.
    /// `Gossip` is built on a clone of this endpoint and runs its own mesh
    /// membership, so it can dial a peer without passing through any check
    /// here. Every path by which THIS crate names a peer to gossip is gated
    /// (the subscribe and publish neighbour lists, the per-peer topic rejoin,
    /// and the heal), and an accepted gossip connection is retained so it can
    /// be closed. What is not covered is gossip learning a revoked peer from
    /// a third party through its own membership exchange and dialling it
    /// itself: iroh-gossip 0.101 offers `join_peers` but no way to evict a
    /// neighbour, so there is nothing to call. Closing that needs either an
    /// upstream eviction API or an endpoint-level outbound filter; until then
    /// a revoked peer can in principle be re-reached over gossip alone,
    /// carrying gossip traffic but not the mux protocols.
    pub async fn deny_peer(&self, peer_id: &PeerId) -> Result<()> {
        self.send_command(|reply| IrohCommand::DenyPeer {
            peer_id: peer_id.clone(),
            reply,
        })
        .await
    }

    /// Whether `peer_id` is currently barred by [`Self::deny_peer`].
    ///
    /// For a caller that creates durable state for a peer and must undo it if
    /// the peer was revoked while that work was in flight. Checking before
    /// starting is the wrong end of the race: the bar can land at any point
    /// during a multi-step registration, and only a check AFTER the state
    /// exists can see it. Paired with a rollback, that gives the same
    /// guarantee the accept and dial paths get from re-checking after they
    /// publish a connection.
    pub async fn is_peer_revoked(&self, peer_id: &PeerId) -> Result<bool> {
        self.send_command(|reply| IrohCommand::IsPeerRevoked {
            peer_id: peer_id.clone(),
            reply,
        })
        .await
    }

    /// Resolve a peer's Defra identity over its authenticated QUIC endpoint.
    ///
    /// The returned token is signed by the remote DID and audience-bound to
    /// this endpoint ID, matching Go's block-serving identity challenge.
    pub async fn get_peer_identity(&self, peer_id: &PeerId) -> Result<Option<identity::Did>> {
        let request = crate::message::IdentityRequest::new(self.local_peer_id.to_string());
        let response = self
            .send_command(|reply| IrohCommand::ResolvePeerIdentity {
                peer_id: peer_id.clone(),
                request,
                reply,
            })
            .await?;
        if let Some(error) = response.err_message.as_deref() {
            if error == crate::message::IDENTITY_UNCONFIGURED_ERROR {
                tracing::debug!(peer_id = %peer_id, "Iroh peer has no configured Defra identity");
                return Ok(None);
            }
            return Err(Error::Transport(format!(
                "peer identity challenge failed: {error}"
            )));
        }
        let token_identity = identity::from_token(&response.identity_token)
            .map_err(|error| Error::Transport(format!("invalid peer identity token: {error}")))?;
        identity::verify_auth_token(&token_identity, self.local_peer_id.as_str()).map_err(
            |error| Error::Transport(format!("peer identity token verification failed: {error}")),
        )?;
        let did = identity::Identity::did(&token_identity)
            .map_err(|error| Error::Transport(format!("peer identity DID failed: {error}")))?;
        Ok(Some(did))
    }

    /// Open a stream to `peer_id` for `protocol` and write `request` as its
    /// first message. Finish the send half once the protocol has nothing more
    /// to send; dropping it unfinished resets the stream.
    ///
    /// The stream rides the connection every Defra protocol shares with the
    /// peer. With none open, the peer is dialled as [`P2PTransport::dial`]
    /// dials it: at `addrs`, else at an address this node already knows, else
    /// through discovery.
    pub async fn open_stream(
        &self,
        peer_id: &PeerId,
        addrs: Vec<PeerAddr>,
        protocol: &StreamProtocol,
        request: Vec<u8>,
    ) -> Result<(ProtocolSendStream, ProtocolRecvStream)> {
        protocol.validate()?;
        if request.len() > protocol.max_message {
            return Err(Error::RequestTooLarge {
                tag: String::from_utf8_lossy(protocol.tag).into_owned(),
                len: request.len(),
                max: protocol.max_message,
            });
        }
        self.send_command(|reply| IrohCommand::OpenStream {
            peer_id: peer_id.clone(),
            addrs,
            protocol: *protocol,
            request,
            reply,
        })
        .await
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl P2PTransport for IrohTransport {
    type ResponseToken = iroh::endpoint::SendStream;

    fn local_peer_id(&self) -> &PeerId {
        &self.local_peer_id
    }

    fn local_public_key_proto(&self) -> &[u8] {
        &self.local_public_key_bytes
    }

    fn sign(&self, data: &[u8]) -> Result<Vec<u8>> {
        let signature = self.secret_key.sign(data);
        Ok(signature.to_bytes().to_vec())
    }

    async fn dial(&self, peer_id: &PeerId, addrs: Vec<PeerAddr>) -> Result<()> {
        self.send_command(|reply| IrohCommand::Dial {
            peer_id: peer_id.clone(),
            addrs,
            reply,
        })
        .await
    }

    async fn disconnect(&self, peer_id: &PeerId) -> Result<()> {
        self.send_command(|reply| IrohCommand::Disconnect {
            peer_id: peer_id.clone(),
            reply,
        })
        .await
    }

    fn parse_dial_addr(&self, addr: &str) -> Result<(PeerId, Vec<PeerAddr>)> {
        super::addr::parse_public_peer_addr(addr)
    }

    async fn listen(&self, addr: PeerAddr) -> Result<()> {
        self.send_command(|reply| IrohCommand::Listen { addr, reply })
            .await
    }

    async fn connected_peers(&self) -> Result<Vec<PeerId>> {
        self.send_command(|reply| IrohCommand::ConnectedPeers { reply })
            .await
    }

    async fn collection_providers(&self, collection_id: &str) -> Result<Vec<PeerId>> {
        let nodes = self
            .send_command(|reply| IrohCommand::CollectionProviders {
                collection_id: collection_id.to_string(),
                reply,
            })
            .await?;
        Ok(nodes.iter().map(endpoint_id_to_peer_id).collect())
    }

    async fn inbound_budget(&self) -> Result<Vec<crate::transport::InboundClassSnapshot>> {
        self.send_command(|reply| IrohCommand::InboundBudget { reply })
            .await
    }

    async fn fetch_stats(&self) -> Result<Vec<crate::transport::PeerFetchStats>> {
        self.send_command(|reply| IrohCommand::FetchStats { reply })
            .await
    }

    async fn peer_connection(
        &self,
        peer_id: &PeerId,
    ) -> Result<Option<crate::transport::PeerConnectionInfo>> {
        self.send_command(|reply| IrohCommand::PeerConnection {
            peer_id: peer_id.clone(),
            reply,
        })
        .await
    }

    async fn listen_addresses(&self) -> Result<Vec<PeerAddr>> {
        self.send_command(|reply| IrohCommand::ListenAddresses { reply })
            .await
    }

    async fn poll_until_connected(&self, peer_id: &PeerId, timeout: Duration) -> Result<()> {
        let wait_for_peer = self.send_command(|reply| IrohCommand::WaitConnected {
            peer_id: peer_id.clone(),
            reply,
        });
        futures::select_biased! {
            _ = self.stopped.clone() => Err(Error::ChannelSend),
            result = crate::rt::time::timeout(timeout, wait_for_peer).fuse() => {
                result.unwrap_or_else(|_| Err(Error::ConnectionTimeout(peer_id.to_string())))
            }
        }
    }

    async fn peer_addresses(&self) -> Result<Vec<String>> {
        self.send_command(|reply| IrohCommand::PeerAddresses { reply })
            .await
    }

    async fn topic_peers(&self, topic: DefraTopic) -> Result<Vec<PeerId>> {
        self.send_command(|reply| IrohCommand::TopicPeers { topic, reply })
            .await
    }

    async fn subscribe(&self, topic: DefraTopic) -> Result<bool> {
        self.send_command(|reply| IrohCommand::Subscribe { topic, reply })
            .await
    }

    async fn unsubscribe(&self, topic: DefraTopic) -> Result<bool> {
        self.send_command(|reply| IrohCommand::Unsubscribe { topic, reply })
            .await
    }

    async fn publish(&self, topic: DefraTopic, msg: PushLogBroadcast) -> Result<MessageId> {
        self.send_command(|reply| IrohCommand::Publish { topic, msg, reply })
            .await
    }

    async fn publish_raw(&self, topic: String, data: Vec<u8>) -> Result<MessageId> {
        let limit = super::gossip::raw_origin::MAX_RAW_PAYLOAD;
        if data.len() > limit {
            return Err(Error::GossipTooLarge {
                size: data.len(),
                limit,
            });
        }
        // Sealed with our key: gossip relays name only themselves (#2773).
        let data = super::gossip::raw_origin::seal(&self.secret_key, &topic, &data)?;
        self.send_command(|reply| IrohCommand::PublishRaw { topic, data, reply })
            .await
    }

    fn max_raw_publish(&self) -> Option<usize> {
        Some(super::gossip::raw_origin::MAX_RAW_PAYLOAD)
    }

    async fn register_pubsub_rpc_topic(&self, topic: String) -> Result<()> {
        self.send_command(|reply| IrohCommand::RegisterRawTopic { topic, reply })
            .await
    }

    async fn subscribe_raw(&self, topic: String) -> Result<bool> {
        // Actually JOIN the iroh-gossip mesh for this raw topic and spawn a
        // reader, in addition to marking it raw-routed. The KMS pubsub
        // transport subscribes to its private `encryption/<self>/_response`
        // sub-topic here to receive reply envelopes; `RegisterRawTopic` alone
        // only classifies routing and never joins, so replies published by a
        // responder on that topic would never arrive (#976).
        self.send_command(|reply| IrohCommand::SubscribeRaw { topic, reply })
            .await
    }

    async fn send_pushlog_response(
        &self,
        send_stream: Self::ResponseToken,
        reply: PushLogReply,
    ) -> Result<()> {
        self.reply_on_stream(send_stream, &reply).await
    }

    async fn send_two_stream_request(
        &self,
        peer_id: &PeerId,
        mut req: PushLogRequest,
    ) -> Result<PushLogReply> {
        self.explicit_replay_capabilities
            .attach(peer_id.as_str(), &mut req);
        // Advertise that this iroh sender consumes the ACK from the request
        // stream. Re-sign because the capability is part of the wire message.
        req.supports_same_stream_reply = true;
        req.supports_retry_after = true;
        sign_with_transport(self, &mut req)?;
        self.send_command(|reply| IrohCommand::SendTwoStreamRequest {
            peer_id: peer_id.clone(),
            request: req,
            reply,
        })
        .await
    }

    async fn send_two_stream_response(
        &self,
        _peer_id: &PeerId,
        _reply: PushLogReply,
    ) -> Result<()> {
        Err(no_reply_stream("two-stream"))
    }

    async fn send_doc_sync_request(&self, peer_id: &PeerId, req: DocSyncRequest) -> Result<()> {
        self.send_command(|reply| IrohCommand::SendDocSyncRequest {
            peer_id: peer_id.clone(),
            request: req,
            reply,
        })
        .await
    }

    async fn send_doc_sync_response(&self, _peer_id: &PeerId, _reply: DocSyncReply) -> Result<()> {
        Err(no_reply_stream("doc sync"))
    }

    async fn send_branchable_sync_request(
        &self,
        peer_id: &PeerId,
        req: BranchableSyncRequest,
    ) -> Result<()> {
        self.send_command(|reply| IrohCommand::SendBranchableSyncRequest {
            peer_id: peer_id.clone(),
            request: req,
            reply,
        })
        .await
    }

    async fn send_branchable_sync_response(
        &self,
        _peer_id: &PeerId,
        _reply: BranchableSyncReply,
    ) -> Result<()> {
        Err(no_reply_stream("branchable sync"))
    }

    async fn send_car_request(&self, peer_id: &PeerId, root_cid: Cid) -> Result<()> {
        self.send_command(|reply| IrohCommand::SendCarRequest {
            peer_id: peer_id.clone(),
            root_cid,
            reply,
        })
        .await
    }

    async fn send_car_response(&self, _peer_id: &PeerId, _car_data: Vec<u8>) -> Result<()> {
        Err(no_reply_stream("CAR"))
    }

    async fn send_doc_sync_response_token(
        &self,
        send_stream: Self::ResponseToken,
        reply: DocSyncReply,
    ) -> Result<()> {
        self.reply_on_stream(send_stream, &reply).await
    }

    async fn send_branchable_sync_response_token(
        &self,
        send_stream: Self::ResponseToken,
        reply: BranchableSyncReply,
    ) -> Result<()> {
        self.reply_on_stream(send_stream, &reply).await
    }

    async fn send_car_response_token(
        &self,
        mut send_stream: Self::ResponseToken,
        car_data: Vec<u8>,
    ) -> Result<()> {
        send_stream
            .write_all(&car_data)
            .await
            .map_err(|e| Error::ResponseSend(format!("write CAR data: {}", e)))?;
        send_stream
            .finish()
            .map_err(|e| Error::ResponseSend(format!("finish CAR stream: {}", e)))?;
        Ok(())
    }

    async fn send_se_artifacts(
        &self,
        peer_id: &PeerId,
        mut req: PushSEArtifactsRequest,
    ) -> Result<()> {
        crate::signing::sign_with_transport(self, &mut req)?;
        self.send_command(|reply| IrohCommand::SendSEArtifacts {
            peer_id: peer_id.clone(),
            request: req,
            reply,
        })
        .await
    }

    async fn send_se_query_request(
        &self,
        peer_id: &PeerId,
        req: QuerySEArtifactsRequest,
    ) -> Result<()> {
        self.send_command(|reply| IrohCommand::SendSEQueryRequest {
            peer_id: peer_id.clone(),
            request: req,
            reply,
        })
        .await
    }

    async fn send_se_query_response(
        &self,
        peer_id: &PeerId,
        token: Option<Self::ResponseToken>,
        reply_msg: QuerySEArtifactsReply,
    ) -> Result<()> {
        if let Some(send_stream) = token {
            return self.reply_on_stream(send_stream, &reply_msg).await;
        }
        self.send_command(|reply| IrohCommand::SendSEQueryResponse {
            peer_id: peer_id.clone(),
            reply_msg,
            reply,
        })
        .await
    }

    async fn send_manage_request(&self, peer_id: &PeerId, req: ManageRequest) -> Result<()> {
        self.send_command(|reply| IrohCommand::SendManageRequest {
            peer_id: peer_id.clone(),
            request: req,
            reply,
        })
        .await
    }

    async fn send_manage_response(
        &self,
        peer_id: &PeerId,
        token: Option<Self::ResponseToken>,
        reply_msg: ManageReply,
    ) -> Result<()> {
        if let Some(send_stream) = token {
            return self.reply_on_stream(send_stream, &reply_msg).await;
        }
        self.send_command(|reply| IrohCommand::SendManageResponse {
            peer_id: peer_id.clone(),
            reply_msg,
            reply,
        })
        .await
    }

    async fn send_manage_query_request(
        &self,
        peer_id: &PeerId,
        req: ManageQueryRequest,
    ) -> Result<()> {
        self.send_command(|reply| IrohCommand::SendManageQueryRequest {
            peer_id: peer_id.clone(),
            request: req,
            reply,
        })
        .await
    }

    async fn send_manage_query_response(
        &self,
        peer_id: &PeerId,
        token: Option<Self::ResponseToken>,
        reply_msg: ManageQueryReply,
    ) -> Result<()> {
        if let Some(send_stream) = token {
            return self.reply_on_stream(send_stream, &reply_msg).await;
        }
        self.send_command(|reply| IrohCommand::SendManageQueryResponse {
            peer_id: peer_id.clone(),
            reply_msg,
            reply,
        })
        .await
    }

    async fn sync_blocks(
        &self,
        root: Cid,
        providers: Vec<PeerId>,
        missing: Vec<Cid>,
    ) -> Result<QueryId> {
        self.send_command(|reply| IrohCommand::SyncBlocks {
            root,
            providers,
            missing,
            max_depth: None,
            haves: Vec::new(),
            reply,
        })
        .await
    }

    async fn sync_blocks_within(
        &self,
        root: Cid,
        providers: Vec<PeerId>,
        missing: Vec<Cid>,
        max_depth: u32,
        haves: Vec<Cid>,
    ) -> Result<QueryId> {
        self.send_command(|reply| IrohCommand::SyncBlocks {
            root,
            providers,
            missing,
            max_depth: Some(max_depth),
            haves,
            reply,
        })
        .await
    }

    fn supports_cancellable_rooted_sync(&self) -> bool {
        true
    }

    async fn cancel_sync(&self, query_id: QueryId) -> Result<bool> {
        self.send_command(|reply| IrohCommand::CancelSync { query_id, reply })
            .await
    }

    async fn create_replicator(&self, peer_id: &PeerId, collections: Vec<String>) -> Result<()> {
        let info = ReplicatorInfo::from_raw(peer_id.to_string(), collections, Vec::new());
        self.create_replicator_info(peer_id, info).await
    }

    async fn create_replicator_info(&self, peer_id: &PeerId, info: ReplicatorInfo) -> Result<()> {
        self.send_command(|reply| IrohCommand::CreateReplicator {
            peer_id: peer_id.clone(),
            info,
            reply,
        })
        .await
    }

    async fn set_replicator_info_at(
        &self,
        peer_id: &PeerId,
        info: Option<ReplicatorInfo>,
        generation: u64,
        removed_collections: &[String],
    ) -> Result<()> {
        let clear_all = info.is_none() && removed_collections.is_empty();
        let applied = self
            .send_command(|reply| IrohCommand::SetReplicatorInfoAt {
                peer_id: peer_id.clone(),
                info,
                generation,
                reply,
            })
            .await?;
        if applied {
            if clear_all {
                self.explicit_replay_capabilities
                    .clear_all(peer_id.as_str());
            } else {
                self.explicit_replay_capabilities
                    .clear(peer_id.as_str(), removed_collections);
            }
        }
        Ok(())
    }

    async fn delete_replicator(&self, peer_id: &PeerId) -> Result<()> {
        self.send_command(|reply| IrohCommand::DeleteReplicator {
            peer_id: peer_id.clone(),
            reply,
        })
        .await?;
        self.explicit_replay_capabilities
            .clear_all(peer_id.as_str());
        Ok(())
    }

    async fn list_replicators(&self) -> Result<Vec<ReplicatorInfo>> {
        self.send_command(|reply| IrohCommand::ListReplicators { reply })
            .await
    }

    async fn get_replicator(&self, peer_id: &PeerId) -> Result<Option<ReplicatorInfo>> {
        self.send_command(|reply| IrohCommand::GetReplicator {
            peer_id: peer_id.clone(),
            reply,
        })
        .await
    }

    async fn remove_replicator_collections(
        &self,
        peer_id: &PeerId,
        collections: Vec<String>,
    ) -> Result<bool> {
        let removed_collections = collections.clone();
        let fully_deleted = self
            .send_command(|reply| IrohCommand::RemoveReplicatorCollections {
                peer_id: peer_id.clone(),
                collections,
                reply,
            })
            .await?;
        if fully_deleted {
            self.explicit_replay_capabilities
                .clear_all(peer_id.as_str());
        } else {
            self.explicit_replay_capabilities
                .clear(peer_id.as_str(), &removed_collections);
        }
        Ok(fully_deleted)
    }

    async fn shutdown(&self) -> Result<()> {
        let send_started = web_time::Instant::now();
        let (tx, rx) = oneshot::channel();
        self.command_tx
            .clone()
            .send(IrohCommand::Shutdown { reply: tx })
            .await
            .map_err(|_| Error::ChannelSend)?;
        let send_elapsed = send_started.elapsed();

        let reply_started = web_time::Instant::now();
        let result = rx.await.map_err(|_| Error::ChannelReceive)?;
        tracing::warn!(
            send_elapsed_ms = send_elapsed.as_millis(),
            reply_elapsed_ms = reply_started.elapsed().as_millis(),
            "Iroh transport shutdown command completed"
        );
        result
    }
}

#[cfg(test)]
#[path = "../../tests/iroh/transport_poll.rs"]
mod poll_tests;

#[cfg(test)]
#[path = "../../tests/iroh/relayed_raw_request.rs"]
mod relayed_raw_request_tests;

/// Iroh writes every one of these replies on its request's stream, which
/// every request carries; a reply without one has nowhere to go.
fn no_reply_stream(kind: &str) -> crate::error::Error {
    crate::error::Error::Transport(format!(
        "an Iroh {kind} reply goes on its request's stream, and this one has none"
    ))
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};
    use std::sync::Arc;
    use std::time::Duration;

    use crate::rt::time::timeout;
    use identity::Identity as _;

    use crate::iroh::records::RECORDS_TOPIC;
    use crate::iroh::{
        spawn_endpoint, CollectionKey, IrohDiscoveryConfig, IrohEndpointConfig, Role, Service,
    };
    use crate::message::{
        PushLogBroadcast, PushSEArtifactsRequest, QuerySEArtifactsReply, QuerySEArtifactsRequest,
        SEArtifact, SEFieldQuery,
    };
    use crate::signing::sign_with_transport;
    use crate::topics::DefraTopic;
    use crate::transport::{P2PTransport, TransportEvent};

    use super::*;

    fn test_config(secret_key: SecretKey) -> IrohEndpointConfig {
        IrohEndpointConfig {
            secret_key,
            node_identity: None,
            relay_mode: crate::iroh::IrohRelayModeConfig::Disabled,
            discovery: IrohDiscoveryConfig::Disabled,
            bind_port: None,
            bind_addr: Some(IpAddr::V4(Ipv4Addr::LOCALHOST)),
            max_concurrent_multipath_paths: None,
            allowlist: Default::default(),
        }
    }

    #[nuclei::test(threads = 0)]
    async fn peer_identity_is_bound_to_authenticated_iroh_endpoint() {
        let requester_key = SecretKey::generate();
        let server_key = SecretKey::generate();
        let server_identity = Arc::new(
            identity::RawIdentity::from_private_key(crypto::generate_ed25519().unwrap()).unwrap(),
        );
        let expected_did = server_identity.did().unwrap();

        let (requester_tx, _requester_events, _requester_replicators, requester_task) =
            spawn_endpoint(test_config(requester_key.clone()), edge::testing::edge())
                .await
                .unwrap();
        let mut server_config = test_config(server_key.clone());
        server_config.node_identity = Some(server_identity);
        let (server_tx, _server_events, _server_replicators, server_task) =
            spawn_endpoint(server_config, edge::testing::edge())
                .await
                .unwrap();
        let requester = IrohTransport::new(requester_tx, requester_key);
        let server = IrohTransport::new(server_tx, server_key);

        requester
            .dial(
                server.local_peer_id(),
                server.listen_addresses().await.unwrap(),
            )
            .await
            .unwrap();
        requester
            .poll_until_connected(server.local_peer_id(), Duration::from_secs(5))
            .await
            .unwrap();

        let resolved = requester
            .get_peer_identity(server.local_peer_id())
            .await
            .unwrap();
        assert_eq!(resolved, Some(expected_did));

        requester.shutdown().await.unwrap();
        server.shutdown().await.unwrap();
        requester_task.await.unwrap();
        server_task.await.unwrap();
    }

    #[nuclei::test(threads = 0)]
    async fn peer_without_node_identity_is_distinct_from_challenge_failure() {
        let requester_key = SecretKey::generate();
        let server_key = SecretKey::generate();
        let (requester_tx, _requester_events, _requester_replicators, requester_task) =
            spawn_endpoint(test_config(requester_key.clone()), edge::testing::edge())
                .await
                .unwrap();
        let (server_tx, _server_events, _server_replicators, server_task) =
            spawn_endpoint(test_config(server_key.clone()), edge::testing::edge())
                .await
                .unwrap();
        let requester = IrohTransport::new(requester_tx, requester_key);
        let server = IrohTransport::new(server_tx, server_key);

        requester
            .dial(
                server.local_peer_id(),
                server.listen_addresses().await.unwrap(),
            )
            .await
            .unwrap();
        requester
            .poll_until_connected(server.local_peer_id(), Duration::from_secs(5))
            .await
            .unwrap();

        assert_eq!(
            requester
                .get_peer_identity(server.local_peer_id())
                .await
                .unwrap(),
            None
        );

        requester.shutdown().await.unwrap();
        server.shutdown().await.unwrap();
        requester_task.await.unwrap();
        server_task.await.unwrap();
    }

    #[nuclei::test(threads = 0)]
    async fn se_query_roundtrip_emits_request_and_reply_events() {
        let key0 = SecretKey::generate();
        let key1 = SecretKey::generate();
        let (command_tx0, mut events0, _replicators0, task0) =
            spawn_endpoint(test_config(key0.clone()), edge::testing::edge())
                .await
                .unwrap();
        let (command_tx1, mut events1, _replicators1, task1) =
            spawn_endpoint(test_config(key1.clone()), edge::testing::edge())
                .await
                .unwrap();
        let transport0 = IrohTransport::new(command_tx0, key0);
        let transport1 = IrohTransport::new(command_tx1, key1);

        transport0
            .dial(
                transport1.local_peer_id(),
                transport1.listen_addresses().await.unwrap(),
            )
            .await
            .unwrap();
        transport0
            .poll_until_connected(transport1.local_peer_id(), Duration::from_secs(5))
            .await
            .unwrap();
        transport1
            .poll_until_connected(transport0.local_peer_id(), Duration::from_secs(5))
            .await
            .unwrap();

        let mut request = QuerySEArtifactsRequest::new(
            "collection1",
            vec![SEFieldQuery::new("name", "name", vec![1, 2, 3])],
        );
        sign_with_transport(&transport0, &mut request).unwrap();
        let request_message_id = request.message_id.clone();

        transport0
            .send_se_query_request(transport1.local_peer_id(), request)
            .await
            .unwrap();

        let (received_request, token) = loop {
            let event = timeout(Duration::from_secs(5), events1.recv())
                .await
                .expect("timed out waiting for SE query request")
                .expect("iroh event channel closed");
            if let TransportEvent::SEQueryRequest {
                peer_id,
                request,
                token,
            } = event
            {
                assert_eq!(peer_id, *transport0.local_peer_id());
                break (request, token);
            }
        };
        assert_eq!(received_request.message_id, request_message_id);
        assert_eq!(
            received_request.sender_id,
            transport0.local_peer_id().to_string()
        );
        assert_eq!(received_request.collection_id, "collection1");
        assert_eq!(received_request.queries.len(), 1);
        assert_eq!(received_request.queries[0].search_tag, vec![1, 2, 3]);

        let mut reply =
            QuerySEArtifactsReply::success(&request_message_id, vec!["doc1".into(), "doc2".into()]);
        sign_with_transport(&transport1, &mut reply).unwrap();
        transport1
            .send_se_query_response(transport0.local_peer_id(), token, reply)
            .await
            .unwrap();

        loop {
            let event = timeout(Duration::from_secs(5), events0.recv())
                .await
                .expect("timed out waiting for SE query reply")
                .expect("iroh event channel closed");
            if let TransportEvent::SEQueryReply { peer_id, reply } = event {
                assert_eq!(peer_id, *transport1.local_peer_id());
                assert_eq!(reply.message_id, request_message_id);
                assert_eq!(reply.sender_id, transport1.local_peer_id().to_string());
                assert_eq!(reply.doc_ids, vec!["doc1".to_string(), "doc2".to_string()]);
                break;
            }
        }

        transport0.shutdown().await.unwrap();
        transport1.shutdown().await.unwrap();
        task0.await.unwrap();
        task1.await.unwrap();
    }

    #[nuclei::test(threads = 0)]
    async fn disconnect_drops_connected_peer() {
        let key0 = SecretKey::generate();
        let key1 = SecretKey::generate();
        let (command_tx0, mut events0, _replicators0, task0) =
            spawn_endpoint(test_config(key0.clone()), edge::testing::edge())
                .await
                .unwrap();
        let (command_tx1, _events1, _replicators1, task1) =
            spawn_endpoint(test_config(key1.clone()), edge::testing::edge())
                .await
                .unwrap();
        let transport0 = IrohTransport::new(command_tx0, key0);
        let transport1 = IrohTransport::new(command_tx1, key1);

        transport0
            .dial(
                transport1.local_peer_id(),
                transport1.listen_addresses().await.unwrap(),
            )
            .await
            .unwrap();
        transport0
            .poll_until_connected(transport1.local_peer_id(), Duration::from_secs(5))
            .await
            .unwrap();

        let connected = transport0.connected_peers().await.unwrap();
        assert!(connected
            .iter()
            .any(|p| p.as_str() == transport1.local_peer_id().as_str()));

        transport0
            .disconnect(transport1.local_peer_id())
            .await
            .unwrap();
        // The peer's last connection closing is the event. A redial after
        // it (the record exchange a connect starts may dial again) is a new
        // connection, so the peer's absence is not waited for.
        loop {
            let event = timeout(Duration::from_secs(5), events0.recv())
                .await
                .expect("timed out waiting for the disconnection")
                .expect("iroh event channel closed");
            if matches!(&event, TransportEvent::PeerDisconnected(peer) if peer == transport1.local_peer_id())
            {
                break;
            }
        }

        transport0.shutdown().await.unwrap();
        transport1.shutdown().await.unwrap();
        task0.await.unwrap();
        task1.await.unwrap();
    }

    #[nuclei::test(threads = 0)]
    async fn disconnect_absent_peer_is_ok() {
        let key0 = SecretKey::generate();
        let key1 = SecretKey::generate();
        let (command_tx0, _events0, _replicators0, task0) =
            spawn_endpoint(test_config(key0.clone()), edge::testing::edge())
                .await
                .unwrap();
        let transport0 = IrohTransport::new(command_tx0, key0);
        let never_connected = PeerId::new(key1.public().to_string());

        transport0
            .disconnect(&never_connected)
            .await
            .expect("disconnecting a never-connected peer must be Ok");

        transport0.shutdown().await.unwrap();
        task0.await.unwrap();
    }

    #[nuclei::test(threads = 0)]
    async fn three_node_relay_preserves_origin_without_promoting_hop() {
        use bytes::Bytes;

        let key0 = SecretKey::generate();
        let key1 = SecretKey::generate();
        let key2 = SecretKey::generate();
        // Gossip can hand node 2 node 0's address. The configured allowlist is
        // inbound-only, so revoke the 0-2 pair explicitly to keep this test's
        // topology on the relay path while allowing node 0's origin through it.
        let only = |key: &SecretKey| {
            let mut config = test_config(key.clone());
            config.allowlist = crate::iroh::IrohAllowlistConfig::Explicit(
                [key1.public().to_string()].into_iter().collect(),
            );
            config
        };
        let (command_tx0, _events0, _replicators0, task0) =
            spawn_endpoint(only(&key0), edge::testing::edge())
                .await
                .unwrap();
        let (command_tx1, _events1, _replicators1, task1) =
            spawn_endpoint(test_config(key1.clone()), edge::testing::edge())
                .await
                .unwrap();
        let (command_tx2, mut events2, _replicators2, task2) =
            spawn_endpoint(only(&key2), edge::testing::edge())
                .await
                .unwrap();
        let transport0 = IrohTransport::new(command_tx0, key0);
        let transport1 = IrohTransport::new(command_tx1, key1);
        let transport2 = IrohTransport::new(command_tx2, key2);

        transport0
            .deny_peer(transport2.local_peer_id())
            .await
            .unwrap();
        transport2
            .deny_peer(transport0.local_peer_id())
            .await
            .unwrap();

        transport0
            .dial(
                transport1.local_peer_id(),
                transport1.listen_addresses().await.unwrap(),
            )
            .await
            .unwrap();
        transport1
            .dial(
                transport2.local_peer_id(),
                transport2.listen_addresses().await.unwrap(),
            )
            .await
            .unwrap();
        transport0
            .poll_until_connected(transport1.local_peer_id(), Duration::from_secs(5))
            .await
            .unwrap();
        transport1
            .poll_until_connected(transport2.local_peer_id(), Duration::from_secs(5))
            .await
            .unwrap();

        let topic = DefraTopic::collection("collection");
        transport0.subscribe(topic.clone()).await.unwrap();
        transport1.subscribe(topic.clone()).await.unwrap();
        transport2.subscribe(topic.clone()).await.unwrap();

        async fn wait_for_topic_peer(transport: &IrohTransport, topic: &DefraTopic, peer: &PeerId) {
            timeout(Duration::from_secs(5), async {
                loop {
                    if transport
                        .topic_peers(topic.clone())
                        .await
                        .unwrap()
                        .iter()
                        .any(|candidate| candidate == peer)
                    {
                        return;
                    }
                    crate::rt::yield_now().await;
                }
            })
            .await
            .expect("gossip topic did not form the expected chain");
        }
        wait_for_topic_peer(&transport0, &topic, transport1.local_peer_id()).await;
        wait_for_topic_peer(&transport1, &topic, transport0.local_peer_id()).await;
        wait_for_topic_peer(&transport1, &topic, transport2.local_peer_id()).await;
        wait_for_topic_peer(&transport2, &topic, transport1.local_peer_id()).await;

        let mut broadcast = PushLogBroadcast::new(
            "doc".to_string(),
            Bytes::from_static(&[1, 2, 3]),
            "collection".to_string(),
            "creator".to_string(),
            Bytes::from_static(&[4, 5, 6]),
        );
        broadcast.source_peer_id = Some(transport0.local_peer_id().to_string());
        let origin_bytes = broadcast.origin_signing_bytes().unwrap();
        broadcast.origin_signature = Some(transport0.sign(&origin_bytes).unwrap());
        transport0.publish(topic, broadcast).await.unwrap();

        loop {
            let event = timeout(Duration::from_secs(10), events2.recv())
                .await
                .expect("timed out waiting for relayed head hint")
                .expect("iroh event channel closed");
            if let TransportEvent::GossipMessage {
                propagation_source,
                message,
                ..
            } = event
            {
                assert_eq!(propagation_source, *transport1.local_peer_id());
                assert_eq!(
                    message.authenticated_source_peer_id(),
                    Some(transport1.local_peer_id().as_str())
                );
                assert_eq!(
                    message.authenticated_origin_peer_id(),
                    Some(transport0.local_peer_id().as_str())
                );
                break;
            }
        }

        async fn assert_direct_link_refused(dialer: &IrohTransport, server: &IrohTransport) {
            let addrs = server.listen_addresses().await.unwrap();
            assert!(
                dialer.dial(server.local_peer_id(), addrs).await.is_err(),
                "a revoked peer must not be dialled"
            );
            let deadline = crate::rt::time::Instant::now() + Duration::from_millis(300);
            while crate::rt::time::Instant::now() < deadline {
                assert!(
                    !server
                        .connected_peers()
                        .await
                        .unwrap()
                        .contains(dialer.local_peer_id()),
                    "the revoked pair must not form a direct link that bypasses the relay"
                );
                crate::rt::yield_now().await;
            }
        }
        assert_direct_link_refused(&transport2, &transport0).await;
        assert_direct_link_refused(&transport0, &transport2).await;

        transport0.shutdown().await.unwrap();
        transport1.shutdown().await.unwrap();
        transport2.shutdown().await.unwrap();
        task0.await.unwrap();
        task1.await.unwrap();
        task2.await.unwrap();
    }

    #[nuclei::test(threads = 0)]
    async fn publish_raw_emits_gossip_raw_message_on_registered_topic() {
        use crate::topics::{DefraTopic, ENCRYPTION_TOPIC};

        let key0 = SecretKey::generate();
        let key1 = SecretKey::generate();
        let (command_tx0, mut events0, _replicators0, task0) =
            spawn_endpoint(test_config(key0.clone()), edge::testing::edge())
                .await
                .unwrap();
        let (command_tx1, mut events1, _replicators1, task1) =
            spawn_endpoint(test_config(key1.clone()), edge::testing::edge())
                .await
                .unwrap();
        let transport0 = IrohTransport::new(command_tx0, key0);
        let transport1 = IrohTransport::new(command_tx1, key1);

        transport0
            .dial(
                transport1.local_peer_id(),
                transport1.listen_addresses().await.unwrap(),
            )
            .await
            .unwrap();
        transport0
            .poll_until_connected(transport1.local_peer_id(), Duration::from_secs(5))
            .await
            .unwrap();
        transport1
            .poll_until_connected(transport0.local_peer_id(), Duration::from_secs(5))
            .await
            .unwrap();

        // Both subscribe to the encryption topic (spawns the gossip reader),
        // then the receiver registers it as raw-routed.
        transport0.subscribe(DefraTopic::Encryption).await.unwrap();
        transport1.subscribe(DefraTopic::Encryption).await.unwrap();
        transport1
            .register_pubsub_rpc_topic(ENCRYPTION_TOPIC.to_string())
            .await
            .unwrap();

        // Wait for the gossip mesh to form on BOTH sides so the broadcast is
        // deliverable from the sender to the receiver.
        async fn wait_peer_subscribed(
            events: &mut crate::sync::DispatchReceiver<TransportEvent<iroh::endpoint::SendStream>>,
        ) {
            loop {
                let event = timeout(Duration::from_secs(5), events.recv())
                    .await
                    .expect("timed out waiting for peer subscription")
                    .expect("iroh event channel closed");
                if let TransportEvent::PeerSubscribed { topic, .. } = &event {
                    if topic == ENCRYPTION_TOPIC {
                        break;
                    }
                }
            }
        }
        wait_peer_subscribed(&mut events0).await;
        wait_peer_subscribed(&mut events1).await;

        let payload = vec![0xCB, 0x0Au8, 0x01, 0x02, 0x03];
        transport0
            .publish_raw(ENCRYPTION_TOPIC.to_string(), payload.clone())
            .await
            .unwrap();

        loop {
            let event = timeout(Duration::from_secs(10), events1.recv())
                .await
                .expect("timed out waiting for raw gossip message")
                .expect("iroh event channel closed");
            match event {
                TransportEvent::GossipRawMessage {
                    propagation_source,
                    topic,
                    data,
                    ..
                } => {
                    assert_eq!(propagation_source, *transport0.local_peer_id());
                    assert_eq!(topic, ENCRYPTION_TOPIC);
                    assert_eq!(data, payload);
                    break;
                }
                TransportEvent::GossipMessage { .. } => {
                    panic!("raw-registered topic must not decode as PushLogBroadcast");
                }
                _ => continue,
            }
        }

        transport0.shutdown().await.unwrap();
        transport1.shutdown().await.unwrap();
        task0.await.unwrap();
        task1.await.unwrap();
    }

    /// A record one node signs reaches a connected peer's book over the
    /// discovery topic, and advertises the public collection it holds.
    #[nuclei::test(threads = 0)]
    async fn a_service_record_reaches_a_connected_peer() {
        let key0 = SecretKey::generate();
        let key1 = SecretKey::generate();
        let (command_tx0, mut events0, _replicators0, task0) =
            spawn_endpoint(test_config(key0.clone()), edge::testing::edge())
                .await
                .unwrap();
        let (command_tx1, mut events1, _replicators1, task1) =
            spawn_endpoint(test_config(key1.clone()), edge::testing::edge())
                .await
                .unwrap();
        let transport0 = IrohTransport::new(command_tx0, key0);
        let transport1 = IrohTransport::new(command_tx1, key1);
        transport1
            .dial(
                transport0.local_peer_id(),
                transport0.listen_addresses().await.unwrap(),
            )
            .await
            .unwrap();
        // Both sides must hold the other as a records-topic neighbour: an
        // announcement sent before node 0 has one is lost, and the pointer
        // lookup that recovers it runs only once per 10-second tick.
        for events in [&mut events0, &mut events1] {
            loop {
                let event = timeout(Duration::from_secs(5), events.recv())
                    .await
                    .expect("timed out waiting for the records topic")
                    .expect("iroh event channel closed");
                if matches!(&event, TransportEvent::PeerSubscribed { topic, .. } if topic == RECORDS_TOPIC)
                {
                    break;
                }
            }
        }

        transport0
            .subscribe(DefraTopic::Collection("users".into()))
            .await
            .unwrap();
        let mut public_collections = rapidhash::RapidHashSet::default();
        public_collections.insert("users".to_owned());
        transport0
            .set_service_profile(ServiceProfile {
                secret: None,
                role: Role::Archive,
                public_collections,
                offers: vec![Service::Kms],
            })
            .await
            .unwrap();

        let record = timeout(Duration::from_secs(10), async {
            loop {
                if let Some(record) = transport1
                    .service_record(transport0.local_peer_id().clone())
                    .await
                    .unwrap()
                {
                    return record;
                }
                crate::rt::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the record never reached the peer");
        assert_eq!(
            record.services,
            vec![
                Service::Kms,
                Service::Collection {
                    key: CollectionKey::Plain("users".into()),
                    role: Role::Archive,
                },
            ]
        );

        transport0.shutdown().await.unwrap();
        transport1.shutdown().await.unwrap();
        task0.await.unwrap();
        task1.await.unwrap();
    }

    /// Regression for #976: `subscribe_raw` must JOIN the gossip mesh for a raw
    /// string sub-topic (here a KMS `encryption/<peer>/_response`-style topic
    /// that no `DefraTopic::subscribe` covers) and spawn a reader, so a peer's
    /// `publish_raw` on the same string is actually received as a
    /// `GossipRawMessage`. Before the fix `subscribe_raw` only registered the
    /// topic for raw routing without joining, so the message never arrived and
    /// the KMS key fetch timed out.
    #[nuclei::test(threads = 0)]
    async fn subscribe_raw_joins_mesh_and_receives_publish_raw() {
        let key0 = SecretKey::generate();
        let key1 = SecretKey::generate();
        let (command_tx0, mut events0, _replicators0, task0) =
            spawn_endpoint(test_config(key0.clone()), edge::testing::edge())
                .await
                .unwrap();
        let (command_tx1, mut events1, _replicators1, task1) =
            spawn_endpoint(test_config(key1.clone()), edge::testing::edge())
                .await
                .unwrap();
        let transport0 = IrohTransport::new(command_tx0, key0);
        let transport1 = IrohTransport::new(command_tx1, key1);

        transport0
            .dial(
                transport1.local_peer_id(),
                transport1.listen_addresses().await.unwrap(),
            )
            .await
            .unwrap();
        transport0
            .poll_until_connected(transport1.local_peer_id(), Duration::from_secs(5))
            .await
            .unwrap();
        transport1
            .poll_until_connected(transport0.local_peer_id(), Duration::from_secs(5))
            .await
            .unwrap();

        // A `_response`-style sub-topic not covered by any DefraTopic. Both
        // peers join it via subscribe_raw so the mesh forms; publisher then
        // broadcasts raw bytes on the same string.
        let response_topic = format!(
            "encryption/{}/_response",
            transport1.local_peer_id().as_str()
        );
        transport0
            .subscribe_raw(response_topic.clone())
            .await
            .unwrap();
        transport1
            .subscribe_raw(response_topic.clone())
            .await
            .unwrap();

        async fn wait_peer_subscribed(
            events: &mut crate::sync::DispatchReceiver<TransportEvent<iroh::endpoint::SendStream>>,
            want_topic: &str,
        ) {
            loop {
                let event = timeout(Duration::from_secs(5), events.recv())
                    .await
                    .expect("timed out waiting for peer subscription")
                    .expect("iroh event channel closed");
                if let TransportEvent::PeerSubscribed { topic, .. } = &event {
                    if topic == want_topic {
                        break;
                    }
                }
            }
        }
        wait_peer_subscribed(&mut events0, &response_topic).await;
        wait_peer_subscribed(&mut events1, &response_topic).await;

        let payload = vec![0xA1u8, 0x02, 0x03, 0x04];
        transport0
            .publish_raw(response_topic.clone(), payload.clone())
            .await
            .unwrap();

        loop {
            let event = timeout(Duration::from_secs(10), events1.recv())
                .await
                .expect("timed out waiting for raw gossip reply on _response sub-topic")
                .expect("iroh event channel closed");
            match event {
                TransportEvent::GossipRawMessage { topic, data, .. } => {
                    assert_eq!(topic, response_topic);
                    assert_eq!(data, payload);
                    break;
                }
                TransportEvent::GossipMessage { .. } => {
                    panic!("raw-subscribed topic must not decode as PushLogBroadcast");
                }
                _ => continue,
            }
        }

        transport0.shutdown().await.unwrap();
        transport1.shutdown().await.unwrap();
        task0.await.unwrap();
        task1.await.unwrap();
    }

    #[nuclei::test(threads = 0)]
    async fn se_artifacts_roundtrip_signs_and_verifies_sender() {
        let key0 = SecretKey::generate();
        let key1 = SecretKey::generate();
        let (command_tx0, _events0, _replicators0, task0) =
            spawn_endpoint(test_config(key0.clone()), edge::testing::edge())
                .await
                .unwrap();
        let (command_tx1, mut events1, _replicators1, task1) =
            spawn_endpoint(test_config(key1.clone()), edge::testing::edge())
                .await
                .unwrap();
        let transport0 = IrohTransport::new(command_tx0, key0);
        let transport1 = IrohTransport::new(command_tx1, key1);

        transport0
            .dial(
                transport1.local_peer_id(),
                transport1.listen_addresses().await.unwrap(),
            )
            .await
            .unwrap();
        transport0
            .poll_until_connected(transport1.local_peer_id(), Duration::from_secs(5))
            .await
            .unwrap();
        transport1
            .poll_until_connected(transport0.local_peer_id(), Duration::from_secs(5))
            .await
            .unwrap();

        let request = PushSEArtifactsRequest::new(
            "collection1",
            vec![SEArtifact::new("doc1", "name", vec![4, 5, 6])],
        );
        transport0
            .send_se_artifacts(transport1.local_peer_id(), request)
            .await
            .unwrap();

        loop {
            let event = timeout(Duration::from_secs(5), events1.recv())
                .await
                .expect("timed out waiting for SE artifacts")
                .expect("iroh event channel closed");
            if let TransportEvent::SEArtifactsReceived { peer_id, data } = event {
                assert_eq!(peer_id, *transport0.local_peer_id());
                let received: PushSEArtifactsRequest =
                    defra_core::cbor::from_slice(&data).expect("SE artifacts should decode");
                assert_eq!(received.sender_id, transport0.local_peer_id().to_string());
                assert!(received.signature.is_some());
                assert_eq!(received.collection_id, "collection1");
                assert_eq!(received.artifacts.len(), 1);
                assert_eq!(received.artifacts[0].doc_id, "doc1");
                assert_eq!(received.artifacts[0].search_tag, vec![4, 5, 6]);
                break;
            }
        }

        transport0.shutdown().await.unwrap();
        transport1.shutdown().await.unwrap();
        task0.await.unwrap();
        task1.await.unwrap();
    }
}
