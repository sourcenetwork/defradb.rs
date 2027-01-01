//! Transport-agnostic types and trait for P2P networking.
//!
//! This module defines the `P2PTransport` trait that abstracts the sync engine
//! from the concrete transport (pinc), so tests can drive it with a mock.

use std::fmt;
use std::time::Duration;

use async_trait::async_trait;
use cid::Cid;

pub use crate::dyn_transport::{DynResponseToken, DynTransport};
use crate::error::Result;
use crate::message::{
    BranchableSyncReply, BranchableSyncRequest, CarFetchRequest, DocSyncReply, DocSyncRequest,
    HeldCids, ManageQueryReply, ManageQueryRequest, ManageReply, ManageRequest, PushLogBroadcast,
    PushLogReply, PushLogRequest, PushSEArtifactsRequest, QuerySEArtifactsReply,
    QuerySEArtifactsRequest,
};
use crate::replicator::ReplicatorInfo;
use crate::topics::DefraTopic;
use crate::QueryId;

/// Every reply goes on its request's stream, which every request carries; a
/// reply without one has nowhere to go.
pub fn no_reply_stream(kind: &str) -> crate::error::Error {
    crate::error::Error::Transport(format!(
        "a pinc {kind} reply goes on its request's stream, and this one has none"
    ))
}

/// Transport-agnostic peer identifier.
///
/// Wraps a string representation of a peer ID, allowing conversion from
/// any transport's peer ID text.
#[derive(Debug, Clone, Hash, PartialEq, Eq)]
pub struct PeerId(String);

