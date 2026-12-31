//! Stream protocols an embedder serves on the node's connections beside
//! Defra's own.
//!
//! Registration checks are proved in `proofs/lean/StreamProtocols`; the
//! lifecycle of a served stream is modeled in `proofs/tla/EmbedderStream.tla`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use async_trait::async_trait;
use rapidhash::RapidHashMap;
use regolith::sync::Atom;
use web_time::Instant;

use p2p::transport::PeerId;

use super::inbound_budget::{peer_share_bytes, InboundLease};
use super::protocol_stream::{ProtocolRecvStream, ProtocolSendStream};
use super::services::{Priority, Service};
use super::Result;

/// Every Defra stream tag starts with one of these, so a tag Defra adds later
/// cannot take an embedder's.
pub const RESERVED_TAG_PREFIXES: [&[u8]; 3] =
    [b"/defra-pinc/", b"/defra/rpc/", b"/defra/rpc-stream/"];

/// The longest [`StreamProtocol::deadline`] accepted. A stream served for
/// longer than a day has, for every purpose, no deadline.
pub const MAX_STREAM_DEADLINE: Duration = Duration::from_secs(24 * 60 * 60);

/// The default for [`StreamProtocol::max_streams_per_peer`].
pub const DEFAULT_MAX_STREAMS_PER_PEER: usize = 16;

/// The largest message of the P2P RPC, in bytes.
pub const RPC_MAX_MESSAGE: usize = 16 * 1024 * 1024;

/// A stream protocol of Defra's own that a crate above this one serves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefraProtocol {
    /// Operations of the node API with one answer.
    Rpc,
    /// Operations of the node API that answer with a stream of items.
    RpcStream,
}

impl DefraProtocol {
    /// The most streams all peers together may hold open at once. A per-peer
    /// limit above it could never be reached.
    pub const fn max_streams_in_all(self) -> usize {
        match self {
            Self::Rpc | Self::RpcStream => 1024,
        }
    }

    /// The most streams one peer may hold open at once unless the node's
    /// operator says otherwise.
    pub const fn default_max_streams_per_peer(self) -> usize {
        match self {
            Self::Rpc => 32,
            Self::RpcStream => 16,
        }
    }

    /// The protocol as it is served and opened. An opener's deadline is not
    /// sent.
    pub(super) const fn protocol(self, deadline: Duration) -> StreamProtocol {
        let tag: &[u8] = match self {
            Self::Rpc => b"/defra/rpc/0.1",
            Self::RpcStream => b"/defra/rpc-stream/0.1",
        };
        StreamProtocol::new(tag, Priority::Sync, RPC_MAX_MESSAGE, deadline)
            .with_max_streams_per_peer(self.default_max_streams_per_peer())
    }
}

/// A protocol of Defra's own and what serves it here.
#[derive(Clone)]
pub struct DefraRegistration {
    pub protocol: DefraProtocol,
    /// See [`StreamProtocol::deadline`].
    pub deadline: Duration,
    pub handler: Arc<dyn StreamHandler>,
    /// The most streams one peer may hold open for this protocol: at least
    /// one and at most [`DefraProtocol::max_streams_in_all`].
    pub max_streams_per_peer: usize,
}

impl DefraRegistration {
    /// A registration with the protocol's default limit per peer.
    pub fn new(
        protocol: DefraProtocol,
        deadline: Duration,
        handler: Arc<dyn StreamHandler>,
    ) -> Self {
        Self {
            protocol,
            deadline,
            handler,
            max_streams_per_peer: protocol.default_max_streams_per_peer(),
        }
    }

    /// Sets [`max_streams_per_peer`](Self::max_streams_per_peer).
    pub fn with_max_streams_per_peer(mut self, max_streams_per_peer: usize) -> Self {
        self.max_streams_per_peer = max_streams_per_peer;
        self
    }
}

/// The most peer-opened streams one connection may have open at once,
/// Defra's own included. The endpoint applies this as its pinc session stream
/// limit. It is per connection, not per peer: an endpoint can hold several
/// connections to one peer, each with this limit.
pub const MAX_STREAMS_PER_CONNECTION: u16 = 100;

