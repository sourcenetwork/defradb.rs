//! One document's history: every block its heads reach, and the order an
//! export writes them in (`proofs/lean/BackupEmissionOrder.lean`).
//!
//! The encryption blocks come first: they are leaves, and every block that
//! names one is written after them. The rest are sorted by key: priority,
//! then kind (a signature leaf before a field or immutable block before a
//! composite), then CID. That order writes every block after the blocks it
//! names as long as each link goes to a smaller key: a head to a lower
//! priority, a composite's field link to the same priority or lower, a
//! signature to the priority of the block it signs. Those facts hold for
//! the blocks this node writes, but a block merged from a peer keeps the
//! priority it came with and nothing checks it, so a history where a link
//! breaks them is written links-first by a walk instead, and its order stays
//! one an import can follow.
//!
//! Memory: one document's history is the unit an export holds. The check
//! walk holds its CIDs and keys; the write walk holds its bytes too, so each
//! block is read once per pass. Nothing outside one document is held, and
//! the walk yields after every [`WALK_SLICE`] blocks.

use std::collections::hash_map::Entry;

use bytes::Bytes;
use cid::Cid;
use defra_core::block::{Block, CrdtDelta, DocumentStatus};
use rapidhash::{RapidHashMap, RapidHashSet};

use super::blocks::Blocks;
use crate::backup::BackupError;

/// A signature leaf's kind rank.
const SIGNATURE: u8 = 0;
/// A field or immutable block's kind rank.
const FIELD: u8 = 1;
/// A composite's kind rank.
const COMPOSITE: u8 = 2;
/// How many blocks a walk reads between yields.
const WALK_SLICE: usize = 64;

/// One block of the history and what it names.
struct Node {
    priority: u64,
    rank: u8,
    /// Heads, field links and signature, in that order.
    children: Vec<Cid>,
    /// A composite that deletes the document.
    deletes: bool,
    /// Its bytes, when the walk keeps them.
    bytes: Option<Bytes>,
}

/// A document's whole history, with its bytes when the walk kept them.
pub(super) struct History {
    nodes: RapidHashMap<Cid, Node>,
    /// The encryption blocks its blocks name, in CID order, with their bytes
    /// when the walk kept them.
    pub encryptions: Vec<(Cid, Option<Bytes>)>,
    /// The first composite: the one with no heads.
    pub genesis: Option<Cid>,
}

/// What walking a document's history found.
pub(super) enum Walk {
    /// Every block is on the node.
    Whole(History),
    /// Some block or signature is not: the history was pruned.
    Pruned,
    /// Every block is, but an encryption block one names is not: the
    /// document's keys are missing.
    MissingKeys,
}

/// Whether a walk keeps the blocks' bytes for writing them.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Keep {
    /// Only CIDs and keys: the check pass.
    Keys,
    /// Bytes too: the write pass.
    Bytes,
}

/// Walks the history `heads` reach, reading each block once.
pub(super) async fn walk(blocks: &Blocks, heads: &[Cid], keep: Keep) -> crate::Result<Walk> {
    let kept = |bytes: Bytes| (keep == Keep::Bytes).then_some(bytes);
    let mut nodes: RapidHashMap<Cid, Node> = RapidHashMap::default();
    let mut encryptions: RapidHashMap<Cid, Option<Bytes>> = RapidHashMap::default();
    let mut missing_keys = false;
    let mut genesis: Option<Cid> = None;
    let mut pending: Vec<Cid> = heads.to_vec();
    let mut read = 0usize;
    while let Some(cid) = pending.pop() {
        if nodes.contains_key(&cid) {
            continue;
        }
        read += 1;
        if read.is_multiple_of(WALK_SLICE) {
            workers::yield_now().await;
        }
        let Some(bytes) = blocks.block(&cid).await? else {
            return Ok(Walk::Pruned);
        };
        let block = Block::from_dag_cbor(&bytes).map_err(|_| BackupError::UndecodableBlock(cid))?;
        let priority = block.delta.priority();
        let (rank, deletes) = match &block.delta {
            CrdtDelta::Composite(delta) => {
                (COMPOSITE, delta.status == DocumentStatus::Deleted as u8)
            }
            CrdtDelta::Collection(_) => (COMPOSITE, false),
            _ => (FIELD, false),
        };
        let heads = block.heads.as_deref().unwrap_or_default();
        if rank == COMPOSITE && heads.is_empty() && genesis.is_none_or(|first| cid < first) {
            genesis = Some(cid);
        }
        let mut children = block.all_links();
        if let Some(encryption) = block.encryption {
            if let Entry::Vacant(slot) = encryptions.entry(encryption) {
                match blocks.encryption(&encryption).await? {
                    Some(bytes) => {
                        slot.insert(kept(bytes));
                    }
                    None => missing_keys = true,
                }
            }
        }
        if let Some(signature) = block.signature {
            match nodes.get_mut(&signature) {
                Some(leaf) => leaf.priority = leaf.priority.min(priority),
                None => {
                    let Some(leaf) = blocks.block(&signature).await? else {
                        return Ok(Walk::Pruned);
                    };
                    nodes.insert(
                        signature,
                        Node {
                            priority,
                            rank: SIGNATURE,
                            children: Vec::new(),
                            deletes: false,
                            bytes: kept(leaf),
                        },
                    );
                }
            }
            children.push(signature);
        }
        pending.extend(children.iter().rev().copied());
        nodes.insert(
            cid,
            Node {
                priority,
                rank,
                children,
                deletes,
                bytes: kept(bytes),
            },
        );
    }
    if missing_keys {
        return Ok(Walk::MissingKeys);
    }
    let mut encryptions: Vec<(Cid, Option<Bytes>)> = encryptions.into_iter().collect();
    encryptions.sort_by_key(|(cid, _)| *cid);
    Ok(Walk::Whole(History {
        nodes,
        encryptions,
        genesis,
    }))
}