impl PeerId {
    pub fn new(id: String) -> Self {
        Self(id)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PeerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The canonical spelling of a pinc node id, or the input unchanged when it is
/// not a pinc id.
///
/// Mirrors `defra_pinc::canonical_peer_id` without creating a dependency cycle:
/// trim whitespace, lower-case an uppercase spelling, and accept only the two
/// canonical pinc node forms (64 hex digits, or a known non-Ed25519 algorithm
/// tag, a dot and 64 hex digits). Arbitrary transport peer ids stay as given.
pub(crate) fn canonical_peer_id(peer_id: &str) -> std::borrow::Cow<'_, str> {
    let trimmed = peer_id.trim();
    let lowercase;
    let candidate = if trimmed.bytes().any(|byte| byte.is_ascii_uppercase()) {
        lowercase = trimmed.to_ascii_lowercase();
        lowercase.as_str()
    } else {
        trimmed
    };
    if !is_canonical_pinc_id(candidate) {
        return std::borrow::Cow::Borrowed(peer_id);
    }
    if candidate == peer_id {
        std::borrow::Cow::Borrowed(peer_id)
    } else {
        std::borrow::Cow::Owned(candidate.to_owned())
    }
}

fn is_canonical_pinc_id(text: &str) -> bool {
    let hex = match text.split_once('.') {
        Some((tag, rest)) => {
            if !matches!(tag, "02" | "03" | "04") {
                return false;
            }
            rest
        }
        None => text,
    };
    hex.len() == 64
        && hex
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// Transport-agnostic peer address.
#[derive(Debug, Clone, Hash, PartialEq, Eq)]
pub struct PeerAddr(String);

impl PeerAddr {
    pub fn new(addr: String) -> Self {
        Self(addr)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PeerAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Transport-agnostic message identifier.
#[derive(Debug, Clone, Hash, PartialEq, Eq)]
pub struct MessageId(String);

impl MessageId {
    pub fn new(id: String) -> Self {
        Self(id)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for MessageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Why a block fetch query ended without usable blocks. Diagnostics only.
///
/// Ordered so that, across providers, the cause an operator acts on first is
/// the greatest: a query is `Refused` only when every provider refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FetchFailureCause {
    /// An empty response: the provider's capacity, rate-limit or access refusal.
    Refused,
    /// The provider answered, but with none of the requested blocks.
    NoBlocks,
    /// The requested history is covered by locally verified checkpoint evidence.
    CheckpointRequired { missing: Cid, cut: Cid },
    /// A connect, stream or read error, or a failure the transport did not
    /// classify.
    Error,
    /// No answer within the transport's response deadline.
    TimedOut,
}

/// Events from the transport layer, consumed by the sync coordinator.
///
/// Every transport reports these transport-agnostic types.
#[derive(Debug)]
#[non_exhaustive]
pub enum TransportEvent<ResponseToken = DynResponseToken> {
    PeerConnected(PeerId),
    PeerDisconnected(PeerId),
    /// A local link to the peer proved its identity: the peer is near, with
    /// no network needed between the two.
    PeerLinkUp(PeerId),
    /// The last local link to the peer closed.
    PeerLinkDown(PeerId),
    PushLogRequest {
        peer_id: PeerId,
        request: PushLogRequest,
        token: ResponseToken,
    },
    GossipMessage {
        propagation_source: PeerId,
        message_id: MessageId,
        topic: String,
        message: PushLogBroadcast,
    },
    /// Raw topic message on a topic registered as `pubsub_rpc`-owned
    /// (#828). The payload is an opaque CBOR-encoded DocSync/Branchable
    /// request or an `InternalResponse` envelope; the coordinator feeds
    /// it into a `pubsub_rpc::TopicHandler` for decoding.
    GossipRawMessage {
        /// The neighbour that handed the message to us.
        propagation_source: PeerId,
        /// The peer that published the message. A relayed request names its
        /// publisher here, not the relay, and its reply goes to the publisher.
        source: PeerId,
        message_id: MessageId,
        topic: String,
        data: Vec<u8>,
    },
    PeerSubscribed {
        peer_id: PeerId,
        topic: String,
    },
    PeerUnsubscribed {
        peer_id: PeerId,
        topic: String,
    },
    /// A hub says messages of `topic` may not have reached this node.
    TopicMissed {
        topic: String,
        hub: PeerId,
    },
    /// pinc: a peer list `peer_id` sent was read, and every discovery dial
    /// it scheduled has landed, failed or been skipped. A test waits on it
    /// instead of a window long enough for the dials.
    PeersLearned {
        peer_id: PeerId,
    },
    BlockSyncProgress {
        query_id: QueryId,
        missing_count: usize,
    },
    BlockSyncComplete {
        query_id: QueryId,
        success: bool,
        /// Why a failed query failed; `None` on success.
        cause: Option<FetchFailureCause>,
        error: Option<String>,
        /// Every provider shed the request with a busy reply.
        provider_busy: bool,
    },
    BlockSyncBlockReceived {
        query_id: QueryId,
        cid: Cid,
        data: Vec<u8>,
    },
    TwoStreamRequest {
        peer_id: PeerId,
        request: PushLogRequest,
        token: Option<ResponseToken>,
        is_explicit_replicator: bool,
        explicit_replay_authorization: Option<crate::ExplicitReplayAuthorization>,
    },
    DocSyncRequest {
        peer_id: PeerId,
        request: DocSyncRequest,
        token: Option<ResponseToken>,
    },
    DocSyncReply {
        peer_id: PeerId,
        reply: DocSyncReply,
    },
    BranchableSyncRequest {
        peer_id: PeerId,
        request: BranchableSyncRequest,
        token: Option<ResponseToken>,
    },
    BranchableSyncReply {
        peer_id: PeerId,
        reply: BranchableSyncReply,
    },
    CarFetchRequest {
        peer_id: PeerId,
        request: CarFetchRequest,
        token: Option<ResponseToken>,
    },
    CarFetchResponse {
        /// Query correlation for transport-owned selective CAR recovery.
        /// Direct and legacy rooted CAR responses have no query ID.
        query_id: Option<QueryId>,
        peer_id: PeerId,
        root_cid: Cid,
        /// Exact wants copied from the local request, never its reply.
        requested_cids: Vec<Cid>,
        car_data: Vec<u8>,
        /// Checkpoint-only replies wait for validation before transport completion.
        checkpoint_accepted: Option<crate::rt::oneshot::Sender<bool>>,
    },
    SEArtifactsReceived {
        peer_id: PeerId,
        data: Vec<u8>,
    },
    SEQueryRequest {
        peer_id: PeerId,
        request: QuerySEArtifactsRequest,
        /// The request's stream, when the reply goes back on it.
        token: Option<ResponseToken>,
    },
    SEQueryReply {
        peer_id: PeerId,
        reply: QuerySEArtifactsReply,
    },
    ManageRequest {
        peer_id: PeerId,
        request: ManageRequest,
        /// The request's stream, when the reply goes back on it.
        token: Option<ResponseToken>,
    },
    ManageReply {
        peer_id: PeerId,
        reply: ManageReply,
    },
    ManageQueryRequest {
        peer_id: PeerId,
        request: ManageQueryRequest,
        /// The request's stream, when the reply goes back on it.
        token: Option<ResponseToken>,
    },
    ManageQueryReply {
        peer_id: PeerId,
        reply: ManageQueryReply,
    },
    Listening(PeerAddr),
}

impl<ResponseToken> TransportEvent<ResponseToken> {
    /// Stable operation label for transport-event diagnostics.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::PeerConnected(_) => "peer_connected",
            Self::PeerDisconnected(_) => "peer_disconnected",
            Self::PeerLinkUp(_) => "peer_link_up",
            Self::PeerLinkDown(_) => "peer_link_down",
            Self::PushLogRequest { .. } => "pushlog_request",
            Self::GossipMessage { .. } => "gossip_message",
            Self::GossipRawMessage { .. } => "gossip_raw_message",
            Self::PeerSubscribed { .. } => "peer_subscribed",
            Self::PeerUnsubscribed { .. } => "peer_unsubscribed",
            Self::TopicMissed { .. } => "topic_missed",
            Self::PeersLearned { .. } => "peers_learned",
            Self::BlockSyncProgress { .. } => "block_sync_progress",
            Self::BlockSyncComplete { .. } => "block_sync_complete",
            Self::BlockSyncBlockReceived { .. } => "block_sync_block_received",
            Self::TwoStreamRequest { .. } => "two_stream_request",
            Self::DocSyncRequest { .. } => "doc_sync_request",
            Self::DocSyncReply { .. } => "doc_sync_reply",
            Self::BranchableSyncRequest { .. } => "branchable_sync_request",
            Self::BranchableSyncReply { .. } => "branchable_sync_reply",
            Self::CarFetchRequest { .. } => "car_fetch_request",
            Self::CarFetchResponse { .. } => "car_fetch_response",
            Self::SEArtifactsReceived { .. } => "se_artifacts_received",
            Self::SEQueryRequest { .. } => "se_query_request",
            Self::SEQueryReply { .. } => "se_query_reply",
            Self::ManageRequest { .. } => "manage_request",
            Self::ManageReply { .. } => "manage_reply",
            Self::ManageQueryRequest { .. } => "manage_query_request",
            Self::ManageQueryReply { .. } => "manage_query_reply",
            Self::Listening(_) => "listening",
        }
    }

    /// Assign every transport event to the shared bounded scheduler. The match
    /// has no wildcard, so a new variant fails to compile until its class is
    /// chosen here.
    pub fn dispatch_class(&self) -> crate::sync::DispatchClass {
        use crate::sync::DispatchClass;
        match self {
            Self::CarFetchRequest { .. } => DispatchClass::Recovery,

            Self::PushLogRequest { .. }
            | Self::GossipMessage { .. }
            | Self::GossipRawMessage { .. }
            | Self::TwoStreamRequest { .. }
            | Self::DocSyncRequest { .. }
            | Self::BranchableSyncRequest { .. }
            | Self::SEArtifactsReceived { .. }
            | Self::SEQueryRequest { .. }
            | Self::ManageRequest { .. }
            | Self::ManageQueryRequest { .. } => DispatchClass::Admission,

            Self::PeerConnected(_)
            | Self::PeerDisconnected(_)
            | Self::PeerLinkUp(_)
            | Self::PeerLinkDown(_)
            | Self::BlockSyncProgress { .. }
            | Self::BlockSyncComplete { .. }
            | Self::BlockSyncBlockReceived { .. }
            | Self::DocSyncReply { .. }
            | Self::BranchableSyncReply { .. }
            | Self::CarFetchResponse { .. }
            | Self::SEQueryReply { .. }
            | Self::ManageReply { .. }
            | Self::ManageQueryReply { .. }
            | Self::TopicMissed { .. }
            | Self::PeersLearned { .. } => DispatchClass::Completion,

            Self::PeerSubscribed { .. } | Self::PeerUnsubscribed { .. } | Self::Listening(_) => {
                DispatchClass::Inline
            }
        }
    }
}

/// Point-in-time inbound byte budget use for one class.
#[derive(Debug, Clone, Copy, serde::Serialize)]
pub struct InboundClassSnapshot {
    pub class: &'static str,
    pub capacity_bytes: usize,
    pub held_bytes: usize,
    pub held_bytes_high_water: usize,
    /// Streams reset because no room was free before the deadline.
    pub busy_resets: u64,
    /// Streams reset because their message exceeded the tag's limit.
    pub oversized_resets: u64,
}

/// What a transport's disconnect gate holds (#3510): the peers a
/// `DisconnectPeers` keeps away on each side.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct DisconnectGateSnapshot {
    /// Peers this node disconnected and refuses.
    pub blocked: usize,
    /// Peers that disconnected this node, which it does not dial.
    pub quiet: usize,
    /// How many peers each set keeps.
    pub capacity: usize,
    /// Blocked peers a full set forgot.
    pub blocked_evicted_total: u64,
    /// Quiet peers a full set forgot.
    pub quiet_evicted_total: u64,
}

/// Point-in-time measurements of the CAR fetches we made to one peer.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct PeerFetchStats {
    pub peer: String,
    pub fetches: u64,
    pub bytes: u64,
    /// Rolling rate from the first to the last byte of a response.
    pub delivery_rate_bytes_per_sec: u64,
    /// Lowest round-trip time seen on the connection.
    pub min_rtt_micros: Option<u64>,
    /// Rolling shares of fetches that succeeded, timed out, came back
    /// partial or were shed busy, in parts per million.
    pub success_ppm: u64,
    pub timeout_ppm: u64,
    pub partial_ppm: u64,
    pub busy_ppm: u64,
    pub in_flight: u64,
    /// Response bytes received so far by fetches still in flight.
    pub in_flight_bytes: u64,
    /// Time-decayed estimates, half-life `PROVIDER_HALF_LIFE`; `None` until a
    /// fetch has finished. Exported only: ranking still reads the ratios above.
    #[serde(flatten)]
    pub estimates: crate::sync::arbitration::ProviderEstimateExport,
}

/// The live connection to one peer, as far as the transport can see it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct PeerConnectionInfo {
    /// `direct`, `relay` or `link`: how the selected connection reaches the
    /// peer. A session a hub relays reads `relay` until a direct path takes
    /// over. A local link has no address to show.
    pub path: &'static str,
    /// The peer's address on the selected connection; none on a relayed
    /// path, which has no address of the peer's own.
    pub remote_address: Option<String>,
    pub open_connections: u32,
    /// Round-trip time on the selected path.
    pub rtt_micros: Option<u64>,
    /// Bytes sent and received over every open connection.
    pub bytes_sent: Option<u64>,
    pub bytes_received: Option<u64>,
    /// Whether this node opened the connection, rather than the peer.
    pub dialed_by_us: Option<bool>,
    /// How long the oldest open connection has been up.
    pub connected_for_secs: Option<u64>,
}

