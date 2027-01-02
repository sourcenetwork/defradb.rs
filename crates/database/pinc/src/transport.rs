//! `P2PTransport` over a pinc endpoint.
//!
//! `PincTransport` is the `Clone + Send + Sync` facade: identity and signing
//! are local, replicators live in the shared registry, and everything that
//! touches the network is a command to the endpoint's thread.

#[cfg(test)]
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use cid::Cid;
use futures::FutureExt;
use pinc_crypto::IdentityAlg;

use p2p::access::ReplicatorRegistry;
use p2p::error::{Error, Result};
use p2p::message::{
    BranchableSyncReply, BranchableSyncRequest, CarFetchRequest, DocSyncReply, DocSyncRequest,
    HeldCids, ManageQueryReply, ManageQueryRequest, ManageReply, ManageRequest, PushLogBroadcast,
    PushLogReply, PushLogRequest, PushSEArtifactsRequest, QuerySEArtifactsReply,
    QuerySEArtifactsRequest,
};
use p2p::replicator::ReplicatorInfo;
use p2p::rt::{mpsc, oneshot};
use p2p::signing::sign_with_transport;
use p2p::topics::DefraTopic;
use p2p::transport::{MessageId, P2PTransport, PeerAddr, PeerId};
use p2p::ExplicitReplayCapabilityCache;
use p2p::QueryId;

use super::admission::AdmissionAuthority;
use super::command::{Command, CommandSender, EndpointStopped, Outbound, ReplyBody};
use super::endpoint::MAX_TOPIC_MESSAGE;
use super::fetch_stats::FetchStats;
use super::identity::PincIdentity;
use super::protocol_stream::{ProtocolRecvStream, ProtocolSendStream};
use super::seed::PeerSeeds;
use super::services;
use super::stream_protocols::StreamProtocol;
use super::token::PincResponseToken;
use super::topics::{PublishCounters, PublishStats};
use super::wire;
use super::{Error as PincError, Result as PincResult};

trait CommandFactory<T, E>: FnOnce(oneshot::Sender<PincResult<T, E>>) -> Command {}

impl<T, E, F> CommandFactory<T, E> for F where
    F: FnOnce(oneshot::Sender<PincResult<T, E>>) -> Command
{
}

/// Non-generic core for queuing a command onto the endpoint's bounded channel.
async fn dispatch_command(commands: &mpsc::Sender<Command>, command: Command) -> Result<()> {
    commands.send(command).await.map_err(|_| Error::ChannelSend)
}

/// Queue `command` and await its oneshot reply, parameterized only on `(T, E)`
/// rather than each call site's command-construction closure.
async fn send_and_recv<T, E>(
    commands: &mpsc::Sender<Command>,
    command: Command,
    rx: oneshot::Receiver<PincResult<T, E>>,
) -> PincResult<T, E>
where
    E: From<Error>,
{
    dispatch_command(commands, command).await?;
    rx.await.map_err(|_| E::from(Error::ChannelReceive))?
}

#[derive(Clone)]
pub struct PincTransport {
    // Dropped before `commands`: the endpoint, woken by the last sender going,
    // must already see that no transport is left.
    stopped: EndpointStopped,
    commands: mpsc::Sender<Command>,
    identity: PincIdentity,
    replicators: Arc<ReplicatorRegistry>,
    explicit_replay_capabilities: ExplicitReplayCapabilityCache,
    publishes: Arc<PublishCounters>,
    fetch_stats: Arc<FetchStats>,
}

impl PincTransport {
    pub(super) fn new(
        commands: CommandSender,
        seeds: &PeerSeeds,
        replicators: Arc<ReplicatorRegistry>,
        publishes: Arc<PublishCounters>,
        fetch_stats: Arc<FetchStats>,
    ) -> PincResult<Self> {
        let (commands, stopped) = commands;
        let identity = PincIdentity::from_seeds(seeds)?;
        Ok(Self {
            stopped,
            commands,
            identity,
            replicators,
            explicit_replay_capabilities: ExplicitReplayCapabilityCache::default(),
            publishes,
            fetch_stats,
        })
    }

    /// The record this node holds for `peer_id`, as that peer's record
    /// stream delivered it: `None` until one arrives, and not yet verified.
    #[cfg(test)]
    pub async fn record(&self, peer_id: &PeerId) -> Result<Option<Vec<u8>>> {
        self.send_command(|reply| Command::Record {
            peer_id: peer_id.clone(),
            reply,
        })
        .await
    }

