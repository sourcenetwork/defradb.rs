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
use super::services::{self, Priority, Service};
use super::Result;

/// Every Defra stream tag starts with this, so a tag Defra adds later cannot
/// take an embedder's.
pub const RESERVED_TAG_PREFIX: &[u8] = b"/defra-pinc/";

/// The longest [`StreamProtocol::deadline`] accepted. A stream served for
/// longer than a day has, for every purpose, no deadline.
pub const MAX_STREAM_DEADLINE: Duration = Duration::from_secs(24 * 60 * 60);

/// The default for [`StreamProtocol::max_streams_per_peer`].
pub const DEFAULT_MAX_STREAMS_PER_PEER: usize = 16;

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
    /// Names the protocol in a stream's first frame: 1 to 64 bytes. Only
    /// Defra's own pieces tag may start with [`RESERVED_TAG_PREFIX`].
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
    /// Whether an opened stream is cut once the peer has a newer connection.
    /// A peer that was killed and came back never says so on the old one, and
    /// the opener would wait there until the transport gives it up. The opener
    /// sees [`crate::Error::NewerConnection`] and may ask again. Only for a
    /// protocol whose requests are safe to repeat: two peers that dial each
    /// other at once also have two connections. Defaults to `false`.
    pub ends_on_newer_connection: bool,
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
            ends_on_newer_connection: false,
        }
    }

    /// Sets [`max_streams_per_peer`](Self::max_streams_per_peer).
    pub const fn with_max_streams_per_peer(mut self, max_streams_per_peer: usize) -> Self {
        self.max_streams_per_peer = max_streams_per_peer;
        self
    }

    /// Sets [`ends_on_newer_connection`](Self::ends_on_newer_connection).
    pub const fn with_end_on_newer_connection(mut self) -> Self {
        self.ends_on_newer_connection = true;
        self
    }

    /// Refuses a protocol no node could serve as declared.
    pub fn validate(&self) -> Result<()> {
        let tag = String::from_utf8_lossy(self.tag);
        let refuse = |reason: String| {
            Err(p2p::Error::InvalidConfig(format!("stream protocol {tag:?} {reason}")).into())
        };
        if self.tag.is_empty() || self.tag.len() > pinc::MAX_TAG {
            return refuse(format!(
                "has a tag of {} bytes; a tag is 1 to {} bytes",
                self.tag.len(),
                pinc::MAX_TAG
            ));
        }
        if self.is_taken_tag() {
            return refuse(format!(
                "is in Defra's reserved {} namespace",
                String::from_utf8_lossy(RESERVED_TAG_PREFIX)
            ));
        }
        let share = peer_share_bytes(self.priority);
        if self.max_message > share {
            return refuse(format!(
                "accepts requests of up to {} bytes, but one peer may hold at most {share} bytes at \
                 {} priority",
                self.max_message,
                self.priority.name()
            ));
        }
        if self.max_streams_per_peer == 0 {
            return refuse("allows no concurrent streams per peer; the limit is at least 1".into());
        }
        if self.deadline.is_zero() || self.deadline > MAX_STREAM_DEADLINE {
            return refuse(format!(
                "has a deadline of {:?}; a deadline is more than zero and at most {:?}",
                self.deadline, MAX_STREAM_DEADLINE
            ));
        }
        Ok(())
    }

    /// The pieces tag is Defra's own, yet it is registered as a stream protocol.
    fn is_taken_tag(&self) -> bool {
        let reserved =
            self.tag.starts_with(RESERVED_TAG_PREFIX) || services::lookup(self.tag).is_some();
        reserved && self.tag != services::STREAM_PIECES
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
}

impl Registered {
    pub(super) fn acquire_stream(&self, peer: &PeerId) -> Option<ProtocolStreamLease> {
        self.streams
            .acquire(peer, self.protocol.max_streams_per_peer)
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
}

/// A stream slot held for one peer and protocol until its handler returns.
pub(super) struct ProtocolStreamLease {
    count: Arc<StreamCount>,
}

impl Drop for ProtocolStreamLease {
    fn drop(&mut self) {
        self.count.active.fetch_sub(1, Ordering::AcqRel);
    }
}

impl ProtocolStreams {
    fn acquire(&self, peer: &PeerId, limit: usize) -> Option<ProtocolStreamLease> {
        let count = self.count(peer);
        loop {
            let active = count.active.load(Ordering::Acquire);
            if active >= limit {
                return None;
            }
            if count
                .active
                .compare_exchange_weak(active, active + 1, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return Some(ProtocolStreamLease { count });
            }
        }
    }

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

impl StreamProtocols {
    /// Refuses an invalid protocol and a tag registered twice.
    pub(super) fn new(protocols: Vec<StreamRegistration>) -> Result<Self> {
        let mut registered: Vec<Registered> = Vec::with_capacity(protocols.len());
        for (protocol, handler) in protocols {
            protocol.validate()?;
            if registered.iter().any(|r| r.protocol.tag == protocol.tag) {
                return Err(p2p::Error::InvalidConfig(format!(
                    "stream protocol {:?} is registered twice",
                    String::from_utf8_lossy(protocol.tag)
                ))
                .into());
            }
            registered.push(Registered {
                service: protocol.service(),
                protocol,
                handler,
                streams: ProtocolStreams::default(),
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
        )
    }

    #[test]
    #[mantra_macros::req_test("defra.stream_protocols.registration")]
    fn defra_tags_and_the_reserved_prefix_are_refused() {
        for service in SERVICES {
            assert!(protocol(service.tag).validate().is_err());
        }
        assert!(protocol(b"/defra-pinc/new/1").validate().is_err());
        assert!(protocol(b"/defra-pinc").validate().is_ok());
    }

    #[test]
    #[mantra_macros::req_test("defra.stream_protocols.registration")]
    fn the_pieces_tag_is_accepted_and_its_neighbours_are_refused() {
        assert!(protocol(services::STREAM_PIECES).validate().is_ok());
        let refused: [&'static [u8]; 4] = [
            b"/defra-pinc/new/1",
            b"/defra-pinc/pieces/2",
            b"/defra-pinc/1",
            b"/defra-pinc/",
        ];
        for tag in refused {
            assert!(protocol(tag).validate().is_err(), "{tag:?}");
        }
    }

    #[test]
    #[mantra_macros::req_test("defra.stream_protocols.registration")]
    fn the_pieces_tag_registered_twice_is_refused() {
        let pieces = protocol(services::STREAM_PIECES);
        assert!(register(&[pieces]).is_ok());
        assert!(register(&[pieces, pieces]).is_err());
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
