//! A document history whose links break the key order: a block merged from a
//! peer keeps the priority it came with and nothing checks it, so a head may
//! carry a priority no lower than its block's. Such a history is walked
//! whole, holding every CID and what it names (never its bytes), and written
//! links-first: every block after the blocks it names.

use cid::Cid;
use defra_core::block::Block;
use rapidhash::{RapidHashMap, RapidHashSet};

use super::blocks::Blocks;
use super::document::{Facts, WALK_SLICE};
use crate::backup::BackupError;

/// What walking the history whole found.
pub(super) enum Unordered {
    /// Every block, each after the blocks it names.
    Whole(Vec<Cid>),
    /// Some block or signature is not on the node.
    Pruned,
}

/// Walks the history `heads` reach, reading each block once and noting it
/// in `facts`, and orders it links-first from `heads` in CID order.
pub(super) async fn walk(
    blocks: &Blocks,
    heads: &[Cid],
    carried: Option<&RapidHashSet<Cid>>,
    facts: &mut Facts,
) -> crate::Result<Unordered> {
    let mut children: RapidHashMap<Cid, Vec<Cid>> = RapidHashMap::default();
    // Each CID with whether it is a signature leaf, which names nothing.
    let mut pending: Vec<(Cid, bool)> = heads.iter().map(|head| (*head, false)).collect();
    let mut read = 0usize;
    while let Some((cid, signature)) = pending.pop() {
        if children.contains_key(&cid) {
            continue;
        }
        // A block the parent holds is old: not carried, and its links, which
        // the parent holds too, are not read.
        if carried.is_some_and(|carried| !carried.contains(&cid)) {
            children.insert(cid, Vec::new());
            continue;
        }
        read += 1;
        if read.is_multiple_of(WALK_SLICE) {
            workers::yield_now().await;
        }
        let Some(bytes) = blocks.block(&cid).await? else {
            return Ok(Unordered::Pruned);
        };
        if signature {
            children.insert(cid, Vec::new());
            continue;
        }
        let block = Block::from_dag_cbor(&bytes).map_err(|_| BackupError::UndecodableBlock(cid))?;
        facts.note(blocks, cid, &block).await?;
        let mut named = block.all_links();
        pending.extend(named.iter().rev().map(|link| (*link, false)));
        if let Some(signature) = block.signature {
            if carried.is_none_or(|carried| carried.contains(&signature)) {
                pending.push((signature, true));
                named.push(signature);
            }
        }
        children.insert(cid, named);
    }
    Ok(Unordered::Whole(links_first(&children, heads).await))
}

/// Every block after the blocks it names, by a walk from `heads` in CID
/// order that writes a block once all its children are written. It yields
/// every [`WALK_SLICE`] steps of the walk, descending as well as ascending,
/// so a history of any shape yields its worker as the house rule asks.
async fn links_first(children: &RapidHashMap<Cid, Vec<Cid>>, heads: &[Cid]) -> Vec<Cid> {
    let mut roots = heads.to_vec();
    roots.sort();
    let mut order = Vec::with_capacity(children.len());
    let mut done: RapidHashSet<Cid> = RapidHashSet::default();
    let mut stack: Vec<(Cid, usize)> = Vec::new();
    // Every step of the walk, descending or ascending: a chain descends as
    // many blocks as it holds, and only counting pushes would let it run
    // that long without yielding.
    let mut steps = 0usize;
    for root in roots {
        if done.contains(&root) || !children.contains_key(&root) {
            continue;
        }
        stack.push((root, 0));
        while let Some((cid, next)) = stack.last_mut() {
            steps += 1;
            if steps.is_multiple_of(WALK_SLICE) {
                workers::yield_now().await;
            }
            match children[cid].get(*next) {
                Some(child) => {
                    *next += 1;
                    let child = *child;
                    if !done.contains(&child) && children.contains_key(&child) {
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

#[cfg(test)]
mod tests {
    use cid::multihash::Multihash;
    use sha2::Digest as _;

    use super::*;

    fn cid(n: u64) -> Cid {
        let digest = sha2::Sha256::digest(n.to_le_bytes());
        Cid::new_v1(0x71, Multihash::wrap(0x12, &digest).unwrap())
    }

    /// A peer's block whose head carries a higher priority than it breaks the
    /// key order: the history is written links-first, each block after its head.
    #[test]
    fn a_head_above_its_block_is_written_after_its_head() {
        let (genesis, head, block) = (cid(1), cid(2), cid(3));
        let mut children = RapidHashMap::default();
        children.insert(genesis, Vec::new());
        children.insert(head, vec![genesis]);
        children.insert(block, vec![head]);
        assert_eq!(
            workers::block_on(links_first(&children, &[block])).unwrap(),
            vec![genesis, head, block]
        );
    }
}