    /// The addresses this node kept for `peer_id`, in the order it kept them.
    #[cfg(test)]
    pub async fn remotes(&self, peer_id: &PeerId) -> Result<Vec<SocketAddr>> {
        self.send_command(|reply| Command::Remotes {
            peer_id: peer_id.clone(),
            reply,
        })
        .await
    }

    /// Make datagrams to `addr` leave from the spare socket at once, as a
    /// flip after two unanswered dials does.
    #[cfg(test)]
    pub async fn force_spare(&self, peer_id: &PeerId, addr: SocketAddr) -> Result<()> {
        self.send_command(|reply| Command::ForceSpare {
            peer_id: peer_id.clone(),
            addr,
            reply,
        })
        .await
    }

    /// The publishes of this node that failed where no caller heard of it
    /// (hub or direct), were refused, or were retried.
    pub fn publish_stats(&self) -> PublishStats {
        self.publishes.snapshot()
    }

    /// Whether a topic message published now is sent to anyone: a node with
    /// no hub and no connected peer publishes to nobody.
    pub async fn publish_reaches(&self) -> PincResult<bool> {
        self.send_command(|reply| Command::PublishReaches { reply })
            .await
            .map_err(PincError::P2p)
    }

    /// Signs messages as this node, with the identity its connections
    /// authenticate.
    pub fn message_signer(&self) -> crate::MessageSigner {
        crate::MessageSigner::new(self.identity.clone())
    }

    /// Open a stream for `protocol` to `peer_id`, dialing `addrs` if the two
    /// nodes share no connection, and write `request` as its first message.
    /// The peer serves it if it registered `protocol`.
    pub async fn open_stream(
        &self,
        peer_id: &PeerId,
        addrs: Vec<PeerAddr>,
        protocol: &StreamProtocol,
        request: Vec<u8>,
    ) -> PincResult<(ProtocolSendStream, ProtocolRecvStream)> {
        self.send_command(|reply| Command::OpenStream {
            peer_id: peer_id.clone(),
            addrs,
            protocol: *protocol,
            request,
            reply,
        })
        .await
    }

