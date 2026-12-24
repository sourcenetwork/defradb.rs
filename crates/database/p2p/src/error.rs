//! P2P error types for DefraDB networking.

use std::io;
use thiserror::Error;

/// Result type for P2P operations.
pub type Result<T> = std::result::Result<T, Error>;

/// Error text used when the coordinator rejects a request due to peer backpressure.
pub const RATE_LIMITED_MESSAGE: &str = "rate limited: too many requests, retry later";

/// Reply text when a DocSync request fails before a page is built. The
/// internal reason stays in the node's log, not on the wire.
pub const DOC_SYNC_FAILED_MESSAGE: &str = "document sync failed";

/// Reply text for a receiver whose pending-DAG registry is FULL.
///
/// Distinct from `RATE_LIMITED_MESSAGE` on purpose (defradb#1112). A token-bucket
/// rate limit is a per-request pacing signal, and the sender answers it by
/// resending the same block a few hundred milliseconds later. A full pending-DAG
/// registry is a *structural, peer-wide* condition: the receiver cannot accept
/// ANY new root until it drains. Answering it with pacing policy meant one
/// logical push became 11 resends in ~3.3s — each one a receiver-side block write
/// plus a full DAG traversal, all guaranteed to fail — and, because the sender's
/// cooldown is keyed per-CID, every other CID for that peer got its own fresh
/// burst. That is the storm.
///
/// A sender that does not recognize this string treats the reply as a plain
/// failure and defers to the persisted retry ledger (exponential + jittered),
/// which is exactly the desired behavior — so the new sentinel is safe against
/// older peers.
pub const AT_CAPACITY_MESSAGE: &str = "at capacity: receiver is saturated, back off";

/// Publish error when a coalesced broadcast waited past its deadline for a
/// publish slot and was dropped (#2489); the caller reports its root.
pub const BROADCAST_SLOT_ELAPSED: &str = "publish slot wait deadline passed";

/// Message prefix for a replay whose transport went away mid-push.
///
/// The replay path already classifies the typed transport error
/// ([`Error::is_connection_like`]) and stringifies the result, so this prefix is
/// the only surviving evidence that the failure was the peer rather than the
/// document. A durable sender sweeping one peer's markers matches it exactly to
/// stop that peer's pass instead of paying a replay timeout per remaining
/// marker.
pub const TRANSPORT_UNAVAILABLE_PREFIX: &str = "transport became unavailable";

