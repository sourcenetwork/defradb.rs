//! A document entry: a document's genesis CID, collection and heads.

use cid::Cid;
use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::record::{cid_bytes, decode_record, encode_record, DocTag, Tagged};

/// One document's entry in a backup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocRecord {
    #[serde(rename = "$dbk")]
    dbk: Tagged<DocTag>,
    /// The CID of the document's first commit.
    #[serde(with = "cid_bytes::one")]
    pub genesis: Cid,
    /// The collection ID the document belongs to.
    #[serde(with = "cid_bytes::one")]
    pub collection_id: Cid,
    /// The document's heads as of the backup's snapshot.
    #[serde(with = "cid_bytes::list")]
    pub heads: Vec<Cid>,
    /// The document's `_docID`, when its genesis does not name it: a chunk
    /// document's `_docID` comes from the chunk it holds, not from any block,
    /// so a reader that names documents by genesis cannot tell it from the
    /// chain's. Absent for every other document, whose `_docID` is the genesis
    /// one (`defra.backup.car.format`).
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "docID")]
    pub doc_id: Option<String>,
}

impl DocRecord {
    /// A document entry, named by `doc_id` only when its genesis does not name
    /// it.
    pub fn new(genesis: Cid, collection_id: Cid, heads: Vec<Cid>, doc_id: Option<String>) -> Self {
        Self {
            dbk: Tagged::new(),
            genesis,
            collection_id,
            heads,
            doc_id,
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
