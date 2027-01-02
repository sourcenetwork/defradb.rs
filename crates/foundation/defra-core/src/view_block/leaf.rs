//! A member tree's leaf: a member's docID, and the hash of the head CIDs of
//! the fields the view reads (`proofs/lean/ViewMemberLeaf.lean`).

use std::collections::BTreeMap;

use cid::Cid;
use sha2::{Digest, Sha256};

use super::cbor;
use super::grouping::DocIdBytes;
use super::header::sort_parents;
use crate::Result;

/// What a member's leaf hashes: each field the view reads, by name, with the
/// CIDs of that field's heads. A field with no head is held with none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReadHeads {
    /// The read fields' heads, by field name.
    pub fields: BTreeMap<String, Vec<Cid>>,
}

impl ReadHeads {
    /// The canonical DAG-CBOR map from each read field's name to its heads,
    /// each once and sorted by their binary bytes, as a header's parents.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut fields: Vec<(&String, &Vec<Cid>)> = self.fields.iter().collect();
        fields.sort_by(|a, b| cbor::key_order(a.0, b.0));
        let mut out = Vec::new();
        cbor::map_head(&mut out, fields.len());
        for (name, heads) in fields {
            cbor::text(&mut out, name);
            let heads = sort_parents(heads);
            cbor::array_head(&mut out, heads.len());
            for head in &heads {
                cbor::link(&mut out, head)?;
            }
        }
        Ok(out)
    }

    /// The leaf hash: SHA-256 over [`ReadHeads::encode`]'s bytes.
    pub fn leaf_hash(&self) -> Result<[u8; 32]> {
        Ok(Sha256::digest(self.encode()?).into())
    }
}

/// A member tree entry: the docID's 16 UUID bytes, and its leaf hash.
pub fn member_entry(doc: DocIdBytes, heads: &ReadHeads) -> Result<(Vec<u8>, Vec<u8>)> {
    Ok((doc.to_vec(), heads.leaf_hash()?.to_vec()))
}