/// A protocol an embedder serves on the node's pinc connections.
///
/// The opener writes the tag and one length-prefixed request. The serving
/// node admits the request as it admits Defra's own messages (the inbound
/// allowlist, revocations, the priority's budget and the peer's share of it,
/// the size limit and the body deadlines), and hands the stream to the
/// protocol's [`StreamHandler`]. The request's room in the budget goes with it
/// ([`ProtocolRequest`]) and comes back once the handler releases the request
/// or returns. What follows on the stream is up to the protocol.
///
/// Put a version in the tag (`/myapp/pull/1`): a peer that does not serve a
/// tag stops the stream with [`RESET_UNKNOWN_SERVICE`], so a new version is a
/// new tag served beside the old one. A peer with no room for the request
/// stops it with [`RESET_BUSY`], a request above the peer's limit for the tag
/// with [`RESET_MESSAGE_TOO_LARGE`], a request whose body stops arriving with
/// [`RESET_STALLED`], and a stream cut short is reset with
/// [`RESET_CANCELLED`]. An opener sees each as [`crate::Error::StreamReset`] with
/// that code. A handler that returns before reading to the end stops the
/// stream with [`STOP_HANDLED`]: an opener's finish that meets it holds,
/// while one that meets [`RESET_CANCELLED`] fails, so data a handler cut at
/// its deadline never took does not read as delivered.
///
/// Codes below [`APP_CODE_MIN`] belong to the node: 2 (`RESET_UNKNOWN_SERVICE`),
/// 3 (`RESET_MESSAGE_TOO_LARGE`), 4 (`RESET_BUSY`), 5 (`RESET_STALLED`), 7
/// (`RESET_CANCELLED` and dropped replies) and 8 (`STOP_HANDLED`). A handler
/// ends a half of its stream with its own code: [`ProtocolSendStream::reset`]
/// the reply, [`ProtocolRecvStream::stop`] the upload. Codes from
/// [`APP_CODE_MIN`] to [`APP_CODE_MAX`] reach the other side unchanged.
/// pinc itself refuses a stream with 66 ([`pinc::BUSY`]) when the session's
/// queue of streams waiting to be accepted is full, so a protocol whose opener
/// must tell the two apart leaves 66 out of its own codes.
///
/// A peer may hold at most [`max_streams_per_peer`](Self::max_streams_per_peer)
/// streams of one protocol open at once; a stream past that is reset with
/// [`RESET_BUSY`] before its handler runs. The node does not budget reply
/// bytes: a protocol bounds its largest reply and, with that stream limit,
/// the reply memory one peer can keep until the deadline.
///
/// [`RESET_UNKNOWN_SERVICE`]: crate::RESET_UNKNOWN_SERVICE
/// [`RESET_BUSY`]: crate::RESET_BUSY
/// [`RESET_MESSAGE_TOO_LARGE`]: crate::RESET_MESSAGE_TOO_LARGE
/// [`RESET_STALLED`]: crate::RESET_STALLED
/// [`RESET_CANCELLED`]: crate::RESET_CANCELLED
/// [`STOP_HANDLED`]: crate::STOP_HANDLED
/// [`APP_CODE_MIN`]: crate::APP_CODE_MIN
/// [`APP_CODE_MAX`]: crate::APP_CODE_MAX
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamProtocol {
    /// Names the protocol in a stream's first frame: 1 to 64 bytes, not
    /// starting with one of [`RESERVED_TAG_PREFIXES`].
    pub tag: &'static [u8],
    /// The inbound budget the request is admitted under, and the priority
    /// the stream is sent at both ways.
    pub priority: Priority,
    /// The largest request accepted, in bytes: at most one peer's share of
    /// the priority's inbound budget.
    pub max_message: usize,
    /// How long the serving node gives its handler for one stream, counted
    /// from the request's admission: more than zero, at most
    /// [`MAX_STREAM_DEADLINE`]. A handler still running then is dropped and
    /// both halves of its stream are reset.
    pub deadline: Duration,
    /// The most streams one peer may hold open for this protocol at once: at
    /// least one. A stream past the limit is reset with
    /// [`RESET_BUSY`](crate::RESET_BUSY) before its handler runs. Defaults to
    /// [`DEFAULT_MAX_STREAMS_PER_PEER`].
    pub max_streams_per_peer: usize,
}