/// Trait abstracting the P2P transport layer.
///
/// The sync coordinator erases transports behind [`DynTransport`], allowing
/// different transport implementations (pinc, test mocks) without modifying
/// coordinator logic.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait P2PTransport: Clone + Send + Sync + 'static {
    type ResponseToken: Send + 'static;

    /// Whether a successful block-sync completion means all reply blocks are stored.
    fn block_sync_success_is_durable(&self) -> bool {
        false
    }

    // ---- Identity ----

    fn local_peer_id(&self) -> &PeerId;

    fn local_public_key_proto(&self) -> &[u8];

    fn sign(&self, data: &[u8]) -> Result<Vec<u8>>;

    // ---- Connection ----

    async fn dial(&self, peer_id: &PeerId, addrs: Vec<PeerAddr>) -> Result<()>;

    /// Disconnect from a peer, hanging up any live connection.
    ///
    /// Disconnect-only: this hangs up the current connection but does not
    /// prevent the peer from reconnecting (no persistent allow/deny list).
    /// Idempotent: disconnecting an already-absent peer returns `Ok(())`.
    async fn disconnect(&self, peer_id: &PeerId) -> Result<()>;

    /// Parse a peer address string into a transport-agnostic peer id and dial
    /// hints. The accepted string format is the transport's (pinc:
    /// `<peer id>@<ip>:<port>`), which is why this lives on the transport
    /// rather than as a free function. Used by callers that need to dial a
    /// peer given only its shareable address string (e.g. the outbound
    /// management requester).
    ///
    /// The default implementation returns an error; concrete transports
    /// override it.
    fn parse_dial_addr(&self, _addr: &str) -> Result<(PeerId, Vec<PeerAddr>)> {
        Err(crate::error::Error::Transport(
            "parse_dial_addr is not supported on this transport".to_string(),
        ))
    }

    async fn connected_peers(&self) -> Result<Vec<PeerId>>;

    /// Inbound byte budget use per class, for transports that admit message
    /// bodies against one.
    async fn inbound_budget(&self) -> Result<Vec<InboundClassSnapshot>> {
        Ok(Vec::new())
    }

    /// The disconnect gate's occupancy, for transports that keep one.
    async fn disconnect_gate(&self) -> Result<Option<DisconnectGateSnapshot>> {
        Ok(None)
    }

    /// Per-peer measurements of our CAR fetches, for transports that keep them.
    async fn fetch_stats(&self) -> Result<Vec<PeerFetchStats>> {
        Ok(Vec::new())
    }

    /// The live connection to a peer, or `None` when not connected or the
    /// transport cannot report it.
    async fn peer_connection(&self, _peer_id: &PeerId) -> Result<Option<PeerConnectionInfo>> {
        Ok(None)
    }

    async fn listen_addresses(&self) -> Result<Vec<PeerAddr>>;

    async fn poll_until_connected(&self, peer_id: &PeerId, timeout: Duration) -> Result<()>;

    async fn peer_addresses(&self) -> Result<Vec<String>>;

    // ---- PubSub ----

    async fn subscribe(&self, topic: DefraTopic) -> Result<bool>;

    async fn unsubscribe(&self, topic: DefraTopic) -> Result<bool>;

    async fn publish(&self, topic: DefraTopic, msg: PushLogBroadcast) -> Result<MessageId>;

    /// Publish raw pre-encoded bytes on `topic`. Used by the pubsub_rpc layer
    /// (#828) for DocSync/BranchableSync requests and for
    /// `<base>/<peer>/_response` reply envelopes, whose payloads are not
    /// `PushLogBroadcast`-shaped and whose topic names are not
    /// [`DefraTopic`] variants.
    ///
    /// Default implementation returns `Error::Transport("not supported")`,
    /// which mocks without raw topics rely on; pinc overrides it.
    async fn publish_raw(&self, _topic: String, _data: Vec<u8>) -> Result<MessageId> {
        Err(crate::error::Error::Transport(
            "publish_raw is not supported on this transport".to_string(),
        ))
    }

    /// The largest payload [`P2PTransport::publish_raw`] carries, or `None`
    /// when this transport sets no limit of its own.
    fn max_raw_publish(&self) -> Option<usize> {
        None
    }

    /// Subscribe to an arbitrary topic string without the [`DefraTopic`]
    /// wrapper. Used for dynamic pubsub_rpc response sub-topics.
    ///
    /// Default implementation returns `Error::Transport("not supported")`.
    async fn subscribe_raw(&self, _topic: String) -> Result<bool> {
        Err(crate::error::Error::Transport(
            "subscribe_raw is not supported on this transport".to_string(),
        ))
    }

    /// Register `topic` as owned by the pubsub_rpc layer. Future inbound
    /// messages on `topic` (or any sub-topic matching
    /// `<topic>/<peer>/_response`) arrive as
    /// [`TransportEvent::GossipRawMessage`] rather than being decoded as
    /// PushLog broadcasts. Idempotent.
    ///
    /// Default implementation is a no-op so callers can register
    /// unconditionally on transports without raw topics.
    async fn register_pubsub_rpc_topic(&self, _topic: String) -> Result<()> {
        Ok(())
    }

    /// Get all peers known to be on a topic.
    async fn topic_peers(&self, topic: DefraTopic) -> Result<Vec<PeerId>>;

    // ---- Messaging ----

    async fn send_pushlog_response(
        &self,
        token: Self::ResponseToken,
        reply: PushLogReply,
    ) -> Result<()>;

    async fn send_two_stream_request(
        &self,
        peer_id: &PeerId,
        req: PushLogRequest,
    ) -> Result<PushLogReply>;

    async fn send_doc_sync_request(&self, peer_id: &PeerId, req: DocSyncRequest) -> Result<()>;

    async fn send_branchable_sync_request(
        &self,
        peer_id: &PeerId,
        req: BranchableSyncRequest,
    ) -> Result<()>;

    async fn send_car_response_token(
        &self,
        token: Self::ResponseToken,
        car_data: Vec<u8>,
    ) -> Result<()>;

    async fn send_doc_sync_response_token(
        &self,
        token: Self::ResponseToken,
        reply: DocSyncReply,
    ) -> Result<()>;

    async fn send_branchable_sync_response_token(
        &self,
        token: Self::ResponseToken,
        reply: BranchableSyncReply,
    ) -> Result<()>;

    async fn send_se_artifacts(&self, peer_id: &PeerId, req: PushSEArtifactsRequest) -> Result<()>;

    async fn send_se_query_request(
        &self,
        _peer_id: &PeerId,
        _req: QuerySEArtifactsRequest,
    ) -> Result<()> {
        Err(crate::error::Error::Transport(
            "send_se_query_request is not supported on this transport".to_string(),
        ))
    }

    /// Replies on the request's stream when its event carried one, otherwise
    /// on a stream of its own.
    async fn send_se_query_response(
        &self,
        _peer_id: &PeerId,
        _token: Option<Self::ResponseToken>,
        _reply: QuerySEArtifactsReply,
    ) -> Result<()> {
        Err(crate::error::Error::Transport(
            "send_se_query_response is not supported on this transport".to_string(),
        ))
    }

    async fn send_manage_request(&self, _peer_id: &PeerId, _req: ManageRequest) -> Result<()> {
        Err(crate::error::Error::Transport(
            "send_manage_request is not supported on this transport".to_string(),
        ))
    }

    /// Replies on the request's stream when its event carried one, otherwise
    /// on a stream of its own.
    async fn send_manage_response(
        &self,
        _peer_id: &PeerId,
        _token: Option<Self::ResponseToken>,
        _reply: ManageReply,
    ) -> Result<()> {
        Err(crate::error::Error::Transport(
            "send_manage_response is not supported on this transport".to_string(),
        ))
    }

    async fn send_manage_query_request(
        &self,
        _peer_id: &PeerId,
        _req: ManageQueryRequest,
    ) -> Result<()> {
        Err(crate::error::Error::Transport(
            "send_manage_query_request is not supported on this transport".to_string(),
        ))
    }

    /// Replies on the request's stream when its event carried one, otherwise
    /// on a stream of its own.
    async fn send_manage_query_response(
        &self,
        _peer_id: &PeerId,
        _token: Option<Self::ResponseToken>,
        _reply: ManageQueryReply,
    ) -> Result<()> {
        Err(crate::error::Error::Transport(
            "send_manage_query_response is not supported on this transport".to_string(),
        ))
    }

    // ---- Block sync ----

    async fn sync_blocks(
        &self,
        root: Cid,
        providers: Vec<PeerId>,
        missing: Vec<Cid>,
    ) -> Result<QueryId>;

    /// [`sync_blocks`](Self::sync_blocks) with descendant closures cut
    /// `max_depth` links below each missing CID, leaving out the closures of
    /// `held.haves` (blocks held here with their closures) where the provider
    /// holds one of them, and never sending `held.present` (blocks held here
    /// without their closures). Exact-CID transports keep the default.
    async fn sync_blocks_within(
        &self,
        root: Cid,
        providers: Vec<PeerId>,
        missing: Vec<Cid>,
        _max_depth: u32,
        _held: HeldCids,
    ) -> Result<QueryId> {
        self.sync_blocks(root, providers, missing).await
    }

    async fn cancel_sync(&self, query_id: QueryId) -> Result<bool>;

    // ---- Replicators ----

    async fn create_replicator(&self, peer_id: &PeerId, collections: Vec<String>) -> Result<()>;

    async fn create_replicator_info(&self, peer_id: &PeerId, info: ReplicatorInfo) -> Result<()> {
        self.create_replicator(peer_id, info.collections).await
    }

    /// Apply an exact replicator snapshot committed at `generation`.
    ///
    /// A transport that keeps a live registry overrides this to ignore a
    /// snapshot older than the one it already has for the peer, so disk and
    /// memory follow one commit order. The default is unsupported: applying the
    /// snapshot through [`create_replicator_info`](Self::create_replicator_info)
    /// and [`delete_replicator`](Self::delete_replicator) is unfenced, so a
    /// generation 8 add arriving after a generation 9 removal would restore the
    /// peer (and `create_replicator_info` would drop every field but the
    /// collections), yet report success.
    ///
    /// `removal` is `Some` when a removal committed the snapshot, naming every
    /// collection its row keeps on disk. It is given apart from `info`, which
    /// is `None` too when the kept row could not be paired for live use.
    ///
    /// Returns the live record this snapshot displaced, when the transport
    /// keeps one and the snapshot applied. A transport that shares its registry
    /// with the coordinator applies the update first, so this is the only
    /// place the displaced record is seen.
    async fn set_replicator_info_at(
        &self,
        _peer_id: &PeerId,
        _info: Option<ReplicatorInfo>,
        _generation: u64,
        _removal: Option<Vec<String>>,
    ) -> Result<Option<ReplicatorInfo>> {
        Err(crate::error::Error::Transport(
            "this transport has no fenced replicator registry; \
             set_replicator_info_at must be overridden"
                .to_string(),
        ))
    }

    async fn delete_replicator(&self, peer_id: &PeerId) -> Result<()>;

    async fn list_replicators(&self) -> Result<Vec<ReplicatorInfo>>;

    async fn get_replicator(&self, peer_id: &PeerId) -> Result<Option<ReplicatorInfo>>;

    async fn remove_replicator_collections(
        &self,
        peer_id: &PeerId,
        collections: Vec<String>,
    ) -> Result<bool>;

    // ---- Lifecycle ----

    async fn shutdown(&self) -> Result<()>;
}