    fn send_command<'transport, T, E, F>(
        &'transport self,
        make: F,
    ) -> impl std::future::Future<Output = PincResult<T, E>> + 'transport
    where
        T: 'transport,
        E: From<Error> + 'transport,
        F: CommandFactory<T, E>,
    {
        let (tx, rx) = oneshot::channel();
        let command = make(tx);
        send_and_recv(&self.commands, command, rx)
    }

    pub(super) async fn request(
        &self,
        peer_id: &PeerId,
        tag: &'static [u8],
        body: Vec<u8>,
        outbound: Outbound,
    ) -> Result<Vec<u8>> {
        self.send_command(|reply| Command::Request {
            peer_id: peer_id.clone(),
            tag,
            body,
            outbound,
            reply,
        })
        .await
    }

    async fn reply(&self, token: PincResponseToken, body: ReplyBody) -> Result<()> {
        let (id, commands) = token.spend();
        let (tx, rx) = oneshot::channel();
        send_and_recv(
            &commands,
            Command::Reply {
                id,
                body,
                reply: tx,
            },
            rx,
        )
        .await
    }

    async fn reply_message<T>(&self, token: PincResponseToken, reply: &T) -> Result<()>
    where
        T: serde::Serialize,
    {
        self.reply(token, ReplyBody::Framed(wire::encode(reply)?))
            .await
    }

    pub fn set_explicit_replay_capability(
        &self,
        peer_id: &PeerId,
        collection_id: &str,
        capability: &str,
    ) -> PincResult<()> {
        self.explicit_replay_capabilities
            .set(
                self.local_peer_id().as_str(),
                peer_id.as_str(),
                collection_id,
                capability,
            )
            .map_err(PincError::P2p)
    }

    /// Replace the peer's capabilities with `capabilities`, as the add
    /// committed at `generation` wrote them, filtered by any newer removal.
    /// Returns false when a newer add already replaced them.
    pub fn replace_explicit_replay_capabilities_at(
        &self,
        peer_id: &PeerId,
        capabilities: &[(String, String)],
        generation: u64,
    ) -> PincResult<bool> {
        self.explicit_replay_capabilities
            .replace_at(
                self.local_peer_id().as_str(),
                peer_id.as_str(),
                capabilities,
                generation,
            )
            .map_err(PincError::P2p)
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

    /// Tell the endpoint the network may have changed: it probes its paths.
    pub async fn network_change(&self) -> PincResult<()> {
        self.send_command(|reply| Command::NetworkChange { reply })
            .await
            .map_err(PincError::P2p)
    }

    /// Ask `peer_id` for its heads of a branchable collection and return its
    /// reply to the caller instead of queuing it as a transport event. A
    /// request the peer took and did not answer fails with
    /// [`Error::NoReply`]; any other error means it was not sent.
    #[cfg_attr(
        all(dylint_lib = "defra_code_shape", not(test)),
        expect(
            crate_result,
            reason = "the p2p transport's error, which its caller reports"
        )
    )]
    pub async fn ask_branchable_sync(
        &self,
        peer_id: &PeerId,
        req: &BranchableSyncRequest,
    ) -> Result<BranchableSyncReply> {
        let bytes = self
            .request(
                peer_id,
                services::STREAM_BRANCHABLE,
                wire::encode(req)?,
                Outbound::AskAnswered,
            )
            .await?;
        wire::decode(bytes).map_err(|error| Error::NoReply {
            peer_id: peer_id.to_string(),
            reason: error.to_string(),
        })
    }

    /// Dial `peer_id` for a caller that named it (`ConnectPeers`,
    /// `AddReplicator`): lifts a `DisconnectPeers` of it on this node. A
    /// plain [`P2PTransport::dial`] is refused while one holds.
    pub async fn dial_explicit(&self, peer_id: &PeerId, addrs: Vec<PeerAddr>) -> PincResult<()> {
        self.send_command(|reply| Command::Dial {
            peer_id: peer_id.clone(),
            addrs,
            explicit: true,
            reply,
        })
        .await
        .map_err(PincError::P2p)
    }

    /// Admit `peer_id`: add it to an explicit allowlist and, with the
    /// authority to revoke, lift a revocation of it.
    pub async fn allow_peer(
        &self,
        peer_id: &PeerId,
        authority: AdmissionAuthority,
    ) -> PincResult<()> {
        self.send_command(|reply| Command::AllowPeer {
            peer_id: peer_id.clone(),
            authority,
            reply,
        })
        .await
        .map_err(PincError::P2p)
    }

    /// Bar `peer_id` in both directions: every session with it ends within
    /// the call, and no new one comes up until it is allowed again.
    pub async fn deny_peer(&self, peer_id: &PeerId) -> PincResult<()> {
        self.send_command(|reply| Command::DenyPeer {
            peer_id: peer_id.clone(),
            reply,
        })
        .await
        .map_err(PincError::P2p)
    }

    pub async fn is_peer_revoked(&self, peer_id: &PeerId) -> PincResult<bool> {
        self.send_command(|reply| Command::IsPeerRevoked {
            peer_id: peer_id.clone(),
            reply,
        })
        .await
        .map_err(PincError::P2p)
    }

    /// Resolve a peer's Defra identity: it signs a token whose audience is
    /// this node, over the connection pinc authenticated.
    pub async fn get_peer_identity(&self, peer_id: &PeerId) -> PincResult<Option<identity::Did>> {
        let request = p2p::message::IdentityRequest::new(self.local_peer_id().to_string());
        let bytes = self
            .request(
                peer_id,
                services::STREAM_IDENTITY,
                wire::encode(&request)?,
                Outbound::Ask,
            )
            .await?;
        let response: p2p::message::IdentityResponse = wire::decode(bytes)?;
        if let Some(error) = response.err_message.as_deref() {
            if error == p2p::message::IDENTITY_UNCONFIGURED_ERROR {
                return Ok(None);
            }
            return Err(
                Error::Transport(format!("peer identity challenge failed: {error}")).into(),
            );
        }
        let caller = std::str::from_utf8(&response.identity_token)
            .map_err(|_| identity::Error::from(identity::auth::Rejection::InvalidToken))
            .and_then(|token| {
                identity::auth::verify_bearer_signing_key_only(
                    token,
                    &[self.local_peer_id().as_str()],
                )
            })
            .map_err(|source| PincError::PeerIdentity {
                context: "peer identity token rejected",
                source,
            })?;
        Ok(Some(caller.did))
    }
}