impl StreamProtocol {
    /// A protocol with the default per-peer stream limit.
    pub const fn new(
        tag: &'static [u8],
        priority: Priority,
        max_message: usize,
        deadline: Duration,
    ) -> Self {
        Self {
            tag,
            priority,
            max_message,
            deadline,
            max_streams_per_peer: DEFAULT_MAX_STREAMS_PER_PEER,
        }
    }

    /// Sets [`max_streams_per_peer`](Self::max_streams_per_peer).
    pub const fn with_max_streams_per_peer(mut self, max_streams_per_peer: usize) -> Self {
        self.max_streams_per_peer = max_streams_per_peer;
        self
    }

    /// Refuses a protocol no node could serve as declared.
    pub fn validate(&self) -> Result<()> {
        self.validate_tag()?;
        self.validate_limits()
    }

    fn refuse(&self, reason: String) -> Result<()> {
        let tag = String::from_utf8_lossy(self.tag);
        Err(p2p::Error::InvalidConfig(format!("stream protocol {tag:?} {reason}")).into())
    }

    fn validate_tag(&self) -> Result<()> {
        if self.tag.is_empty() || self.tag.len() > pinc::MAX_TAG {
            return self.refuse(format!(
                "has a tag of {} bytes; a tag is 1 to {} bytes",
                self.tag.len(),
                pinc::MAX_TAG
            ));
        }
        if let Some(prefix) = RESERVED_TAG_PREFIXES
            .iter()
            .find(|prefix| self.tag.starts_with(prefix))
        {
            return self.refuse(format!(
                "is in Defra's reserved {} namespace",
                String::from_utf8_lossy(prefix)
            ));
        }
        Ok(())
    }

    fn validate_limits(&self) -> Result<()> {
        let share = peer_share_bytes(self.priority);
        if self.max_message > share {
            return self.refuse(format!(
                "accepts requests of up to {} bytes, but one peer may hold at most {share} bytes at \
                 {} priority",
                self.max_message,
                self.priority.name()
            ));
        }
        if self.max_streams_per_peer == 0 {
            return self
                .refuse("allows no concurrent streams per peer; the limit is at least 1".into());
        }
        if self.deadline.is_zero() || self.deadline > MAX_STREAM_DEADLINE {
            return self.refuse(format!(
                "has a deadline of {:?}; a deadline is more than zero and at most {:?}",
                self.deadline, MAX_STREAM_DEADLINE
            ));
        }
        Ok(())
    }

    fn service(&self) -> Service {
        Service {
            tag: self.tag,
            priority: self.priority,
            max_message: self.max_message,
        }
    }
}

/// A protocol stream's first message, read and admitted. It holds the
/// request's room in the peer's inbound budget until it is released or the
/// handler returns, so the budget counts these bytes for exactly as long as
/// the handler keeps them: [`release`](Self::release) it before a long wait.
/// Its protocol's per-peer stream slot stays held until the handler returns.
pub struct ProtocolRequest {
    bytes: Vec<u8>,
    _room: Option<InboundLease>,
    _stream: Option<ProtocolStreamLease>,
}

impl ProtocolRequest {
    pub(super) fn new(
        bytes: Vec<u8>,
        room: InboundLease,
        stream: Option<ProtocolStreamLease>,
    ) -> Self {
        Self {
            bytes,
            _room: Some(room),
            _stream: stream,
        }
    }

    /// Takes the request's bytes and gives its room in the budget back. The
    /// request reads as empty afterwards.
    pub fn release(&mut self) -> Vec<u8> {
        self._room = None;
        std::mem::take(&mut self.bytes)
    }
}

impl std::ops::Deref for ProtocolRequest {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.bytes
    }
}

/// A stream a peer opened for a registered [`StreamProtocol`], its request
/// already read and admitted.
#[non_exhaustive]
pub struct InboundStream {
    /// The peer ID of the node serving this stream.
    pub local: PeerId,
    /// The peer that opened the stream, authenticated by its connection.
    pub peer: PeerId,
    /// The stream's first message, holding its room in the budget.
    pub request: ProtocolRequest,
    /// When the node drops the handler and resets the stream.
    pub deadline: Instant,
    /// The send half, for the reply.
    pub send: ProtocolSendStream,
    /// The receive half, past the request.
    pub recv: ProtocolRecvStream,
}

