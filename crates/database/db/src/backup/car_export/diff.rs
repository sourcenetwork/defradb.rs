//! The blocks an incremental carries for one document
//! (`defra.backup.car.incremental.contents`): the new blocks the heads the
//! chain's last entry names do not reach, by a walk with two frontiers, the way
//! `git rev-list new ^old` orders commits (`proofs/tla/BackupIncremental.tla`,
//! `proofs/lean/BackupChain.lean`).
//!
//! One frontier starts at the heads now, one at the heads the chain names, and
//! each takes its highest-priority block first. The old frontier follows only
//! links, and every block it reaches is old. The new frontier takes a block the
//! old frontier has not reached, carries it, and follows its links; a block the
//! old frontier reached is dropped, its links being the old frontier's. The walk
//! ends when the new frontier is empty.
//!
//! The result is exact for this node's writes, whose links go to a lower
//! priority than the block: the old frontier never lags a block the new one
//! would reach first, so nothing the parent holds is carried again. A peer may
//! store a block at a priority no higher than its parent's; the old frontier can
//! then lag, and a block the parent holds is carried again. That is never a miss
//! (a block is old only once the old frontier reached it) and an import applies
//! it and changes nothing.
//!
//! Memory: the two frontiers and every block the old frontier reached, one
//! document's closure, never a history's or a chain's. The old frontier
//! advances only while its highest is at least the new one's, so it never walks
//! below the fork the two diverge at; what it reached before is kept, since a
//! re-pushed link needs it, but nothing past the document's own chain. A walk
//! yields after every [`WALK_SLICE`] blocks.

use cid::Cid;
use defra_core::block::Block;
use rapidhash::RapidHashSet;

use super::blocks::Blocks;
use crate::backup::BackupError;

/// How many blocks a walk reads between yields.
const WALK_SLICE: usize = 64;

/// The blocks `heads` reach that `parent_heads` do not, for one document: what
/// the incremental carries, its signatures and keys included. `None` when a
/// block either side names is not on the node: the history was pruned, which
/// the caller reports as `defra.backup.car.export.pruned` rather than as the
/// missing block the walk would name.
pub(super) async fn carried(
    blocks: &Blocks,
    heads: &[Cid],
    parent_heads: &[Cid],
) -> crate::Result<Option<RapidHashSet<Cid>>> {
    let mut diff = Diff::default();
    if !diff.seed_old(blocks, parent_heads).await? || !diff.seed_new(blocks, heads).await? {
        return Ok(None);
    }
    if !diff.run(blocks).await? {
        return Ok(None);
    }
    Ok(Some(diff.carried))
}

/// A frontier: the blocks a side has reached and not yet judged, by priority.
#[derive(Default)]
struct Frontier {
    /// Each with its priority: the highest is taken first, ties in CID order.
    /// A `BTreeSet` keeps the highest at its end and its own membership, so a
    /// push and a pop cost a tree walk, not a scan of every held block.
    held: std::collections::BTreeSet<(u64, Cid)>,
}

impl Frontier {
    fn push(&mut self, priority: u64, cid: Cid) {
        self.held.insert((priority, cid));
    }

    /// The highest-priority block, ties in CID order.
    fn pop(&mut self) -> Option<(u64, Cid)> {
        self.held.pop_last()
    }

    fn top(&self) -> Option<u64> {
        self.held.last().map(|(priority, _)| *priority)
    }
}

/// What a block read tells the walk.
struct Held {
    priority: u64,
    links: Vec<Cid>,
    signature: Option<Cid>,
    encryption: Option<Cid>,
}

/// The two frontiers of one document's diff, and what the old one reached.
#[derive(Default)]
struct Diff {
    new: Frontier,
    old: Frontier,
    /// Every block the old frontier reached: the chain's, by its links.
    reached: RapidHashSet<Cid>,
    /// Every block the old frontier has taken from it and expanded: an
    /// ancestor two children link is reached twice, and expanded once, so the
    /// work follows the parent's reachable blocks, not the paths between them
    /// (`defra.backup.car.incremental.contents`).
    expanded: RapidHashSet<Cid>,
    /// The blocks the incremental carries.
    carried: RapidHashSet<Cid>,
    /// The encryption keys the new frontier's blocks name, each carried after
    /// the walk unless the chain reached it.
    keys: RapidHashSet<Cid>,
}

