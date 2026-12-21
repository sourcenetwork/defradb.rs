//! What a node keeps of each stored block of a document under a policy: who
//! wrote it, its parents, what it pins, and whether it deletes. Written once,
//! with the block, as a blind put of an immutable value.

use cid::Cid;
use defra_core::block::{Block, CrdtDelta};
use serde::{Deserialize, Serialize};

use super::error::{store, DocumentError, Result};
use super::keys;
use crate::access::relationships::Stores;

/// Whether a composite carries data (it links field blocks) or deletes.
pub(crate) fn carries_data(block: &Block) -> bool {
    block.links.as_ref().is_some_and(|links| !links.is_empty())
        || matches!(&block.delta, CrdtDelta::Composite(payload) if payload.status == 2)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct BlockRecord {
    /// The verified signer, or the caller this node attested.
    pub(crate) author: String,
    pub(crate) parents: Vec<Cid>,
    /// The pinned operations; empty for a document's first block, whose
    /// pinned view is its create.
    pub(crate) pin: Vec<Cid>,
    pub(crate) first: bool,
    pub(crate) delete: bool,
}

impl BlockRecord {
    /// The record of the composite `block` with CID `cid` of `doc_id`, by
    /// `author`.
    pub(crate) fn of(doc_id: &str, cid: &Cid, block: &Block, author: String) -> Result<Self> {
        let parents = block.heads.clone().unwrap_or_default();
        let pin = block
            .pin
            .iter()
            .flatten()
            .map(|text| {
                text.parse::<Cid>().map_err(|_| DocumentError::BadPin {
                    doc_id: doc_id.to_owned(),
                    cid: cid.to_string(),
                    pin: text.clone(),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let delete = matches!(&block.delta, CrdtDelta::Composite(payload) if payload.status == 2);
        Ok(Self {
            author,
            first: parents.is_empty(),
            parents,
            pin,
            delete,
        })
    }

    pub(super) fn decode(bytes: &[u8]) -> Result<Self> {
        serde_ipld_dagcbor::from_slice(bytes).map_err(|e| {
            DocumentError::from(crate::Error::Serialization(format!(
                "a block record does not decode: {e}"
            )))
        })
    }

    fn encode(&self) -> Result<Vec<u8>> {
        serde_ipld_dagcbor::to_vec(self).map_err(|e| {
            DocumentError::from(crate::Error::Serialization(format!(
                "a block record does not encode: {e}"
            )))
        })
    }
}

/// Keep `record` for the block `cid` of `doc_id`, in the collection
/// `collection_short_id` under `doc_short_id`.
pub(crate) async fn put_record(
    stores: &Stores,
    policy_id: &str,
    doc_id: &str,
    home: (u32, u64),
    cid: &Cid,
    record: &BlockRecord,
) -> Result<()> {
    stores
        .systemstore
        .set(&keys::block(policy_id, doc_id, cid), &record.encode()?)
        .await
        .map_err(store)?;
    stores
        .systemstore
        .set(
            &keys::home(policy_id, doc_id),
            format!("{}:{}", home.0, home.1).as_bytes(),
        )
        .await
        .map_err(store)
}
