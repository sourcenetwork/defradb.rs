//! The trailer record: the counts and digest of the sections before it.

use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::record::{cid_bytes, decode_record, encode_record, Tagged, TrailerTag};

/// The backup trailer: how many sections came before it, their payload bytes,
/// and the digest of their CIDs in file order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrailerRecord {
    #[serde(rename = "$dbk")]
    dbk: Tagged<TrailerTag>,
    /// The number of sections before the trailer.
    pub blocks: u64,
    /// Their total payload bytes.
    pub bytes: u64,
    /// SHA-256 over their CID bytes, in file order.
    #[serde(with = "cid_bytes::digest")]
    pub digest: [u8; 32],
}

impl TrailerRecord {
    /// A trailer record.
    pub fn new(blocks: u64, bytes: u64, digest: [u8; 32]) -> Self {
        Self {
            dbk: Tagged::new(),
            blocks,
            bytes,
            digest,
        }
    }

    /// The record's DAG-CBOR bytes.
    pub fn encode(&self) -> Result<Vec<u8>> {
        encode_record(self)
    }

    /// Decodes a whole trailer's bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        decode_record(bytes)
    }
}