impl Diff {
    /// Seeds the old frontier from the chain's heads for the document, `false`
    /// when the node no longer holds one.
    async fn seed_old(&mut self, blocks: &Blocks, heads: &[Cid]) -> crate::Result<bool> {
        for head in heads {
            let Some(held) = read(blocks, head).await? else {
                return Ok(false);
            };
            self.old.push(held.priority, *head);
        }
        Ok(true)
    }

    /// Seeds the new frontier from the heads now, `false` when the node no
    /// longer holds one.
    async fn seed_new(&mut self, blocks: &Blocks, heads: &[Cid]) -> crate::Result<bool> {
        for head in heads {
            let Some(held) = read(blocks, head).await? else {
                return Ok(false);
            };
            self.new.push(held.priority, *head);
        }
        Ok(true)
    }

    /// Walks both frontiers until the new one is empty, carrying every new
    /// block the old one has not reached. `false` when a block either frontier
    /// names is not on the node, which with any miss the walk meets is the
    /// history pruned (`defra.backup.car.export.pruned`).
    async fn run(&mut self, blocks: &Blocks) -> crate::Result<bool> {
        let mut seen = 0usize;
        while let Some(new_top) = self.new.top() {
            // The old frontier advances while its highest is at least the new
            // one's, so it marks the chain's blocks first.
            if self.old.top().is_some_and(|old_top| old_top >= new_top) {
                let Some((_, cid)) = self.old.pop() else {
                    continue;
                };
                if !self.expanded.insert(cid) {
                    continue;
                }
                self.reached.insert(cid);
                let Some(held) = read(blocks, &cid).await? else {
                    return Ok(false);
                };
                // A key a chain block names is the chain's too, so a changed
                // block naming the same key carries nothing new.
                if let Some(encryption) = held.encryption {
                    self.reached.insert(encryption);
                }
                for link in held.links {
                    self.reached.insert(link);
                    let Some(child) = read(blocks, &link).await? else {
                        return Ok(false);
                    };
                    // A field block may be reached before its expansion: its
                    // key is the chain's too, and recording it here keeps a new
                    // block naming the same key from treating it as new.
                    if let Some(encryption) = child.encryption {
                        self.reached.insert(encryption);
                    }
                    self.old.push(child.priority, link);
                }
            } else {
                let Some((_, cid)) = self.new.pop() else {
                    continue;
                };
                if self.reached.contains(&cid) {
                    continue;
                }
                let Some(held) = read(blocks, &cid).await? else {
                    return Ok(false);
                };
                let (links, signature) = (held.links, held.signature);
                self.carried.insert(cid);
                if let Some(signature) = signature {
                    self.carried.insert(signature);
                }
                // A key is a block the file must carry with the block that
                // decrypts with it, as the signature is, and the walk below
                // never follows it: it is a candidate here and carried after
                // the walk, once the old frontier has reached every block it
                // will (`Diff::keys`).
                if let Some(encryption) = held.encryption {
                    self.keys.insert(encryption);
                }
                for link in links {
                    if !self.reached.contains(&link) && !self.carried.contains(&link) {
                        let Some(child) = read(blocks, &link).await? else {
                            return Ok(false);
                        };
                        self.new.push(child.priority, link);
                    }
                }
            }
            seen += 1;
            if seen.is_multiple_of(WALK_SLICE) {
                workers::yield_now().await;
            }
        }
        // A key a new block names is the file's unless the chain already holds
        // it: the key a chain block names is reached with that block. Decided
        // here, not as each block is carried, because the parent a new block
        // names is reached only after the new block is carried, its priority
        // being lower (`defra.backup.car.incremental.contents`).
        for key in std::mem::take(&mut self.keys) {
            if !self.reached.contains(&key) {
                self.carried.insert(key);
            }
        }
        Ok(true)
    }
}

/// The block `cid`'s priority, links, signature and key, `None` when the node
/// no longer holds it. A signature is never read here: the block that names it
/// carries it without the walk following it.
///
/// A block the walk misses means the history was pruned, which the caller
/// reports as such: the block the heads reach is one the file must carry, and
/// the node held it when the chain was taken, so a miss is the document's older
/// commits having been removed (`defra.backup.car.export.pruned`).
async fn read(blocks: &Blocks, cid: &Cid) -> crate::Result<Option<Held>> {
    let Some(bytes) = blocks.block(cid).await? else {
        return Ok(None);
    };
    let block = Block::from_dag_cbor(&bytes).map_err(|_| BackupError::UndecodableBlock(*cid))?;
    Ok(Some(Held {
        priority: block.delta.priority(),
        links: block.all_links(),
        signature: block.signature,
        encryption: block.encryption,
    }))
}
