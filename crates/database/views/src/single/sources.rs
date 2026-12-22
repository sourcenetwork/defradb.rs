//! A Single view's outputs, grouped by the source document each came from,
//! with the heads of the fields the view reads, read on the snapshot the
//! outputs were computed on.

use async_trait::async_trait;
use defra_core::view_block::ReadHeads;

use super::group::SourceGroup;
use crate::error::Result;

/// What a source document gives a Single view's build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceRead {
    /// Its composite block, or a block of a field the view reads, is
    /// encrypted: the view skips it (`defra.view.encrypted_skip`).
    Encrypted,
    /// The heads of the fields the view reads.
    Heads(ReadHeads),
}

/// Reads a source document's heads for a view's build, on the snapshot the
/// view's query ran on. The node implements it over its stores.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait MemberHeads {
    /// The document `doc_id`'s heads of `fields`, or that it is encrypted.
    async fn read(&self, doc_id: &str, fields: &[String]) -> Result<SourceRead>;
}

/// The groups of a Single view's outputs: `outputs`, each a source docID
/// and an output row in the order the query returned them, grouped by
/// source document in the order each first appears, with each document's
/// read heads from `heads`. Encrypted documents are left out.
pub async fn source_groups<H>(
    heads: &H,
    fields: &[String],
    outputs: Vec<(String, Vec<u8>)>,
) -> Result<Vec<SourceGroup>>
where
    H: MemberHeads + ?Sized,
{
    let mut groups: Vec<(String, Vec<Vec<u8>>)> = Vec::new();
    let mut at = rapidhash::RapidHashMap::default();
    for (doc_id, row) in outputs {
        match at.get(&doc_id) {
            Some(&index) => {
                let (_, rows): &mut (String, Vec<Vec<u8>>) = &mut groups[index];
                rows.push(row);
            }
            None => {
                at.insert(doc_id.clone(), groups.len());
                groups.push((doc_id, vec![row]));
            }
        }
    }
    let mut read = Vec::with_capacity(groups.len());
    for (doc_id, rows) in groups {
        match heads.read(&doc_id, fields).await? {
            SourceRead::Encrypted => {}
            SourceRead::Heads(heads) => read.push(SourceGroup::new(doc_id, heads, rows)?),
        }
    }
    Ok(read)
}