/// P2P error types.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    Edge(#[from] edge::EdgeError),
    #[error(transparent)]
    Elapsed(#[from] crate::network::Elapsed),
    #[error(transparent)]
    EventReceive(#[from] crate::rt::mpsc::error::TryRecvError),
    #[error(transparent)]
    Oneshot(#[from] crate::rt::oneshot::error::RecvError),
    #[cfg(feature = "kms")]
    #[error("{0}")]
    Kms(#[source] kms::Error),
    #[error("{0}")]
    GossipPayload(#[source] postcard::Error),
    #[cfg(feature = "kms")]
    #[error(transparent)]
    Envelope(#[from] crate::pubsub_rpc::envelope::EnvelopeError),
    #[error(transparent)]
    Replicator(#[from] crate::replicator::ReplicatorError),
    #[error("{0}")]
    Json(#[source] serde_json::Error),
    #[error(transparent)]
    Core(defra_core::Error),
    /// Transport error during network communication.
    #[error("transport error: {0}")]
    Transport(String),

    /// Connection to peer was closed.
    #[error("connection closed")]
    ConnectionClosed,

    /// The peer reset or stopped a stream, with this pinc stream code.
    #[error("stream reset by the peer with code {0}")]
    StreamReset(u64),

    /// The receive gate could not read the state needed to decide.
    #[error("receive gate unavailable: {0}")]
    ReceiveGateUnavailable(String),

    /// A request is larger than the stream protocol it is opened for accepts.
    #[error(
        "a request of {len} bytes is larger than stream protocol {tag:?} accepts ({max} bytes)"
    )]
    RequestTooLarge {
        /// The protocol's tag.
        tag: String,
        /// The request's size in bytes.
        len: usize,
        /// The largest request the protocol accepts.
        max: usize,
    },

    /// Message encoding/decoding error.
    #[error("codec error: {0}")]
    Codec(String),

    /// Invalid message signature.
    #[error("invalid signature")]
    InvalidSignature,

    /// Public key does not match peer ID.
    #[error("public key does not match peer ID")]
    PubkeyPeerIdMismatch,

    /// Failed to decode public key.
    #[error("failed to decode public key: {0}")]
    PublicKeyDecode(String),

    /// Signing operation failed.
    #[error("signing failed: {0}")]
    SigningFailed(String),

    /// Message has no signature.
    #[error("message has no signature")]
    MissingSignature,

    /// Response timeout.
    #[error("response timeout")]
    ResponseTimeout,

    /// A request reached `peer_id`, which did not answer it: no reply came in
    /// time, or the stream or connection ended before one was read.
    #[error("no reply from peer {peer_id}: {reason}")]
    NoReply { peer_id: String, reason: String },

    /// I/O error.
    #[error("io error: {0}")]
    Io(#[from] io::Error),

    /// CBOR serialization error.
    #[error("cbor serialization error: {0}")]
    CborSerialization(String),

    /// CBOR deserialization error.
    #[error("cbor deserialization error: {0}")]
    CborDeserialization(String),

    /// A persisted replicator record did not decode.
    #[error("failed to decode replicator: {0}")]
    ReplicatorDecode(#[source] serde_json::Error),

    /// A replicator record did not encode.
    #[error("failed to encode replicator status: {0}")]
    ReplicatorEncode(#[source] serde_json::Error),

    /// Invalid peer ID.
    #[error("invalid peer ID: {0}")]
    InvalidPeerId(String),

    /// Channel send error.
    #[error("channel send error")]
    ChannelSend,

    /// Channel receive error.
    #[error("channel receive error")]
    ChannelReceive,

    /// A broadcast too large for gossip: the protocol would drop it.
    #[error("gossip broadcast of {size} bytes is over the {limit} byte limit")]
    GossipTooLarge {
        /// The broadcast's size.
        size: usize,
        /// The largest broadcast gossip carries.
        limit: usize,
    },

    /// A topic publish failed.
    #[error("topic publish error: {0}")]
    TopicPublish(String),

    /// Invalid CID.
    #[error("invalid CID: {0}")]
    InvalidCid(String),

    /// Block CID verification failed — peer sent data that does not match the claimed CID.
    #[error("block CID verification failed for {cid}: content hash does not match")]
    BlockCidMismatch { cid: String },

    /// Unsupported hash algorithm in block CID — only SHA2-256 is accepted from peers.
    #[error("unsupported hash algorithm 0x{code:x} in block CID {cid}: only SHA2-256 is accepted")]
    UnsupportedBlockHashAlgorithm { code: u64, cid: String },

    /// A decoded head claims the reserved priority and cannot be extended.
    #[error("block priority u64::MAX has no successor")]
    UnadvanceablePriority,

    /// Blockstore error.
    #[error("blockstore error: {0}")]
    BlockstoreError(String),

    /// Blockstore operation failed because of a retriable storage-layer
    /// transaction conflict. Kept distinct from `BlockstoreError` so retry
    /// logic can match on a typed variant instead of a string suffix.
    #[error("blockstore transaction conflict")]
    BlockstoreTxnConflict,

    /// Failed to send response.
    #[error("failed to send response: {0}")]
    ResponseSend(String),

    /// A type-erased response token did not match the transport receiving it.
    #[error("response token type mismatch: expected {expected}")]
    ResponseTokenMismatch { expected: &'static str },

    /// DAG sync failed with reason.
    #[error("DAG sync failed for CID {cid}: {reason}")]
    DagSyncFailed {
        /// The CID that failed to sync
        cid: String,
        /// Why the sync failed
        reason: String,
    },

    /// Recovery completed with failures.
    #[error("recovery completed with {failed} failures out of {total} blocks")]
    RecoveryFailed {
        /// Number of blocks successfully recovered
        success: usize,
        /// Number of blocks that failed to recover
        failed: usize,
        /// Total blocks attempted
        total: usize,
    },

    /// Block could not be parsed as IPLD.
    #[error("failed to parse block as IPLD: {reason}")]
    BlockParseError {
        /// Why the block couldn't be parsed
        reason: String,
    },

    /// Invalid configuration value.
    #[error("invalid configuration: {0}")]
    InvalidConfig(String),

    /// Access denied for P2P operation.
    #[error("access denied: peer {peer_id} not authorized for collection {collection_id}")]
    AccessDenied {
        /// The peer that was denied access
        peer_id: String,
        /// The collection they tried to access
        collection_id: String,
    },

    /// A peer's event was refused because the peer is over its admission
    /// rate. Backpressure, not a denial: the refusal is answered or kept.
    #[error("rate limited: peer {peer_id} is over its admission rate")]
    RateLimited {
        /// The peer whose event was refused
        peer_id: String,
    },

    /// A peer's event was refused because the request workers are saturated.
    #[error("request workers saturated: refused an event from peer {peer_id}")]
    RequestWorkersSaturated {
        /// The peer whose event was refused
        peer_id: String,
    },

    /// The pending-DAG map or the source peer's share is at capacity, so an
    /// incoming push with missing links could not be registered. Reply seams
    /// map this to the byte-exact at-capacity nack so the pusher retries
    /// instead of treating the push as landed (#1088 W1/W2).
    #[error("pending DAG registrations at capacity ({max}), retry later")]
    PendingDagCapacity {
        /// The configured global pending-DAG capacity.
        max: usize,
    },

    /// A pending-DAG lookup that decides admission could not be completed, so
    /// the block was neither admitted nor ruled out. Callers retry or defer it
    /// durably rather than treating it as unrelated or as a storage failure.
    #[error("pending DAG admission lookup was inconclusive")]
    PendingDagLookupInconclusive,

    /// A gossip head refused at admission could not be kept durably and was
    /// dropped; the node reported it with a `p2p-gossip-head-dropped` event
    /// (#2489).
    /// An unsigned document of a collection under a policy was pushed to
    /// this node in Vera mode. Its sender is answered and the refusal is
    /// counted, so it is not a fault.
    #[error("unsigned document {doc_id} of collection {collection_id} refused: the collection is under an access policy and this node, in Vera mode, takes only signed blocks")]
    UnsignedDocumentRefused {
        collection_id: String,
        doc_id: String,
    },

    #[error("gossip head {cid} dropped: {reason}")]
    GossipHeadDropped {
        /// The dropped root.
        cid: String,
        /// Why it could not be kept.
        reason: &'static str,
    },

    /// Another receive task owns this CID and has not established recovery state yet.
    #[error("PushLog for CID {cid} is already being processed, retry later")]
    PushLogInFlight { cid: String },

    /// Processing reported success for a block that is neither merged nor
    /// registered as pending, so acking success would lose it: the sender
    /// stops retrying and nothing on this side is left to drive recovery.
    #[error("PushLog for CID {cid} left no durable state, retry later")]
    PushLogNotDurable { cid: String },

    /// Request rejected because the caller is not authorized.
    #[error("unauthorized: {0}")]
    Unauthorized(String),

    /// Connection timed out waiting for peer.
    #[error("connection timed out waiting for peer {0}")]
    ConnectionTimeout(String),

    /// Storage error during P2P operation.
    #[error("storage error: {0}")]
    Storage(String),

    /// The peer secret key could not be read, written or parsed.
    #[error("{0}")]
    SecretKey(String),

    /// Failed to open a P2P stream.
    #[error("failed to open {protocol} stream to {peer_id}: {reason}")]
    StreamOpen {
        peer_id: String,
        protocol: String,
        reason: String,
    },

    /// Explicit replay capability validation failed.
    #[error("explicit replay capability error: {0}")]
    ExplicitReplayCapability(String),

    /// System clock error (used in explicit replay capability TTL checks).
    #[error("system clock error: {0}")]
    SystemClock(String),

    /// Head provider error (used in DocSync / BranchableSync).
    #[error("head provider error: {0}")]
    HeadProvider(String),

    /// A committed head could not be backed by its durable sender marker.
    #[error("durable head-hint marker error: {0}")]
    DurableHeadMarker(String),

    /// The transport's topic table is full; no new topic can be tracked.
    #[error("topics full: {0}")]
    TopicsFull(String),
}

impl Error {
    /// Suffix that storage surfaces in stringified transaction-conflict errors.
    ///
    /// Used only as a fallback for legacy call sites that still construct
    /// `BlockstoreError`/`Storage` from an already-stringified error chain.
    /// New call sites should flow typed `blockstore::Error` /
    /// `storage::corekv::Error` values through `Error::from_blockstore`
    /// instead, which preserves `BlockstoreTxnConflict` without relying on
    /// wording stability.
    const TXN_CONFLICT_SUFFIX: &str = "transaction conflict. Please retry";

    /// Convert a typed blockstore error into the nearest P2P error,
    /// preserving the retriable transaction-conflict signal instead of
    /// stringifying it away.
    pub fn from_blockstore(err: blockstore::Error) -> Self {
        if err.is_txn_conflict() {
            Error::BlockstoreTxnConflict
        } else {
            Error::BlockstoreError(err.to_string())
        }
    }

    /// Returns true if this error represents a storage-layer transaction conflict.
    pub fn is_txn_conflict(&self) -> bool {
        match self {
            Error::BlockstoreTxnConflict => true,
            Error::BlockstoreError(msg) | Error::Storage(msg) => {
                msg.ends_with(Self::TXN_CONFLICT_SUFFIX)
            }
            _ => false,
        }
    }

    /// Returns true if retrying the operation may succeed without changing inputs.
    pub fn is_retriable(&self) -> bool {
        self.is_txn_conflict()
    }

    /// Returns true if the error looks like a transport/connection teardown signal.
    ///
    /// This is intentionally broader than a single enum variant because the
    /// transport surfaces many disconnect cases through stringified errors.
    pub fn is_connection_like(&self) -> bool {
        match self {
            Error::ConnectionClosed
            | Error::ChannelSend
            | Error::ChannelReceive
            | Error::ResponseTimeout
            | Error::ConnectionTimeout(_) => true,
            Error::Transport(msg) | Error::Codec(msg) | Error::ResponseSend(msg) => {
                Self::is_connection_loss_reason(msg)
            }
            Error::Io(err) => Self::is_connection_loss_reason(&err.to_string()),
            Error::StreamOpen { reason, .. } => Self::is_connection_loss_reason(reason),
            _ => false,
        }
    }

    /// Returns true if a publish found no peer subscribed to its topic, which
    /// the transport refuses as `InsufficientPeers`. Go publishes such a message to
    /// no one, without an error.
    pub fn is_no_topic_peer(&self) -> bool {
        matches!(self, Error::TopicPublish(message) if message == "InsufficientPeers")
    }

    /// Returns true if the transport refused a topic join or publish because
    /// its topic table reached its ceiling.
    pub fn is_topics_full(&self) -> bool {
        matches!(self, Error::TopicsFull(_))
    }

    /// Best-effort classifier for common disconnect / teardown reasons surfaced
    /// as transport strings.
    pub fn is_connection_loss_reason(reason: &str) -> bool {
        let lower = reason.to_ascii_lowercase();
        lower == "closed"
            || lower.ends_with(": closed")
            || lower.contains("connection lost")
            || lower.contains("connection closed")
            || lower.contains("connection reset")
            || lower.contains("stream reset")
            || lower.contains("broken pipe")
            || lower.contains("peer closed")
            || lower.contains("aborted by peer")
            || lower.contains("closed during the handshake")
            || lower.contains("timed out waiting for peer")
            || lower.contains("endpoint closed")
    }

    /// Returns true if this is the coordinator's synthetic rate-limit rejection.
    pub fn is_rate_limited(&self) -> bool {
        matches!(self, Error::RateLimited { .. })
    }

    /// Returns true for an admission refusal under load (rate, saturated
    /// workers, a gossip head dropped past its budget): each is counted and
    /// answered, kept or reported where it happens, so it is not a fault.
    pub fn is_admission_refusal(&self) -> bool {
        matches!(
            self,
            Error::RateLimited { .. }
                | Error::RequestWorkersSaturated { .. }
                | Error::GossipHeadDropped { .. }
        )
    }

    /// A permanent refusal of the incoming head is reported to its sender,
    /// not logged as a fault of the receiving node.
    pub fn is_arrival_refusal(&self) -> bool {
        matches!(
            self,
            Error::UnsignedDocumentRefused { .. } | Error::UnadvanceablePriority
        )
    }

    /// Reply text for hub-side backpressure rejections (rate limit or
    /// pending-DAG capacity overflow, or same-CID single-flight suppression),
    /// or `None` for every other error.
    ///
    /// The pusher matches replies byte-exactly against `RATE_LIMITED_MESSAGE`
    /// (`is_rate_limited_message`) to drive its retry/backoff, so all
    /// backpressure shapes must collapse onto that one sentinel.
    pub fn backpressure_reply_message(&self) -> Option<&'static str> {
        // Structural, peer-wide saturation: its own sentinel so the sender
        // parks the whole peer (defradb#1112), distinct from pacing.
        if matches!(self, Error::PendingDagCapacity { .. }) {
            return Some(AT_CAPACITY_MESSAGE);
        }
        // Pacing/transient backpressure: rate limiting and single-flight
        // in-flight suppression (defradb#1120) — a short retry, not a park.
        (self.is_rate_limited()
            || matches!(
                self,
                Error::PushLogInFlight { .. }
                    | Error::PushLogNotDurable { .. }
                    | Error::PendingDagLookupInconclusive
            ))
        .then_some(RATE_LIMITED_MESSAGE)
    }
}

/// Returns true when a peer reply says its pending-DAG registry is full.
///
/// The sender must NOT tight-resend on this: the receiver is saturated peer-wide,
/// so the work belongs in the persisted retry ledger behind a peer cooldown
/// (defradb#1112).
pub fn is_at_capacity_message(message: &str) -> bool {
    message == AT_CAPACITY_MESSAGE
}

/// Returns true when a peer reply says it refused an unsigned document of a
/// collection under a policy.
pub fn is_unsigned_refusal_message(message: &str) -> bool {
    crate::sync::receive_gate::ArrivalRefusal::from_reply(message)
        == Some(crate::sync::receive_gate::ArrivalRefusal::UnsignedUnderPolicy)
}

/// Returns true when a peer reply carries the coordinator's explicit rate-limit signal.
pub fn is_rate_limited_message(message: &str) -> bool {
    message == RATE_LIMITED_MESSAGE
}

/// Convert a blockstore CID verification error into its P2P counterpart.
///
/// Called at each P2P block ingestion boundary so callers get typed errors
/// instead of the generic `BlockstoreError(String)` variant.
pub fn blockstore_verify_to_p2p(e: blockstore::Error, cid: &cid::Cid) -> Error {
    match e {
        blockstore::Error::CidVerificationFailed { .. } => Error::BlockCidMismatch {
            cid: cid.to_string(),
        },
        blockstore::Error::UnsupportedHashAlgorithm { code, .. } => {
            Error::UnsupportedBlockHashAlgorithm {
                code,
                cid: cid.to_string(),
            }
        }
        other => Error::BlockstoreError(other.to_string()),
    }
}

impl From<defra_core::Error> for Error {
    fn from(error: defra_core::Error) -> Self {
        match error {
            defra_core::Error::Cbor(error) => error.into(),
            error => Self::Core(error),
        }
    }
}

impl From<defra_core::cbor::Error> for Error {
    fn from(e: defra_core::cbor::Error) -> Self {
        match e {
            defra_core::cbor::Error::Deserialize(msg) => Error::CborDeserialization(msg),
            defra_core::cbor::Error::Serialize(msg) => Error::CborSerialization(msg),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        is_at_capacity_message, is_rate_limited_message, Error, AT_CAPACITY_MESSAGE,
        RATE_LIMITED_MESSAGE,
    };

    #[test]
    fn txn_conflict_detection_matches_wrapped_storage_messages() {
        // Legacy stringified variants: retained so any caller that still
        // builds errors by stringifying stays retriable.
        let blockstore_error =
            Error::BlockstoreError("storage error: transaction conflict. Please retry".into());
        let storage_error = Error::Storage("transaction conflict. Please retry".into());

        assert!(blockstore_error.is_txn_conflict());
        assert!(storage_error.is_txn_conflict());
        assert!(blockstore_error.is_retriable());
        assert!(storage_error.is_retriable());
    }

    #[test]
    fn txn_conflict_detection_matches_typed_variant() {
        let typed = Error::BlockstoreTxnConflict;
        assert!(typed.is_txn_conflict());
        assert!(typed.is_retriable());
    }

    #[test]
    fn from_blockstore_preserves_typed_txn_conflict() {
        let conflict = blockstore::Error::Storage(storage::corekv::Error::TxnConflict);
        assert!(conflict.is_txn_conflict());
        let p2p_err = Error::from_blockstore(conflict);
        assert!(matches!(p2p_err, Error::BlockstoreTxnConflict));
        assert!(p2p_err.is_retriable());
    }

    #[test]
    fn from_blockstore_non_conflict_keeps_stringified_message() {
        let other = blockstore::Error::NotFound("missing".into());
        let p2p_err = Error::from_blockstore(other);
        match p2p_err {
            Error::BlockstoreError(msg) => assert!(msg.contains("missing")),
            other => panic!("expected BlockstoreError, got {other:?}"),
        }
    }

    #[test]
    fn rate_limited_detection_is_typed() {
        let rate_limited = Error::RateLimited {
            peer_id: "peer-1".into(),
        };
        let ordinary_denial = Error::AccessDenied {
            peer_id: "peer-1".into(),
            collection_id: "users".into(),
        };

        assert!(rate_limited.is_rate_limited());
        assert!(!ordinary_denial.is_rate_limited());
        assert_eq!(
            rate_limited.to_string(),
            "rate limited: peer peer-1 is over its admission rate"
        );
        assert!(rate_limited.is_admission_refusal());
        assert!(Error::RequestWorkersSaturated {
            peer_id: "peer-1".into()
        }
        .is_admission_refusal());
        assert!(!ordinary_denial.is_admission_refusal());
    }

    #[test]
    fn backpressure_errors_map_to_the_exact_rate_limited_reply() {
        // #1088 W1: the pusher matches replies byte-exactly, so each backpressure
        // shape must map to its own sentinel and everything else to none.
        //
        // defradb#1112: capacity is NOT a rate limit. A token-bucket limit is a
        // pacing signal the sender answers by resending shortly after; a full
        // pending-DAG registry is peer-wide and structural — the sender must
        // park the peer and defer to the persisted retry ladder instead.
        let capacity = Error::PendingDagCapacity { max: 1000 };
        assert_eq!(
            capacity.backpressure_reply_message(),
            Some(AT_CAPACITY_MESSAGE)
        );
        assert!(is_at_capacity_message(
            capacity.backpressure_reply_message().unwrap()
        ));
        assert!(
            !is_rate_limited_message(capacity.backpressure_reply_message().unwrap()),
            "a saturated receiver must not be answered with rate-limit pacing policy"
        );

        let in_flight = Error::PushLogInFlight {
            cid: "bafy-head".to_string(),
        };
        assert_eq!(
            in_flight.backpressure_reply_message(),
            Some(RATE_LIMITED_MESSAGE)
        );

        let rate_limited = Error::RateLimited {
            peer_id: "peer-1".into(),
        };
        assert_eq!(
            rate_limited.backpressure_reply_message(),
            Some(RATE_LIMITED_MESSAGE)
        );
        let undecided_gate = Error::ReceiveGateUnavailable("catalog read failed".into());
        assert_eq!(
            undecided_gate.backpressure_reply_message(),
            None,
            "one document's local lookup failure must not park the whole peer"
        );

        let ordinary_denial = Error::AccessDenied {
            peer_id: "peer-1".into(),
            collection_id: "users".into(),
        };
        assert_eq!(ordinary_denial.backpressure_reply_message(), None);
    }

    #[test]
    fn unauthorized_displays() {
        assert_eq!(
            Error::Unauthorized("nope".into()).to_string(),
            "unauthorized: nope"
        );
    }

    #[test]
    fn no_topic_peer_is_only_gossipsubs_insufficient_peers() {
        assert!(Error::TopicPublish("InsufficientPeers".into()).is_no_topic_peer());
        assert!(!Error::TopicPublish("MessageTooLarge".into()).is_no_topic_peer());
        assert!(!Error::Transport("InsufficientPeers".into()).is_no_topic_peer());
        assert!(!Error::ChannelSend.is_no_topic_peer());
    }

    #[test]
    fn connection_like_detection_matches_common_transport_failures() {
        assert!(Error::ChannelSend.is_connection_like());
        assert!(Error::ChannelReceive.is_connection_like());
        assert!(Error::Transport("closed".into()).is_connection_like());
        assert!(Error::Codec("failed to read length: connection lost".into()).is_connection_like());
        assert!(Error::Transport("peer closed stream".into()).is_connection_like());
        assert!(Error::ResponseSend("broken pipe".into()).is_connection_like());
        assert!(!Error::AccessDenied {
            peer_id: "peer-1".into(),
            collection_id: "users".into(),
        }
        .is_connection_like());
    }
}
