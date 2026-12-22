//! One source document's group of a Single view: its outputs, and the group
//! version a build writes for them (`ViewMemberLeaf`, `ViewBlockEncoding`).

use cid::Cid;
use defra_core::doc_id::ParsedDocId;
use defra_core::view_block::{
    DocIdBytes, GroupHeader, GroupKey, GroupingId, OutputDocument, ReadHeads, ViewItem,
};

use super::member::MemberTree;
use crate::error::{Error, Result};

/// A source document with output: its docID, the heads of the fields the
/// view reads, and its outputs as the cache stores them, in output order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceGroup {
    /// The source document's docID.
    pub doc_id: String,
    /// Its docID's 16 UUID bytes: the group's key and its member tree key.
    pub doc: DocIdBytes,
    /// The heads of the fields the view reads.
    pub heads: ReadHeads,
    /// Its outputs, each the view's JSON object as bytes.
    pub rows: Vec<Vec<u8>>,
}

impl SourceGroup {
    /// The group of the document `doc_id`.
    pub fn new(doc_id: String, heads: ReadHeads, rows: Vec<Vec<u8>>) -> Result<Self> {
        let doc = *ParsedDocId::from_string(&doc_id)
            .map_err(|_| Error::SourceDocId(doc_id.clone()))?
            .uuid()
            .as_bytes();
        Ok(Self {
            doc_id,
            doc,
            heads,
            rows,
        })
    }

    /// The group's key: one source document.
    pub fn key(&self) -> GroupKey {
        GroupKey::Source(self.doc)
    }

    /// The group's grouping ID.
    pub fn grouping_id(&self) -> GroupingId {
        self.key().grouping_id()
    }

    /// The group's member tree: one leaf, this document's.
    pub async fn member_tree(&self) -> Result<MemberTree> {
        MemberTree::build(&[(self.doc, &self.heads)]).await
    }

    /// The version of this group under the view definition `view` that
    /// follows `parents`, each a head's CID and priority: a root at priority
    /// 1 when there are none.
    pub fn version(
        &self,
        view: Cid,
        members: MemberTree,
        parents: &[(Cid, u64)],
    ) -> Result<GroupVersion> {
        let header = GroupHeader {
            kind: u64::from(self.key().kind().tag()),
            key: self.key().key_bytes(),
            priority: parents
                .iter()
                .map(|(_, priority)| *priority)
                .max()
                .unwrap_or(0)
                + 1,
            count: self.rows.len() as u64,
            parents: parents.iter().map(|(cid, _)| *cid).collect(),
            root: members.root,
            view,
        };
        let (header_bytes, header_cid) = header.encode_with_cid()?;
        let mut blocks = members.nodes;
        blocks.push((header_cid, header_bytes));
        let items = self.items(header_cid, view)?;
        let item_cids = items.iter().map(|(cid, _)| *cid).collect();
        blocks.extend(items);
        Ok(GroupVersion {
            header_cid,
            priority: header.priority,
            items: item_cids,
            blocks,
        })
    }

    /// The view items of the version whose header is `header_cid`, one per
    /// output in output order, each its CID and its encoding.
    pub fn items(&self, header_cid: Cid, view: Cid) -> Result<Vec<(Cid, Vec<u8>)>> {
        self.rows
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let json: serde_json::Value =
                    serde_json::from_slice(row).map_err(Error::SerializeItem)?;
                let item = ViewItem {
                    group: header_cid,
                    index: index as u64,
                    output: OutputDocument::from_json(&json)?,
                    view,
                };
                let (bytes, cid) = item.encode_with_cid()?;
                Ok((cid, bytes))
            })
            .collect()
    }
}

/// A group version ready to write: its header's CID and priority, and every
/// block it adds, member tree nodes, header and view items, by CID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupVersion {
    /// The header's CID: the version's name in the group head key.
    pub header_cid: Cid,
    /// The header's priority.
    pub priority: u64,
    /// Its view items' CIDs, by output index.
    pub items: Vec<Cid>,
    /// The blocks to store: each CID with its bytes.
    pub blocks: Vec<(Cid, Vec<u8>)>,
}

impl GroupVersion {
    /// What a push of this version carries: its header and its items, in
    /// output-index order (`defra.view.sync.push`).
    pub fn pushed(&self) -> crate::sync::PushedBlocks {
        let block = |cid: &Cid| {
            self.blocks
                .iter()
                .find(|(held, _)| held == cid)
                .map(|(_, bytes)| bytes.clone())
                .unwrap_or_default()
        };
        crate::sync::PushedBlocks {
            header: block(&self.header_cid),
            items: self.items.iter().map(block).collect(),
            deferred: false,
        }
    }
}