#[async_trait]
impl P2PTransport for PincTransport {
    type ResponseToken = PincResponseToken;

    fn local_peer_id(&self) -> &PeerId {
        self.identity.peer_id()
    }

    fn local_public_key_proto(&self) -> &[u8] {
        self.identity.public_key()
    }

    fn sign(&self, data: &[u8]) -> Result<Vec<u8>> {
        let mut signature = vec![0; IdentityAlg::Hybrid.signature_len()];
        let len = self
            .identity
            .keypair()
            .sign(data, &mut signature)
            .map_err(|error| Error::Transport(format!("pinc signing failed: {error}")))?;
        signature.truncate(len);
        Ok(signature)
    }

    async fn dial(&self, peer_id: &PeerId, addrs: Vec<PeerAddr>) -> Result<()> {
        self.send_command(|reply| Command::Dial {
            peer_id: peer_id.clone(),
            addrs,
            explicit: false,
            reply,
        })
        .await
    }

    async fn disconnect(&self, peer_id: &PeerId) -> Result<()> {
        self.send_command(|reply| Command::Disconnect {
            peer_id: peer_id.clone(),
            reply,
        })
        .await
    }

    fn parse_dial_addr(&self, addr: &str) -> Result<(PeerId, Vec<PeerAddr>)> {
        super::addr::parse_public_peer_addr(addr).map_err(|error| match error {
            crate::Error::EmptyAddress => Error::InvalidPeerId("empty pinc address".into()),
            crate::Error::InvalidAddress { address, source } => {
                Error::InvalidPeerId(format!("invalid pinc address {address:?}: {source}"))
            }
            crate::Error::P2p(source) => source,
            error => Error::InvalidPeerId(error.to_string()),
        })
    }

    async fn connected_peers(&self) -> Result<Vec<PeerId>> {
        self.send_command(|reply| Command::ConnectedPeers { reply })
            .await
    }

    async fn inbound_budget(&self) -> Result<Vec<p2p::transport::InboundClassSnapshot>> {
        self.send_command(|reply| Command::InboundBudget { reply })
            .await
    }

    async fn disconnect_gate(&self) -> Result<Option<p2p::transport::DisconnectGateSnapshot>> {
        self.send_command(|reply| Command::DisconnectGate { reply })
            .await
            .map(Some)
    }

    /// How each peer answered this node's CAR fetches, from the outcome each
    /// fetch's reply was classified as.
    async fn fetch_stats(&self) -> Result<Vec<p2p::transport::PeerFetchStats>> {
        Ok(self.fetch_stats.snapshot())
    }

    async fn peer_connection(
        &self,
        peer_id: &PeerId,
    ) -> Result<Option<p2p::transport::PeerConnectionInfo>> {
        self.send_command(|reply| Command::PeerConnection {
            peer_id: peer_id.clone(),
            reply,
        })
        .await
    }

    async fn listen_addresses(&self) -> Result<Vec<PeerAddr>> {
        self.send_command(|reply| Command::ListenAddresses { reply })
            .await
    }

    async fn poll_until_connected(&self, peer_id: &PeerId, timeout: Duration) -> Result<()> {
        let wait_for_peer = self.send_command(|reply| Command::WaitConnected {
            peer_id: peer_id.clone(),
            reply,
        });
        futures::select_biased! {
            _ = self.stopped.clone() => Err(Error::ChannelSend),
            result = p2p::rt::time::timeout(timeout, wait_for_peer).fuse() => {
                result.unwrap_or_else(|_| Err(Error::ConnectionTimeout(peer_id.to_string())))
            }
        }
    }

    async fn peer_addresses(&self) -> Result<Vec<String>> {
        self.send_command(|reply| Command::PeerAddresses { reply })
            .await
    }

    async fn subscribe(&self, topic: DefraTopic) -> Result<bool> {
        self.send_command(|reply| Command::Subscribe {
            topic: topic.to_string(),
            raw: false,
            reply,
        })
        .await
    }

    async fn unsubscribe(&self, topic: DefraTopic) -> Result<bool> {
        self.send_command(|reply| Command::Unsubscribe {
            topic: topic.to_string(),
            reply,
        })
        .await
    }

