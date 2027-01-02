//! Wire messages of the pinc pieces stream protocol.

use std::time::Duration;

use cid::Cid;
use defra_pinc::{Priority, StreamProtocol, STREAM_PIECES};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// How long either side waits for one step of a reply.
pub(crate) const PATIENCE: Duration = Duration::from_secs(30);

pub(crate) const STEP: usize = 64 * 1024;

/// How many times the patience a whole reply may take. Without an end, a peer that
/// sends just fast enough holds a fetch for hours.
pub(crate) const LONGEST_REPLY: u32 = 40;

/// The pinc stream tag a peer asks for part of a large Blob value on.
pub const PROTOCOL: StreamProtocol = StreamProtocol::new(
    STREAM_PIECES,
    Priority::Bulk,
    4 * 1024,
    Duration::from_secs(PATIENCE.as_secs() * LONGEST_REPLY as u64),
)
.with_end_on_newer_connection();

/// Which part of a field value's stored pieces a peer wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Want {
    /// The list of stored pieces.
    List,
    /// A range of the value's stored bytes.
    Stored { start: u64, end: u64 },
}

/// A peer's request for part of the pieces of a field value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PieceRequest {
    pub doc_id: String,
    /// The commit that names the value.
    pub block: Cid,
    /// The value's list: the server need not open an encrypted commit to find it.
    pub root: Cid,
    pub want: Want,
}

/// The server's answer to a [`PieceRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PieceReply {
    Bytes(#[serde(with = "serde_bytes")] Vec<u8>),
    Refused(String),
    Missing,
    BadRange { size: u64 },
}

#[derive(Debug, Error)]
pub enum Error {
    #[error(transparent)]
    Message(#[from] crate::Error),
    #[error("pieces stream: {0}")]
    Stream(#[source] defra_pinc::Error),
    #[error("connected peers: {0}")]
    Peers(#[source] p2p::Error),
    #[error("the peer went silent")]
    Silent,
    #[error("the peer sent its reply too slowly")]
    TooSlow,
    #[error("a reply of {len} bytes, the limit is {limit}")]
    TooLong { len: usize, limit: usize },
}

impl PieceRequest {
    pub fn new(doc_id: impl Into<String>, block: Cid, root: Cid, want: Want) -> Self {
        Self {
            doc_id: doc_id.into(),
            block,
            root,
            want,
        }
    }

    pub fn encode(&self) -> crate::Result<Vec<u8>> {
        serde_ipld_dagcbor::to_vec(self)
            .map_err(|error| crate::Error::Internal(format!("pieces message: {error}")))
    }

    pub fn decode(bytes: &[u8]) -> crate::Result<Self> {
        serde_ipld_dagcbor::from_slice(bytes)
            .map_err(|error| crate::Error::InvalidInput(format!("pieces message: {error}")))
    }
}

impl PieceReply {
    pub fn encode(&self) -> crate::Result<Vec<u8>> {
        serde_ipld_dagcbor::to_vec(self)
            .map_err(|error| crate::Error::Internal(format!("pieces message: {error}")))
    }

    pub fn decode(bytes: &[u8]) -> crate::Result<Self> {
        serde_ipld_dagcbor::from_slice(bytes)
            .map_err(|error| crate::Error::InvalidInput(format!("pieces message: {error}")))
    }
}
