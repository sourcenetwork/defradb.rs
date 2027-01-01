use cid::Cid;

use crate::transport::PeerId;

/// One piece of one document's value. `piece` is `None` for the list of pieces.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PieceKey {
    /// The document the value is stored for.
    pub doc_id: String,
    /// The root of the value.
    pub root: Cid,
    /// The piece of the value, or `None` for the list of pieces.
    pub piece: Option<Cid>,
}

/// Identifies a read started with [`super::PieceFetches::start`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ReadId(u64);

impl ReadId {
    pub(super) fn new(id: u64) -> Self {
        Self(id)
    }
}

/// Identifies one request sent to a peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FetchId(u64);

impl FetchId {
    pub(super) fn new(id: u64) -> Self {
        Self(id)
    }
}

/// How many fetches run at once.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// How many fetches run across the node.
    pub node: usize,
    /// How many fetches run for one read.
    pub read: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self { node: 64, read: 4 }
    }
}

/// How a request sent to a peer ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The bytes matched their hash and are stored for the document.
    Stored,
    /// Refused, missing or timed out.
    Failed,
    /// The link ended before the answer. The peer may have restarted.
    Lost,
    /// The bytes did not match their hash.
    BadBytes,
    /// Good bytes that this node could not store.
    NotStored(String),
}

/// Why a read ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// Every piece the read asked for was stored.
    Whole,
    /// No peer could be found for this piece.
    Unavailable(PieceKey),
    /// The bytes arrived but could not be stored.
    NotStored(String),
}

/// What the owner does next. `Request` is what it sends to a peer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step<Request> {
    /// Send this request to this peer.
    Send {
        /// The fetch the request belongs to.
        fetch: FetchId,
        /// The peer to ask.
        peer: PeerId,
        /// The request to send.
        request: Request,
    },
    /// Nobody needs this fetch any more: drop its request.
    Abort(FetchId),
    /// The read has ended.
    Ended {
        /// The read that ended.
        read: ReadId,
        /// Why it ended.
        end: End,
    },
}
