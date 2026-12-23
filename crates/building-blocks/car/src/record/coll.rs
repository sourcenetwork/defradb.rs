//! A collection entry: a `@branchable` collection's heads.

use cid::Cid;
use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::record::{cid_bytes, decode_record, encode_record, CollTag, Tagged};

/// One `@branchable` collection's entry in a backup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollRecord {
    #[serde(rename = "$dbk")]
    dbk: Tagged<CollTag>,
    /// The collection ID whose own history this entry heads.
    #[serde(with = "cid_bytes::one")]
    pub collection_id: Cid,
    /// The collection's heads as of the backup's snapshot.
    #[serde(with = "cid_bytes::list")]
    pub heads: Vec<Cid>,
}

impl CollRecord {
    /// A collection entry.
    pub fn new(collection_id: Cid, heads: Vec<Cid>) -> Self {
        Self {
            dbk: Tagged::new(),
            collection_id,
            heads,
        }
    }

    /// The record's DAG-CBOR bytes.
    pub fn encode(&self) -> Result<Vec<u8>> {
        encode_record(self)
    }

    /// Decodes a whole record's bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        decode_record(bytes)
    }
}
