//! The trailer record: the counts and digest of the sections before it, and
//! the node's seal over them.

use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::record::{cid_bytes, decode_record, encode_record, Tagged, TrailerTag};
use crate::trailer::Seal;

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
    /// The making node's signature over this record's claims, absent for a
    /// node with no identity.
    ///
    /// DAG-CBOR orders a map's keys by length and then by bytes, so `seal`
    /// (four characters, after `$dbk`) is written second in this record, not
    /// last: the section order of a file is the *record's* place in the file,
    /// and the seal's field order within it is the encoder's. A reader that
    /// knows no seal field still reads the rest, and an unsealed trailer's
    /// bytes hold no field for it at all (`proofs/lean/BackupSeal.lean`
    /// models the claims, not this layout).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seal: Option<Seal>,
}

impl TrailerRecord {
    /// A trailer record.
    pub fn new(blocks: u64, bytes: u64, digest: [u8; 32]) -> Self {
        Self {
            dbk: Tagged::new(),
            blocks,
            bytes,
            digest,
            seal: None,
        }
    }

    /// This trailer, sealed with `seal`.
    pub fn sealed(mut self, seal: Seal) -> Self {
        self.seal = Some(seal);
        self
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