    /// A broadcast larger than one topic message no hub carries: it goes to
    /// every connected peer as a direct PushLog request instead.
    async fn publish(&self, topic: DefraTopic, msg: PushLogBroadcast) -> Result<MessageId> {
        let payload = msg
            .encode_gossip_payload()
            .map_err(|error| Error::CborSerialization(error.to_string()))?;
        if payload.len() > MAX_TOPIC_MESSAGE {
            return self.push_too_large(&topic, &msg, payload.len()).await;
        }
        self.send_command(|reply| Command::Publish {
            topic: topic.to_string(),
            payload,
            wait: false,
            reply,
        })
        .await
    }

    async fn publish_raw(&self, topic: String, data: Vec<u8>) -> Result<MessageId> {
        // A KMS request or reply: published before any member is known, it
        // reaches nobody.
        self.send_command(|reply| Command::Publish {
            topic,
            payload: data,
            wait: true,
            reply,
        })
        .await
    }

    /// One topic message: a KMS batch whose reply would be larger is split.
    fn max_raw_publish(&self) -> Option<usize> {
        Some(MAX_TOPIC_MESSAGE)
    }

    async fn subscribe_raw(&self, topic: String) -> Result<bool> {
        self.send_command(|reply| Command::Subscribe {
            topic,
            raw: true,
            reply,
        })
        .await
    }

    async fn register_pubsub_rpc_topic(&self, topic: String) -> Result<()> {
        self.send_command(|reply| Command::RegisterRawTopic { topic, reply })
            .await
    }

    async fn topic_peers(&self, topic: DefraTopic) -> Result<Vec<PeerId>> {
        self.send_command(|reply| Command::TopicPeers {
            topic: topic.to_string(),
            reply,
        })
        .await
    }

    async fn send_pushlog_response(
        &self,
        token: Self::ResponseToken,
        reply: PushLogReply,
    ) -> Result<()> {
        self.reply_message(token, &reply).await
    }

    async fn send_two_stream_request(
        &self,
        peer_id: &PeerId,
        mut req: PushLogRequest,
    ) -> Result<PushLogReply> {
        self.explicit_replay_capabilities
            .attach(peer_id.as_str(), &mut req);
        // The ack comes back on the request's stream; the capability is part
        // of the wire message, so it is signed again.
        req.supports_same_stream_reply = true;
        req.supports_retry_after = true;
        sign_with_transport(self, &mut req)?;
        let bytes = self
            .request(
                peer_id,
                services::STREAM_TWOSTREAM,
                wire::encode(&req)?,
                Outbound::Ask,
            )
            .await?;
        wire::decode(bytes)
    }

    async fn send_doc_sync_request(&self, peer_id: &PeerId, req: DocSyncRequest) -> Result<()> {
        self.request(
            peer_id,
            services::STREAM_DOCSYNC,
            wire::encode(&req)?,
            Outbound::Event {
                to_event: |peer_id, bytes| {
                    Ok(p2p::transport::TransportEvent::DocSyncReply {
                        peer_id,
                        reply: wire::decode(bytes)?,
                    })
                },
                answer_when_sent: false,
            },
        )
        .await
        .map(drop)
    }

    async fn send_branchable_sync_request(
        &self,
        peer_id: &PeerId,
        req: BranchableSyncRequest,
    ) -> Result<()> {
        self.request(
            peer_id,
            services::STREAM_BRANCHABLE,
            wire::encode(&req)?,
            Outbound::Event {
                to_event: |peer_id, bytes| {
                    Ok(p2p::transport::TransportEvent::BranchableSyncReply {
                        peer_id,
                        reply: wire::decode(bytes)?,
                    })
                },
                answer_when_sent: false,
            },
        )
        .await
        .map(drop)
    }

    async fn send_car_response_token(
        &self,
        token: Self::ResponseToken,
        car_data: Vec<u8>,
    ) -> Result<()> {
        self.reply(token, ReplyBody::Raw(car_data)).await
    }

    async fn send_doc_sync_response_token(
        &self,
        token: Self::ResponseToken,
        reply: DocSyncReply,
    ) -> Result<()> {
        self.reply_message(token, &reply).await
    }

