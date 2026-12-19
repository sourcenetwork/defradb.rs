//! Stream protocols an embedder serves on the node's connections beside
//! Defra's own.
//!
//! Registration checks are proved in `proofs/lean/StreamProtocols`; the
//! lifecycle of a served stream is modeled in `proofs/tla/EmbedderStream.tla`.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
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
/// ends a stream with its own code through [`ProtocolSendStream::reset`] or
/// [`ProtocolRecvStream::stop`]; codes at or above [`APP_CODE_MIN`] reach the
/// other side unchanged.
///
/// [`RESET_UNKNOWN_SERVICE`]: crate::RESET_UNKNOWN_SERVICE
/// [`RESET_BUSY`]: crate::RESET_BUSY
/// [`RESET_MESSAGE_TOO_LARGE`]: crate::RESET_MESSAGE_TOO_LARGE
/// [`RESET_STALLED`]: crate::RESET_STALLED
/// [`RESET_CANCELLED`]: crate::RESET_CANCELLED
/// [`STOP_HANDLED`]: crate::STOP_HANDLED
/// [`APP_CODE_MIN`]: crate::APP_CODE_MIN
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamProtocol {
    /// Names the protocol in a stream's first frame: 1 to 64 bytes, not
    /// starting with [`RESERVED_TAG_PREFIX`].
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
}

impl StreamProtocol {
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
        if self.tag.starts_with(RESERVED_TAG_PREFIX) || services::lookup(self.tag).is_some() {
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
        if self.deadline.is_zero() || self.deadline > MAX_STREAM_DEADLINE {
            return refuse(format!(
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
pub struct ProtocolRequest {
    bytes: Vec<u8>,
    _room: Option<InboundLease>,
}

impl ProtocolRequest {
    pub(super) fn new(bytes: Vec<u8>, room: InboundLease) -> Self {
        Self {
            bytes,
            _room: Some(room),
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
/// has at most 64 streams open per connection, Defra's own included.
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
        StreamProtocol {
            tag,
            priority: Priority::Sync,
            max_message: 1024,
            deadline: Duration::from_secs(1),
        }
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
    #[mantra_macros::req_test("defra.stream_protocols.registration")]
    fn a_tag_registered_twice_is_refused_and_each_tag_finds_its_own() {
        assert!(register(&[protocol(b"/a/1"), protocol(b"/a/1")]).is_err());
        let table = register(&[protocol(b"/a/1"), protocol(b"/b/1")]).unwrap();
        assert_eq!(table.get(b"/b/1").unwrap().protocol.tag, b"/b/1");
        assert!(table.get(b"/c/1").is_none());
        assert!(register(&[protocol(b"/a/1"), protocol(b"")]).is_err());
    }
}
