//! Commands sent from `IrohTransport` to the background `IrohEndpoint` event loop.

use crate::rt::{mpsc, oneshot};
use cid::Cid;
use iroh::endpoint::SendStream;

use crate::message::{
    BranchableSyncRequest, DocSyncRequest, ManageQueryReply, ManageQueryRequest, ManageReply,
    ManageRequest, PushLogBroadcast, PushLogReply, PushLogRequest, PushSEArtifactsRequest,
    QuerySEArtifactsReply, QuerySEArtifactsRequest,
};
use crate::replicator::ReplicatorInfo;
use crate::transport::{MessageId, PeerAddr, PeerId};
use crate::QueryId;

use super::protocol_stream::{ProtocolRecvStream, ProtocolSendStream};
use super::stream_protocols::StreamProtocol;

/// Where the endpoint answers a command.
pub type Reply<T> = oneshot::Sender<crate::error::Result<T>>;

/// Resolves, as `Err(RecvError)`, once the endpoint task has stopped. The
/// endpoint holds the other half, and stops once no transport holds one.
pub type EndpointStopped = futures::future::Shared<oneshot::Receiver<()>>;

/// How an `IrohTransport` reaches its endpoint: the command queue and the
/// endpoint's stop signal.
pub type CommandSender = (mpsc::Sender<IrohCommand>, EndpointStopped);

/// Commands from the transport facade to the background endpoint.
#[non_exhaustive]
pub enum IrohCommand {
    Dial {
        peer_id: PeerId,
        addrs: Vec<PeerAddr>,
        reply: oneshot::Sender<crate::error::Result<()>>,
    },
    Disconnect {
        peer_id: PeerId,
        reply: oneshot::Sender<crate::error::Result<()>>,
    },
    /// Add an endpoint id to the inbound allowlist while the endpoint is
    /// running. A no-op when the endpoint was configured to accept every
    /// peer: nothing is narrowed by adding one more.
    AllowPeer {
        peer_id: PeerId,
        /// Resolved by the caller and applied inside the admission lock, so a
        /// principal that cannot revoke a peer cannot lift a revocation.
        authority: super::endpoint_config::AdmissionAuthority,
        reply: oneshot::Sender<crate::error::Result<()>>,
    },
    /// Remove an endpoint id from the inbound allowlist while the endpoint is
    /// running, and hang up any connection it currently holds. An error when
    /// the endpoint was configured to accept every peer: there is no
    /// explicit set to narrow, so denying one id would not cut it off.
    DenyPeer {
        peer_id: PeerId,
        reply: oneshot::Sender<crate::error::Result<()>>,
    },
    /// Whether `peer_id` is currently barred.
    ///
    /// A read, exposed because a caller that creates durable state for a peer
    /// (registering a replicator, say) has to be able to find out that the
    /// peer was revoked while it was working, and undo what it wrote. Without
    /// it such a caller can only check BEFORE it starts, which is the wrong
    /// end of the race.
    IsPeerRevoked {
        peer_id: PeerId,
        reply: oneshot::Sender<crate::error::Result<bool>>,
    },
    Listen {
        addr: PeerAddr,
        reply: oneshot::Sender<crate::error::Result<()>>,
    },
    ConnectedPeers {
        reply: oneshot::Sender<crate::error::Result<Vec<PeerId>>>,
    },
    /// Resolves once `peer_id` holds a connection; abandoned when the reply
    /// receiver drops.
    WaitConnected {
        peer_id: PeerId,
        reply: oneshot::Sender<crate::error::Result<()>>,
    },
    InboundBudget {
        reply: oneshot::Sender<crate::error::Result<Vec<crate::transport::InboundClassSnapshot>>>,
    },
    FetchStats {
        reply: oneshot::Sender<crate::error::Result<Vec<crate::transport::PeerFetchStats>>>,
    },
    PeerConnection {
        peer_id: PeerId,
        reply: oneshot::Sender<crate::error::Result<Option<crate::transport::PeerConnectionInfo>>>,
    },
    ListenAddresses {
        reply: oneshot::Sender<crate::error::Result<Vec<PeerAddr>>>,
    },
    PeerAddresses {
        reply: oneshot::Sender<crate::error::Result<Vec<String>>>,
    },
    NetworkChange {
        reply: oneshot::Sender<crate::error::Result<()>>,
    },
    ResolvePeerIdentity {
        peer_id: PeerId,
        request: crate::message::IdentityRequest,
        reply: oneshot::Sender<crate::error::Result<crate::message::IdentityResponse>>,
    },

    /// What this node advertises in its service record.
    SetServiceProfile {
        profile: super::records::ServiceProfile,
        reply: oneshot::Sender<crate::error::Result<()>>,
    },

    /// The live service record we hold for a peer, or our own.
    ServiceRecord {
        peer_id: PeerId,
        reply: Reply<Option<super::records::ServiceRecord>>,
    },

    /// Nodes whose service record holds a collection, best first.
    CollectionProviders {
        collection_id: String,
        reply: oneshot::Sender<crate::error::Result<Vec<iroh::EndpointId>>>,
    },

    /// Nodes whose service record offers to be a replicator.
    ReplicatorOffers {
        collection_id: Option<String>,
        reply: oneshot::Sender<crate::error::Result<Vec<iroh::EndpointId>>>,
    },