    async fn send_branchable_sync_response_token(
        &self,
        token: Self::ResponseToken,
        reply: BranchableSyncReply,
    ) -> Result<()> {
        self.reply_message(token, &reply).await
    }

    async fn send_se_artifacts(
        &self,
        peer_id: &PeerId,
        mut req: PushSEArtifactsRequest,
    ) -> Result<()> {
        sign_with_transport(self, &mut req)?;
        self.request(
            peer_id,
            services::STREAM_SE,
            wire::encode(&req)?,
            Outbound::Tell,
        )
        .await
        .map(drop)
    }

    async fn send_se_query_request(
        &self,
        peer_id: &PeerId,
        req: QuerySEArtifactsRequest,
    ) -> Result<()> {
        self.request(
            peer_id,
            services::STREAM_SE_QUERY,
            wire::encode(&req)?,
            Outbound::Event {
                to_event: |peer_id, bytes| {
                    let mut reply: QuerySEArtifactsReply = wire::decode(bytes)?;
                    super::serve::verify_signed_sender(&peer_id, &mut reply)?;
                    Ok(p2p::transport::TransportEvent::SEQueryReply { peer_id, reply })
                },
                answer_when_sent: true,
            },
        )
        .await
        .map(drop)
    }

    async fn send_se_query_response(
        &self,
        _peer_id: &PeerId,
        token: Option<Self::ResponseToken>,
        reply: QuerySEArtifactsReply,
    ) -> Result<()> {
        match token {
            Some(token) => self.reply_message(token, &reply).await,
            None => Err(p2p::transport::no_reply_stream(
                "searchable-encryption query",
            )),
        }
    }

    async fn send_manage_request(&self, peer_id: &PeerId, req: ManageRequest) -> Result<()> {
        self.request(
            peer_id,
            services::STREAM_MANAGE,
            wire::encode(&req)?,
            Outbound::Event {
                to_event: |peer_id, bytes| {
                    let mut reply: ManageReply = wire::decode(bytes)?;
                    super::serve::verify_signed_sender(&peer_id, &mut reply)?;
                    Ok(p2p::transport::TransportEvent::ManageReply { peer_id, reply })
                },
                answer_when_sent: true,
            },
        )
        .await
        .map(drop)
    }

    async fn send_manage_response(
        &self,
        _peer_id: &PeerId,
        token: Option<Self::ResponseToken>,
        reply: ManageReply,
    ) -> Result<()> {
        match token {
            Some(token) => self.reply_message(token, &reply).await,
            None => Err(p2p::transport::no_reply_stream("management")),
        }
    }

    async fn send_manage_query_request(
        &self,
        peer_id: &PeerId,
        req: ManageQueryRequest,
    ) -> Result<()> {
        self.request(
            peer_id,
            services::STREAM_MANAGE_QUERY,
            wire::encode(&req)?,
            Outbound::Event {
                to_event: |peer_id, bytes| {
                    let mut reply: ManageQueryReply = wire::decode(bytes)?;
                    super::serve::verify_signed_sender(&peer_id, &mut reply)?;
                    Ok(p2p::transport::TransportEvent::ManageQueryReply { peer_id, reply })
                },
                answer_when_sent: true,
            },
        )
        .await
        .map(drop)
    }

    async fn send_manage_query_response(
        &self,
        _peer_id: &PeerId,
        token: Option<Self::ResponseToken>,
        reply: ManageQueryReply,
    ) -> Result<()> {
        match token {
            Some(token) => self.reply_message(token, &reply).await,
            None => Err(p2p::transport::no_reply_stream("management query")),
        }
    }

    async fn sync_blocks(
        &self,
        root: Cid,
        providers: Vec<PeerId>,
        missing: Vec<Cid>,
    ) -> Result<QueryId> {
        self.sync(
            car_request(root, missing, None, HeldCids::default()),
            providers,
        )
        .await
    }

    async fn sync_blocks_within(
        &self,
        root: Cid,
        providers: Vec<PeerId>,
        missing: Vec<Cid>,
        max_depth: u32,
        held: HeldCids,
    ) -> Result<QueryId> {
        self.sync(car_request(root, missing, Some(max_depth), held), providers)
            .await
    }

    async fn cancel_sync(&self, query_id: QueryId) -> Result<bool> {
        self.send_command(|reply| Command::CancelSync { query_id, reply })
            .await
    }