/// Serves the streams peers open for one [`StreamProtocol`].
///
/// Each stream's pumps and deadline race stay on the endpoint's thread, while
/// the handler runs on a task of the edge runtime's pool. They share bounded
/// channels in both directions: a handler that falls behind stops reading its
/// own stream when the receive channel fills, and its writes wait when the
/// send channel fills. The handler borrows the stream rather than owning it,
/// so the request's room in the inbound budget returns when the handler's task
/// ends. At the protocol's deadline, when the peer's connection closes (a
/// revocation with `deny_peer` closes it), or when the endpoint shuts down,
/// the node resets both halves of the stream at once and stops that task at
/// its next `.await`; the room is freed when the task ends. A handler stuck in
/// synchronous code keeps its room until it yields, never its stream. A peer
/// may have at most [`MAX_STREAMS_PER_CONNECTION`] streams open per connection,
/// Defra's own included.
///
/// The node bounds the request side in bytes and the reply side by the
/// protocol's [`max_streams_per_peer`](StreamProtocol::max_streams_per_peer):
/// at most that many streams per peer run a handler at once, and a stream past
/// the limit is reset with [`RESET_BUSY`](crate::RESET_BUSY) before its
/// handler runs. It does not budget reply bytes, so the protocol bounds its
/// largest reply; until the deadline, a peer can keep that limit times the
/// largest reply in the reply pumps.
///
/// Handler futures must be `Send` because they run off the endpoint thread.
/// The edge pool isolates a slow handler from pinc's socket, connections,
/// topics, CAR serving and keepalives; the bounded bridge isolates it from
/// every other stream.
#[async_trait]
pub trait StreamHandler: Send + Sync {
    /// Serves one stream. A send half left unfinished when this returns is
    /// reset; a receive half not read to its end is stopped with
    /// [`STOP_HANDLED`](crate::STOP_HANDLED). The edge records each poll's
    /// synchronous hold time per protocol and warns when one runs too long,
    /// so handlers should still yield at a reasonable cadence.
    async fn handle(&self, stream: &mut InboundStream);
}

/// A protocol and the handler serving it.
pub type StreamRegistration = (StreamProtocol, Arc<dyn StreamHandler>);

pub(super) struct Registered {
    pub(super) protocol: StreamProtocol,
    pub(super) service: Service,
    pub(super) handler: Arc<dyn StreamHandler>,
    streams: ProtocolStreams,
    /// Counts the streams of every peer together; only Defra's own protocols
    /// bound them.
    total: Option<(Arc<StreamCount>, usize)>,
}

impl Registered {
    /// A place for one more stream of `peer`: in the peer's count, then in the
    /// count of all peers. A refused place gives the first one back.
    pub(super) fn acquire_stream(&self, peer: &PeerId) -> Option<ProtocolStreamLease> {
        let peer = self
            .streams
            .count(peer)
            .take(self.protocol.max_streams_per_peer)?;
        let total = match &self.total {
            Some((count, limit)) => Some(Arc::clone(count).take(*limit)?),
            None => None,
        };
        Some(ProtocolStreamLease {
            _peer: peer,
            _total: total,
        })
    }

    /// Whether the protocol is one of [`DefraProtocol`]'s.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn is_defra(&self) -> bool {
        self.total.is_some()
    }
}

#[derive(Default)]
struct ProtocolStreams {
    peers: Atom<RapidHashMap<PeerId, Weak<StreamCount>>>,
}

struct StreamCount {
    active: AtomicUsize,
}

impl StreamCount {
    fn new() -> Self {
        Self {
            active: AtomicUsize::new(0),
        }
    }

    fn take(self: Arc<Self>, limit: usize) -> Option<StreamPlace> {
        self.active
            .try_update(Ordering::AcqRel, Ordering::Acquire, |active| {
                (active < limit).then_some(active + 1)
            })
            .ok()?;
        Some(StreamPlace(self))
    }
}

/// One stream's place in a count, given back when dropped.
struct StreamPlace(Arc<StreamCount>);

impl Drop for StreamPlace {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::AcqRel);
    }
}

/// A stream slot held for one peer and protocol until its handler returns.
pub(super) struct ProtocolStreamLease {
    _peer: StreamPlace,
    _total: Option<StreamPlace>,
}

