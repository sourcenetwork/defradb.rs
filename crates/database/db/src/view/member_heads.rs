//! A source document's heads for a Single view's build, read from this
//! node's stores on the snapshot the view's query ran on, and whether the
//! view skips it as encrypted (`proofs/lean/ViewEncryptedSkip.lean`).

use std::collections::BTreeMap;

use async_trait::async_trait;
use cid::Cid;
use datastore::NamespaceView;
use defra_core::view_block::ReadHeads;
use storage::corekv::Key;
use storage::keys::doc_id_index::{DocIDToDocRefKey, DocRef};
use storage::merge::head_set::Set;
use views::single::{MemberHeads, SourceRead};

use crate::block::heads::document::{is_marked_encrypted, parse_name, set_key};

/// The composite's name in a document's head set.
const COMPOSITE: &str = "C";

/// Reads members' heads through one transaction's stores, with reads that
/// are never validated: the build decides on the snapshot its query read.
pub(crate) struct StoreHeads {
    pub systemstore: NamespaceView,
    pub headstore: NamespaceView,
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
        // The mark, not the fields the view reads: a migration can copy an
        // encrypted field into one of them, which has no block to say so.
        if is_marked_encrypted(&set) {
            return Ok(SourceRead::Encrypted);
        }
        let mut heads: BTreeMap<String, Vec<Cid>> = fields
            .iter()
            .map(|field| (field.clone(), Vec::new()))
            .collect();
        for (name, _) in set.live() {
            let Some((field, cid)) = parse_name(name) else {
                continue;
            };
            if field == COMPOSITE {
                continue;
            }
            if let Some(field_heads) = heads.get_mut(field) {
                field_heads.push(cid);
            }
        }
        Ok(SourceRead::Heads(ReadHeads { fields: heads }))
    }
}