    async fn create_replicator(&self, peer_id: &PeerId, collections: Vec<String>) -> Result<()> {
        let info = ReplicatorInfo::from_raw(peer_id.to_string(), collections, Vec::new());
        self.create_replicator_info(peer_id, info).await
    }

    async fn create_replicator_info(
        &self,
        peer_id: &PeerId,
        mut info: ReplicatorInfo,
    ) -> Result<()> {
        info.id = peer_id.to_string();
        self.replicators.set_replicator_info(info);
        Ok(())
    }

    async fn set_replicator_info_at(
        &self,
        peer_id: &PeerId,
        info: Option<ReplicatorInfo>,
        generation: u64,
        removal: Option<Vec<String>>,
    ) -> Result<Option<ReplicatorInfo>> {
        if let Some(remaining) = removal {
            self.explicit_replay_capabilities
                .retain_at(peer_id.as_str(), &remaining, generation);
        }
        let update = match info {
            Some(mut info) => {
                info.id = peer_id.to_string();
                self.replicators.set_replicator_info_at(info, generation)
            }
            None => self
                .replicators
                .remove_peer_at(peer_id.as_str(), generation),
        };
        Ok(update.into_displaced())
    }

    async fn delete_replicator(&self, peer_id: &PeerId) -> Result<()> {
        self.replicators.remove_peer(peer_id.as_str());
        self.explicit_replay_capabilities
            .clear_all(peer_id.as_str());
        Ok(())
    }

    async fn list_replicators(&self) -> Result<Vec<ReplicatorInfo>> {
        Ok(self.replicators.list_replicator_info())
    }

    async fn get_replicator(&self, peer_id: &PeerId) -> Result<Option<ReplicatorInfo>> {
        Ok(self.replicators.get_replicator_info(peer_id.as_str()))
    }

    async fn remove_replicator_collections(
        &self,
        peer_id: &PeerId,
        collections: Vec<String>,
    ) -> Result<bool> {
        let fully_deleted = self
            .replicators
            .remove_peer_collections(peer_id.as_str(), &collections);
        if fully_deleted {
            self.explicit_replay_capabilities
                .clear_all(peer_id.as_str());
        } else {
            self.explicit_replay_capabilities
                .clear(peer_id.as_str(), &collections);
        }
        Ok(fully_deleted)
    }

    async fn shutdown(&self) -> Result<()> {
        self.send_command(|reply| Command::Shutdown { reply }).await
    }
}

impl PincTransport {
    async fn sync(&self, request: CarFetchRequest, providers: Vec<PeerId>) -> Result<QueryId> {
        self.send_command(|reply| Command::SyncBlocks {
            request,
            providers,
            reply,
        })
        .await
    }
}

/// The CAR request a block sync sends each provider: the whole DAG below
/// `root`, or the closure below the missing frontier, cut at `max_depth`.
fn car_request(
    root: Cid,
    missing: Vec<Cid>,
    max_depth: Option<u32>,
    held: HeldCids,
) -> CarFetchRequest {
    if missing.is_empty() {
        CarFetchRequest::full_dag(root)
    } else {
        CarFetchRequest {
            max_depth,
            ..CarFetchRequest::selective_dag(root, missing)
        }
        .with_held(held)
    }
}

/// Resolves a peer's DID by the identity challenge, over the connection pinc
/// authenticated. No cache: each serve-boundary check asks again.
#[derive(Clone)]
pub struct PincPeerIdentityResolver {
    transport: PincTransport,
}

impl PincPeerIdentityResolver {
    pub fn new(transport: PincTransport) -> Self {
        Self { transport }
    }
}

/// How long a serve-boundary identity check waits for the peer.
pub(crate) const IDENTITY_DEADLINE: Duration = Duration::from_secs(10);

#[async_trait]
impl p2p::peer_identity::PeerIdentityResolver for PincPeerIdentityResolver {
    async fn resolve(&self, peer_id: &PeerId) -> Option<identity::Did> {
        p2p::rt::time::timeout(IDENTITY_DEADLINE, self.transport.get_peer_identity(peer_id))
            .await
            .ok()?
            .inspect_err(
                |error| tracing::debug!(%peer_id, %error, "pinc peer identity challenge failed"),
            )
            .ok()
            .flatten()
    }
}