impl History {
    /// Whether any block names an encryption block.
    pub fn has_keys(&self) -> bool {
        !self.encryptions.is_empty()
    }

    /// The bytes of the block `cid`, when the walk kept them.
    pub fn bytes(&self, cid: &Cid) -> Option<&Bytes> {
        self.nodes.get(cid).and_then(|node| node.bytes.as_ref())
    }

    /// The order the history's blocks, its encryption blocks aside, are
    /// written in, from the oldest up. `heads` are the document's heads.
    pub fn order(&self, heads: &[Cid]) -> Vec<Cid> {
        match self.links_go_down() {
            true => {
                let mut sorted: Vec<Cid> = self.nodes.keys().copied().collect();
                sorted.sort_by_key(|cid| self.key(cid));
                sorted
            }
            false => self.links_first(heads),
        }
    }

    /// The composites among `heads` that delete the document, and their
    /// signatures: what a chunk document's deletes are.
    pub fn deletes(&self, heads: &[Cid]) -> RapidHashSet<Cid> {
        let mut found = RapidHashSet::default();
        for head in heads {
            let Some(node) = self.nodes.get(head) else {
                continue;
            };
            if node.deletes {
                found.insert(*head);
                found.extend(
                    node.children
                        .iter()
                        .filter(|child| {
                            self.nodes
                                .get(child)
                                .is_some_and(|leaf| leaf.rank == SIGNATURE)
                        })
                        .copied(),
                );
            }
        }
        found
    }

    fn key(&self, cid: &Cid) -> (u64, u8, Cid) {
        let node = &self.nodes[cid];
        (node.priority, node.rank, *cid)
    }

    /// Whether every link goes from a block to one with a smaller key, so the
    /// sort writes every block after the blocks it names.
    fn links_go_down(&self) -> bool {
        self.nodes.iter().all(|(cid, node)| {
            let parent = self.key(cid);
            node.children.iter().all(|child| self.key(child) < parent)
        })
    }

    /// Every block after the blocks it names, by a walk from `heads` in CID
    /// order that writes a block once all its children are written.
    fn links_first(&self, heads: &[Cid]) -> Vec<Cid> {
        let mut roots = heads.to_vec();
        roots.sort();
        let mut order = Vec::with_capacity(self.nodes.len());
        let mut done: RapidHashSet<Cid> = RapidHashSet::default();
        let mut stack: Vec<(Cid, usize)> = Vec::new();
        for root in roots {
            if done.contains(&root) || !self.nodes.contains_key(&root) {
                continue;
            }
            stack.push((root, 0));
            while let Some((cid, next)) = stack.last_mut() {
                let node = &self.nodes[cid];
                match node.children.get(*next) {
                    Some(child) => {
                        *next += 1;
                        let child = *child;
                        if !done.contains(&child) && self.nodes.contains_key(&child) {
                            stack.push((child, 0));
                        }
                    }
                    None => {
                        let cid = *cid;
                        stack.pop();
                        if done.insert(cid) {
                            order.push(cid);
                        }
                    }
                }
            }
        }
        order
    }
}

#[cfg(test)]
mod tests {
    use cid::multihash::Multihash;
    use sha2::Digest as _;

    use super::*;

    fn cid(n: u64) -> Cid {
        let digest = sha2::Sha256::digest(n.to_le_bytes());
        Cid::new_v1(0x71, Multihash::wrap(0x12, &digest).unwrap())
    }

    fn composite(priority: u64, children: Vec<Cid>) -> Node {
        Node {
            priority,
            rank: COMPOSITE,
            children,
            deletes: false,
            bytes: None,
        }
    }

    /// A peer's block whose head carries a higher priority than it breaks the
    /// key order: the sort would write the block before its head, so the
    /// history is written links-first instead.
    #[test]
    fn a_head_above_its_block_is_written_links_first() {
        let (genesis, head, block) = (cid(1), cid(2), cid(3));
        let mut nodes = RapidHashMap::default();
        nodes.insert(genesis, composite(1, Vec::new()));
        nodes.insert(head, composite(7, vec![genesis]));
        nodes.insert(block, composite(5, vec![head]));
        let history = History {
            nodes,
            encryptions: Vec::new(),
            genesis: Some(genesis),
        };
        assert!(!history.links_go_down());
        assert_eq!(history.order(&[block]), vec![genesis, head, block]);
    }
}
