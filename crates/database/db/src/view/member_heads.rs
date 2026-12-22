//! A source document's heads for a Single view's build, read from this
//! node's stores on the snapshot the view's query ran on, and whether the
//! view skips it as encrypted (`proofs/lean/ViewEncryptedSkip.lean`).

use std::collections::BTreeMap;

use async_trait::async_trait;
use cid::Cid;
use datastore::NamespaceView;
use defra_core::block::Block;
use defra_core::view_block::ReadHeads;
use storage::corekv::Key;
use storage::keys::doc_id_index::{DocIDToDocRefKey, DocRef};
use storage::merge::head_set::Set;
use views::single::{MemberHeads, SourceRead};

use crate::block::heads::document::{parse_name, set_key};

/// The composite's name in a document's head set.
const COMPOSITE: &str = "C";

/// Reads members' heads through one transaction's stores, with reads that
/// are never validated: the build decides on the snapshot its query read.
pub(crate) struct StoreHeads {
    pub systemstore: NamespaceView,
    pub headstore: NamespaceView,
    pub blockstore: NamespaceView,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl MemberHeads for StoreHeads {
    async fn read(&self, doc_id: &str, fields: &[String]) -> views::Result<SourceRead> {
        let doc_ref = self
            .systemstore
            .get_parts(&DocIDToDocRefKey::new(doc_id).bytes(), &[])
            .await?
            .ok_or_else(|| views::Error::SourceDocumentMissing(doc_id.to_string()))?;
        let doc_ref = DocRef::decode(&doc_ref)?;
        let set = match self
            .headstore
            .get_parts(&set_key(doc_ref.doc_short_id), &[])
            .await?
        {
            Some(bytes) => {
                Set::read(&bytes).ok_or_else(|| views::Error::CorruptHeadSet(doc_id.to_string()))?
            }
            None => Set::default(),
        };
        let mut heads: BTreeMap<String, Vec<Cid>> = fields
            .iter()
            .map(|field| (field.clone(), Vec::new()))
            .collect();
        let mut checked = Vec::new();
        for (name, _) in set.live() {
            let Some((field, cid)) = parse_name(name) else {
                continue;
            };
            if field == COMPOSITE {
                checked.push(cid);
            } else if let Some(field_heads) = heads.get_mut(field) {
                field_heads.push(cid);
                checked.push(cid);
            }
        }
        for cid in checked {
            if self.is_encrypted(&cid).await? {
                return Ok(SourceRead::Encrypted);
            }
        }
        Ok(SourceRead::Heads(ReadHeads { fields: heads }))
    }
}

impl StoreHeads {
    /// Whether the block `cid` is encrypted, as the block itself says: the
    /// keys this node holds do not enter into it.
    async fn is_encrypted(&self, cid: &Cid) -> views::Result<bool> {
        let Some(bytes) = self.blockstore.get_parts(&cid.to_bytes(), &[]).await? else {
            return Err(views::Error::MissingSourceBlock(*cid));
        };
        Ok(Block::from_dag_cbor(&bytes)?.is_encrypted())
    }
}