    // PubSub
    Subscribe {
        topic: crate::topics::DefraTopic,
        reply: oneshot::Sender<crate::error::Result<bool>>,
    },
    Unsubscribe {
        topic: crate::topics::DefraTopic,
        reply: oneshot::Sender<crate::error::Result<bool>>,
    },
    Publish {
        topic: crate::topics::DefraTopic,
        msg: PushLogBroadcast,
        reply: oneshot::Sender<crate::error::Result<MessageId>>,
    },
    TopicPeers {
        topic: crate::topics::DefraTopic,
        reply: oneshot::Sender<crate::error::Result<Vec<PeerId>>>,
    },
    /// Publish raw bytes on a gossip topic (no PushLogBroadcast encoding).
    /// Used by the KMS pubsub transport. `topic` is the raw topic string.
    PublishRaw {
        topic: String,
        data: Vec<u8>,
        reply: oneshot::Sender<crate::error::Result<MessageId>>,
    },
    /// Mark a topic as raw-routed: inbound gossip on it is delivered as
    /// `TransportEvent::GossipRawMessage` instead of decoded as PushLogBroadcast.
    RegisterRawTopic {
        topic: String,
        reply: oneshot::Sender<crate::error::Result<()>>,
    },
    /// Join the gossip mesh for a raw string topic (e.g. the KMS
    /// `encryption/<peer>/_response` sub-topic) AND mark it raw-routed, so
    /// inbound messages are actually received and surfaced as
    /// `TransportEvent::GossipRawMessage`. Unlike `RegisterRawTopic` (which only
    /// classifies routing), this spawns a gossip reader — without it a topic is
    /// classified but never subscribed, so replies never arrive (#976).
    SubscribeRaw {
        topic: String,
        reply: oneshot::Sender<crate::error::Result<bool>>,
    },

    // Messaging
    /// Open a stream for an embedder's protocol, dialling the peer if no
    /// connection is open, and write its request.
    OpenStream {
        peer_id: PeerId,
        addrs: Vec<PeerAddr>,
        protocol: StreamProtocol,
        request: Vec<u8>,
        reply: Reply<(ProtocolSendStream, ProtocolRecvStream)>,
    },
    /// Write an encoded reply on its request's stream and finish it.
    ReplyOnStream {
        send_stream: SendStream,
        payload: Vec<u8>,
        reply: oneshot::Sender<crate::error::Result<()>>,
    },
    SendTwoStreamRequest {
        peer_id: PeerId,
        request: PushLogRequest,
        reply: oneshot::Sender<crate::error::Result<PushLogReply>>,
    },
    SendDocSyncRequest {
        peer_id: PeerId,
        request: DocSyncRequest,
        reply: oneshot::Sender<crate::error::Result<()>>,
    },
    SendBranchableSyncRequest {
        peer_id: PeerId,
        request: BranchableSyncRequest,
        reply: oneshot::Sender<crate::error::Result<()>>,
    },
    SendCarRequest {
        peer_id: PeerId,
        root_cid: Cid,
        reply: oneshot::Sender<crate::error::Result<()>>,
    },
    SendSEArtifacts {
        peer_id: PeerId,
        request: PushSEArtifactsRequest,
        reply: oneshot::Sender<crate::error::Result<()>>,
    },
    SendSEQueryRequest {
        peer_id: PeerId,
        request: QuerySEArtifactsRequest,
        reply: oneshot::Sender<crate::error::Result<()>>,
    },
    SendSEQueryResponse {
        peer_id: PeerId,
        reply_msg: QuerySEArtifactsReply,
        reply: oneshot::Sender<crate::error::Result<()>>,
    },
    SendManageRequest {
        peer_id: PeerId,
        request: ManageRequest,
        reply: oneshot::Sender<crate::error::Result<()>>,
    },
    SendManageResponse {
        peer_id: PeerId,
        reply_msg: ManageReply,
        reply: oneshot::Sender<crate::error::Result<()>>,
    },
    SendManageQueryRequest {
        peer_id: PeerId,
        request: ManageQueryRequest,
        reply: oneshot::Sender<crate::error::Result<()>>,
    },
    SendManageQueryResponse {
        peer_id: PeerId,
        reply_msg: ManageQueryReply,
        reply: oneshot::Sender<crate::error::Result<()>>,
    },

    // Block sync
    SyncBlocks {
        root: Cid,
        providers: Vec<PeerId>,
        missing: Vec<Cid>,
        /// Links below each missing CID to walk; `None` is the whole closure.
        max_depth: Option<u32>,
        /// Merged blocks held here whose closures the provider leaves out.
        haves: Vec<Cid>,
        reply: oneshot::Sender<crate::error::Result<QueryId>>,
    },
    CancelSync {
        query_id: QueryId,
        reply: oneshot::Sender<crate::error::Result<bool>>,
    },

    // Replicators
    CreateReplicator {
        peer_id: PeerId,
        info: ReplicatorInfo,
        reply: oneshot::Sender<crate::error::Result<()>>,
    },
    SetReplicatorInfoAt {
        peer_id: PeerId,
        info: Option<ReplicatorInfo>,
        generation: u64,
        reply: oneshot::Sender<crate::error::Result<bool>>,
    },
    DeleteReplicator {
        peer_id: PeerId,
        reply: oneshot::Sender<crate::error::Result<()>>,
    },
    ListReplicators {
        reply: oneshot::Sender<crate::error::Result<Vec<ReplicatorInfo>>>,
    },
    GetReplicator {
        peer_id: PeerId,
        reply: oneshot::Sender<crate::error::Result<Option<ReplicatorInfo>>>,
    },
    RemoveReplicatorCollections {
        peer_id: PeerId,
        collections: Vec<String>,
        reply: oneshot::Sender<crate::error::Result<bool>>,
    },

    // Lifecycle
    Shutdown {
        reply: oneshot::Sender<crate::error::Result<()>>,
    },
}
