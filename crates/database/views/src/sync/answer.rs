//! The responder's side of a view pull: the answer names only the definition
//! the node serves, its view-level tree's root and entry count
//! (`defra.view.sync.pull.answer_definition`), and the blocks it then serves
//! are only that definition's view blocks.

use cid::Cid;
use datastore::NamespaceView;
use defra_core::view_block::{GroupHeader, ItemPlace};

use crate::error::{Error, Result};
use crate::single::entry_count;
use crate::tree::{served_tree, ServedTree};

/// What a node that serves a definition of the view answers a pull with.
pub struct PullAnswer {
    /// The view CID of the definition it serves.
    pub definition: Cid,
    /// The serving generation's entry count, from `h/vn/`.
    pub count: u64,
    /// The serving generation's view-level tree.
    pub tree: ServedTree,
}

/// The answer to a pull of the view `view`, from snapshot reads: `None`
/// while the node serves no generation of it, as a view-only peer before its
/// first switch completes, or a node building it for the first time or for
/// the first time as view blocks.
pub async fn pull_answer(headstore: &NamespaceView, view: u32) -> Result<Option<PullAnswer>> {
    let Some(tree) = served_tree(headstore, view).await? else {
        return Ok(None);
    };
    let definition = Cid::try_from(tree.generation.version_id.as_str())
        .map_err(|_| Error::ViewDefinitionCid(tree.generation.version_id.clone()))?;
    let count = entry_count(headstore, view, tree.generation.id).await?;
    Ok(Some(PullAnswer {
        definition,
        count: u64::try_from(count).unwrap_or(0),
        tree,
    }))
}

/// What reading view blocks does at one that is not a block of the view, or
/// that the node lacks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OtherBlock {
    /// Ends the read there, as a peer's request is answered
    /// (`defra.view.sync.pull.request_cost`).
    Ends,
    /// Answers `None` for it and goes on.
    Skipped,
}

/// The bytes of each of `cids` that is a view block of `definition`, a group
/// header or a view item, in order; `None` for any other block or one the
/// node lacks, so a pull never reads anything else of the blockstore. Stops
/// after the block that brings the bytes read, of every block, to `limit`, and
/// at any other block when `other` says so, so the answer may be shorter than
/// `cids` (`proofs/lean/ViewPullWindow.lean`).
pub async fn served_blocks(
    blockstore: &NamespaceView,
    definition: &Cid,
    cids: &[Cid],
    limit: usize,
    other: OtherBlock,
) -> Result<Vec<Option<Vec<u8>>>> {
    let mut blocks = Vec::with_capacity(cids.len());
    let mut read = 0;
    for cid in cids {
        if read >= limit && !blocks.is_empty() {
            break;
        }
        let Some(bytes) = blockstore.get(&cid.to_bytes()).await? else {
            if other == OtherBlock::Ends {
                break;
            }
            blocks.push(None);
            continue;
        };
        read += bytes.len();
        let of_view = GroupHeader::accept(&bytes)
            .map(|header| header.view == *definition)
            .or_else(|_| ItemPlace::of(&bytes).map(|item| item.view == *definition))
            .unwrap_or(false);
        if !of_view && other == OtherBlock::Ends {
            break;
        }
        blocks.push(of_view.then(|| bytes.to_vec()));
    }
    Ok(blocks)
}