impl ProtocolStreams {
    fn count(&self, peer: &PeerId) -> Arc<StreamCount> {
        let mut fresh = None;
        loop {
            let current = self.peers.load();
            if let Some(count) = current.get(peer).and_then(Weak::upgrade) {
                return count;
            }
            let count = fresh
                .get_or_insert_with(|| Arc::new(StreamCount::new()))
                .clone();
            let mut next: RapidHashMap<_, _> = current
                .iter()
                .filter(|(_, count)| count.strong_count() > 0)
                .map(|(peer, count)| (peer.clone(), count.clone()))
                .collect();
            next.insert(peer.clone(), Arc::downgrade(&count));
            if self.peers.compare_and_swap(&current, next).is_ok() {
                return count;
            }
        }
    }
}

/// The protocols an endpoint serves besides Defra's own: fixed when the
/// endpoint starts, one entry per tag.
#[derive(Clone, Default)]
pub(super) struct StreamProtocols(Arc<[Registered]>);

fn refuse_a_second(registered: &[Registered], tag: &[u8]) -> Result<()> {
    if registered.iter().any(|r| r.protocol.tag == tag) {
        return Err(p2p::Error::InvalidConfig(format!(
            "stream protocol {:?} is registered twice",
            String::from_utf8_lossy(tag)
        ))
        .into());
    }
    Ok(())
}

impl StreamProtocols {
    /// The embedder's `protocols` beside `defra`, Defra's own. Refuses an
    /// invalid protocol and a tag registered twice.
    pub(super) fn new(
        protocols: Vec<StreamRegistration>,
        defra: Vec<DefraRegistration>,
    ) -> Result<Self> {
        let mut registered: Vec<Registered> = Vec::with_capacity(protocols.len() + defra.len());
        for (protocol, handler) in protocols {
            protocol.validate()?;
            refuse_a_second(&registered, protocol.tag)?;
            registered.push(Registered {
                service: protocol.service(),
                protocol,
                handler,
                streams: ProtocolStreams::default(),
                total: None,
            });
        }
        // No embedder's tag can be one of these: theirs are never reserved.
        for DefraRegistration {
            protocol: defra,
            deadline,
            handler,
            max_streams_per_peer,
        } in defra
        {
            let protocol = defra
                .protocol(deadline)
                .with_max_streams_per_peer(max_streams_per_peer);
            protocol.validate_limits()?;
            let in_all = defra.max_streams_in_all();
            if max_streams_per_peer > in_all {
                protocol.refuse(format!(
                    "allows {max_streams_per_peer} streams per peer, above the {in_all} all peers \
                     together may hold"
                ))?;
            }
            refuse_a_second(&registered, protocol.tag)?;
            registered.push(Registered {
                service: protocol.service(),
                protocol,
                handler,
                streams: ProtocolStreams::default(),
                total: Some((Arc::new(StreamCount::new()), in_all)),
            });
        }
        Ok(Self(registered.into()))
    }

    // ponytail: linear scan, a handful of protocols; a map if embedders register dozens.
    pub(super) fn get(&self, tag: &[u8]) -> Option<&Registered> {
        self.0
            .iter()
            .find(|registered| registered.protocol.tag == tag)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::SERVICES;

    #[cfg(target_arch = "wasm32")]
    use wasm_bindgen_test::wasm_bindgen_test as test;

    struct Nothing;

    #[async_trait]
    impl StreamHandler for Nothing {
        async fn handle(&self, _stream: &mut InboundStream) {}
    }

    fn protocol(tag: &'static [u8]) -> StreamProtocol {
        StreamProtocol::new(tag, Priority::Sync, 1024, Duration::from_secs(1))
    }

    fn register(protocols: &[StreamProtocol]) -> Result<StreamProtocols> {
        StreamProtocols::new(
            protocols
                .iter()
                .map(|p| (*p, Arc::new(Nothing) as Arc<dyn StreamHandler>))
                .collect(),
            Vec::new(),
        )
    }

    #[test]
    #[mantra_macros::req_test("defra.stream_protocols.registration")]
    #[mantra_macros::req_test("defra.net.p2p_rpc.protocol")]
    fn defra_tags_and_the_reserved_prefix_are_refused() {
        for service in SERVICES {
            assert!(protocol(service.tag).validate().is_err());
        }
        assert!(protocol(b"/defra-pinc/new/1").validate().is_err());
        assert!(protocol(b"/defra-pinc").validate().is_ok());
        assert!(protocol(b"/defra/rpcs/1").validate().is_ok());
        for (tag, prefix) in [
            (&b"/defra/rpc/0.1"[..], "/defra/rpc/"),
            (b"/defra/rpc-stream/9", "/defra/rpc-stream/"),
        ] {
            assert_eq!(
                protocol(tag).validate().unwrap_err().to_string(),
                format!(
                    "invalid configuration: stream protocol {:?} is in Defra's reserved {prefix} \
                     namespace",
                    String::from_utf8_lossy(tag)
                )
            );
        }
    }

    fn rpc() -> StreamProtocols {
        StreamProtocols::new(
            Vec::new(),
            vec![DefraRegistration::new(
                DefraProtocol::Rpc,
                Duration::from_secs(1),
                Arc::new(Nothing),
            )],
        )
        .unwrap()
    }

    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.limits")]
    fn calls_are_bounded_per_peer_and_in_all_and_a_place_comes_back() {
        let table = rpc();
        let calls = table.get(b"/defra/rpc/0.1").unwrap();
        let peer = |n: usize| PeerId::new(format!("peer{n}"));
        let mut alone: Vec<_> = (0..32)
            .map(|_| calls.acquire_stream(&peer(0)).unwrap())
            .collect();
        assert!(calls.acquire_stream(&peer(0)).is_none());
        alone.pop();
        alone.push(calls.acquire_stream(&peer(0)).unwrap());
        drop(alone);
        let mut held: Vec<_> = (0..1024)
            .map(|n| calls.acquire_stream(&peer(n / 32)).unwrap())
            .collect();
        assert!(calls.acquire_stream(&peer(0)).is_none());
        // Refused by the total, a stream keeps no place in its peer's count.
        for _ in 0..64 {
            assert!(calls.acquire_stream(&peer(99)).is_none());
        }
        held.truncate(1024 - 32);
        let again: Vec<_> = (0..32)
            .map(|_| calls.acquire_stream(&peer(99)).unwrap())
            .collect();
        assert!(calls.acquire_stream(&peer(99)).is_none());
        drop(again);
        assert!(calls.acquire_stream(&peer(99)).is_some());
    }

    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.limits")]
    fn streams_are_bounded_apart_from_calls() {
        let table = StreamProtocols::new(
            Vec::new(),
            [DefraProtocol::Rpc, DefraProtocol::RpcStream]
                .into_iter()
                .map(|protocol| {
                    DefraRegistration::new(protocol, MAX_STREAM_DEADLINE, Arc::new(Nothing))
                })
                .collect(),
        )
        .unwrap();
        let streams = table.get(b"/defra/rpc-stream/0.1").unwrap();
        assert_eq!(streams.protocol.max_message, RPC_MAX_MESSAGE);
        assert_eq!(streams.protocol.priority, Priority::Sync);
        assert_eq!(streams.protocol.deadline, MAX_STREAM_DEADLINE);
        let calls = table.get(b"/defra/rpc/0.1").unwrap();
        let peer = |n: usize| PeerId::new(format!("peer{n}"));

        let mut held: Vec<_> = (0..1024)
            .map(|n| streams.acquire_stream(&peer(n / 16)).unwrap())
            .collect();
        assert!(streams.acquire_stream(&peer(64)).is_none(), "1024 in all");
        held.pop();
        held.push(streams.acquire_stream(&peer(64)).unwrap());
        assert!(
            calls.acquire_stream(&peer(0)).is_some(),
            "full streams leave the calls their places"
        );
        held.clear();
        let own: Vec<_> = (0..16)
            .map(|_| streams.acquire_stream(&peer(7)).unwrap())
            .collect();
        assert!(streams.acquire_stream(&peer(7)).is_none());
        assert!(
            calls.acquire_stream(&peer(7)).is_some(),
            "calls count apart"
        );
        drop(own);
    }

    fn limited(protocol: DefraProtocol, per_peer: usize) -> Result<StreamProtocols> {
        StreamProtocols::new(
            Vec::new(),
            vec![
                DefraRegistration::new(protocol, MAX_STREAM_DEADLINE, Arc::new(Nothing))
                    .with_max_streams_per_peer(per_peer),
            ],
        )
    }

    /// What an operator sets is what a node enforces, for each protocol, and
    /// the other protocol keeps its own.
    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.limits.settings")]
    fn a_limit_an_operator_sets_is_the_limit_a_peer_meets() {
        for (protocol, tag, set) in [
            (DefraProtocol::Rpc, &b"/defra/rpc/0.1"[..], 3),
            (DefraProtocol::RpcStream, &b"/defra/rpc-stream/0.1"[..], 2),
        ] {
            let table = limited(protocol, set).unwrap();
            let served = table.get(tag).unwrap();
            assert_eq!(served.protocol.max_streams_per_peer, set);
            let peer = PeerId::new("peer".to_owned());
            let held: Vec<_> = (0..set)
                .map(|_| served.acquire_stream(&peer).unwrap())
                .collect();
            assert!(served.acquire_stream(&peer).is_none(), "{protocol:?}");
            drop(held);
            assert!(served.acquire_stream(&peer).is_some());
        }
    }

    /// Zero would serve no peer at all, and a limit above the total could
    /// never be reached: neither starts, and each says what it broke.
    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.limits.settings")]
    fn a_limit_of_zero_or_above_the_total_is_refused_at_start() {
        for protocol in [DefraProtocol::Rpc, DefraProtocol::RpcStream] {
            let in_all = protocol.max_streams_in_all();
            assert!(limited(protocol, in_all).is_ok());
            let zero = limited(protocol, 0).err().expect("zero is refused");
            assert!(zero.to_string().contains("at least 1"), "{zero}");
            let above = limited(protocol, in_all + 1)
                .err()
                .expect("a limit above the total is refused");
            let text = above.to_string();
            assert!(
                text.contains(&format!("allows {} streams per peer", in_all + 1))
                    && text.contains(&format!("above the {in_all} all peers together may hold")),
                "{text}"
            );
        }
    }

    #[test]
    #[mantra_macros::req_test("defra.stream_protocols.registration")]
    fn a_tag_outside_one_to_64_bytes_is_refused() {
        const LONGEST: &[u8; 64] = &[b'a'; 64];
        const TOO_LONG: &[u8; 65] = &[b'a'; 65];
        assert!(protocol(b"").validate().is_err());
        assert!(protocol(b"a").validate().is_ok());
        assert!(protocol(LONGEST).validate().is_ok());
        assert!(protocol(TOO_LONG).validate().is_err());
    }

    #[test]
    #[mantra_macros::req_test("defra.stream_protocols.registration")]
    fn a_limit_above_a_peers_share_is_refused() {
        let share = peer_share_bytes(Priority::Sync);
        let at = StreamProtocol {
            max_message: share,
            ..protocol(b"/test/large/1")
        };
        assert!(at.validate().is_ok());
        let over = StreamProtocol {
            max_message: share + 1,
            ..at
        };
        assert!(over.validate().is_err());
    }

    #[test]
    #[mantra_macros::req_test("defra.stream_protocols.registration")]
    fn a_zero_or_unbounded_deadline_is_refused() {
        let zero = StreamProtocol {
            deadline: Duration::ZERO,
            ..protocol(b"/test/1")
        };
        assert!(zero.validate().is_err());
        let longest = StreamProtocol {
            deadline: MAX_STREAM_DEADLINE,
            ..zero
        };
        assert!(longest.validate().is_ok());
        let over = StreamProtocol {
            deadline: MAX_STREAM_DEADLINE + Duration::from_secs(1),
            ..zero
        };
        assert!(over.validate().is_err());
    }

    #[test]
    #[mantra_macros::req_test("defra.stream_protocols.stream_limit")]
    fn a_zero_stream_limit_is_refused() {
        let zero = StreamProtocol::new(b"/test/1", Priority::Sync, 1024, Duration::from_secs(1))
            .with_max_streams_per_peer(0);
        assert!(zero.validate().is_err());
        let one = zero.with_max_streams_per_peer(1);
        assert!(one.validate().is_ok());
    }

    #[test]
    #[mantra_macros::req_test("defra.stream_protocols.registration")]
    fn a_tag_registered_twice_is_refused_and_each_tag_finds_its_own() {
        assert!(register(&[protocol(b"/a/1"), protocol(b"/a/1")]).is_err());
        let table = register(&[protocol(b"/a/1"), protocol(b"/b/1")]).unwrap();
        assert_eq!(table.get(b"/b/1").unwrap().protocol.tag, b"/b/1");
        assert!(table.get(b"/c/1").is_none());
        assert!(register(&[protocol(b"/a/1"), protocol(b"")]).is_err());
    }
}
