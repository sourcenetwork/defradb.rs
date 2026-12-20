//! The missing region of a DAG fetch: the part of the wanted closure that
//! lies outside the closures of the merged blocks the receiver names.
//!
//! A document's composite blocks form its spine: each links its previous
//! composites through `heads`, at a priority one above the highest of them,
//! and carries the blocks of its own update (field blocks, its signature) as
//! attachments. A field block's own `heads` reach older field blocks, which
//! are attachments of older composites. So the receiver lacks exactly the
//! composites below the wanted ones that no held composite reaches, plus
//! their attachments.
//!
//! The walk pops spine blocks highest priority first. A held composite
//! passes "held" to the composites it links; a wanted one is served with its
//! attachments and passes "wanted" on, unless the block is already held.
//! Every composite a block links has a lower priority, so a block's colour
//! is final before it is popped. The walk ends when nothing wanted is left.
//!
//! Only a document's spine is walked this way. A wanted block that is not a
//! composite (a branchable collection's block, whose heads are collection
//! blocks and whose document composite is a plain link) takes the depth-cut
//! closure instead, which holds no have back.
//!
//! The receiver may also name present blocks: blocks it holds without their
//! closures, such as heads gossip stored before their history arrived. A
//! present block is never sent, on either path, but the walk goes through it
//! as wanted, so the history below it is still served. A request with presents
//! and no held have takes the depth-cut fallback when a finite `max_depth` is
//! set (always on the wire); with none it walks the spine, every block wanted.

use std::collections::BinaryHeap;

use blockstore::Blockstore;
use bytes::Bytes;
use cid::Cid;
use defra_core::{Block, CrdtDelta};
use rapidhash::{RapidHashMap, RapidHashSet};

use super::{
    collect_dag_blocks_within_excluding, extract_links, CarCollectOutcome, CAR_MAX_BLOCKS,
    CAR_MAX_BYTES, CAR_MAX_REPLY_BYTES,
};
use crate::error::{Error, Result};

/// The most have CIDs a responder reads from one request.
pub const MAX_HAVE_CIDS: usize = 16;

/// The most present CIDs a responder reads from one request.
pub const MAX_PRESENT_CIDS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Colour {
    Held,
    Wanted,
}

/// What the walk needs from a block's bytes.
struct Shape {
    priority: u64,
    spine: bool,
    heads: Vec<Cid>,
    attachments: Vec<Cid>,
}

impl Shape {
    fn of(data: &[u8]) -> Self {
        let links = extract_links(data);
        let Ok(block) = Block::from_dag_cbor(data) else {
            return Self {
                priority: 0,
                spine: false,
                heads: Vec::new(),
                attachments: links,
            };
        };
        let heads = block.heads.unwrap_or_default();
        let attachments = links
            .into_iter()
            .filter(|cid| !heads.contains(cid))
            .collect();
        Self {
            priority: block.delta.priority(),
            spine: matches!(block.delta, CrdtDelta::Composite(_)),
            heads,
            attachments,
        }
    }
}

struct Entry {
    colour: Colour,
    /// A wanted CID a held block links: served, but its closure is held.
    held_below: bool,
    popped: bool,
    data: Bytes,
    shape: Shape,
}

#[derive(Default)]
struct Walk {
    entries: RapidHashMap<Cid, Entry>,
    queue: BinaryHeap<(u64, Cid)>,
    pending_wanted: usize,
    held_reads: usize,
    held_bytes: usize,
    total_bytes: usize,
    pending_reply: usize,
    served: RapidHashSet<Cid>,
    served_reply: usize,
    wants: RapidHashSet<Cid>,
    present: RapidHashSet<Cid>,
    outcome: CarCollectOutcome,
}

impl Walk {
    fn insert(&mut self, cid: Cid, data: Bytes, colour: Colour) {
        let shape = Shape::of(&data);
        let present = self.present.contains(&cid);
        self.queue.push((shape.priority, cid));
        if colour == Colour::Wanted {
            self.pending_wanted += 1;
            if !present {
                self.pending_reply += 1;
            }
        }
        self.entries.insert(
            cid,
            Entry {
                colour,
                held_below: false,
                popped: false,
                // Present blocks are never sent; keep only their shape so up
                // to MAX_PRESENT_CIDS of them do not stay resident.
                data: if present { Bytes::new() } else { data },
                shape,
            },
        );
    }

    fn room(&mut self, present: bool) -> bool {
        if present {
            return true;
        }
        if self.served_reply + self.pending_reply >= CAR_MAX_BLOCKS {
            self.outcome.truncated_by_blocks = true;
            return false;
        }
        true
    }

    async fn read_wanted(
        &mut self,
        blockstore: &dyn Blockstore,
        cid: &Cid,
    ) -> Result<Option<Bytes>> {
        let present = self.present.contains(cid);
        let remaining = if present {
            CAR_MAX_REPLY_BYTES
        } else {
            CAR_MAX_REPLY_BYTES - self.total_bytes
        };
        let data = self.outcome.read_block(blockstore, cid, remaining).await?;
        if let Some(data) = &data {
            if !present {
                self.total_bytes += data.len();
            }
        }
        Ok(data)
    }

    async fn mark_held(&mut self, blockstore: &dyn Blockstore, cid: Cid) -> Result<()> {
        let present = self.present.contains(&cid);
        if let Some(entry) = self.entries.get_mut(&cid) {
            if entry.colour == Colour::Wanted && !entry.popped {
                if self.wants.contains(&cid) {
                    entry.held_below = true;
                } else {
                    entry.colour = Colour::Held;
                    self.pending_wanted -= 1;
                    if !present {
                        self.pending_reply -= 1;
                        self.total_bytes -= entry.data.len();
                    }
                }
            }
            return Ok(());
        }
        if self.held_reads >= CAR_MAX_BLOCKS {
            return Ok(());
        }
        let size = blockstore.get_size(&cid).await.map_err(|e| {
            Error::BlockstoreError(format!("failed to get block size {}: {}", cid, e))
        })?;
        let Some(size) = size else {
            return Ok(());
        };
        // Held reads stay under the classification bound even though they are
        // not part of the reply, keeping their memory separate from the reply.
        if self.held_bytes + size > CAR_MAX_BYTES {
            return Ok(());
        }
        self.held_reads += 1;
        let data = blockstore
            .get(&cid)
            .await
            .map_err(|e| Error::BlockstoreError(format!("failed to get block {}: {}", cid, e)))?;
        if let Some(data) = data {
            self.held_bytes += data.len();
            self.insert(cid, data, Colour::Held);
        }
        Ok(())
    }

    async fn mark_wanted(&mut self, blockstore: &dyn Blockstore, cid: Cid) -> Result<()> {
        if self.entries.contains_key(&cid) || self.served.contains(&cid) {
            return Ok(());
        }
        let present = self.present.contains(&cid);
        if !self.room(present) {
            return Ok(());
        }
        if let Some(data) = self.read_wanted(blockstore, &cid).await? {
            self.insert(cid, data, Colour::Wanted);
        }
        Ok(())
    }

    /// A present block is walked as served but never sent.
    fn serve(&mut self, cid: Cid, data: Bytes) {
        if !self.served.insert(cid) {
            return;
        }
        if !self.present.contains(&cid) {
            self.served_reply += 1;
            self.outcome.blocks.push((cid, data));
        }
    }

    /// Serve a wanted block's attachments and theirs, never their `heads`.
    async fn serve_attachments(
        &mut self,
        blockstore: &dyn Blockstore,
        roots: Vec<Cid>,
    ) -> Result<()> {
        let mut stack = roots;
        while let Some(cid) = stack.pop() {
            if self.entries.contains_key(&cid) || self.served.contains(&cid) {
                continue;
            }
            let present = self.present.contains(&cid);
            if !self.room(present) {
                continue;
            }
            let Some(data) = self.read_wanted(blockstore, &cid).await? else {
                continue;
            };
            stack.extend(Shape::of(&data).attachments);
            self.serve(cid, data);
        }
        Ok(())
    }
}

/// Collect the part of the closure below `wants` that is outside the closures
/// of `haves`, under the same caps as [`super::collect_dag_blocks_within`].
///
/// A wanted CID is always served, even when a have reaches it: the receiver
/// asked for it because it lacks it, unless it names it present. A present
/// block is never served. With no have this responder holds, or with a wanted
/// block that is not a composite, the walk falls back to
/// [`super::collect_dag_blocks_within`] with `max_depth`, less the present blocks;
/// so does a request with no held have that sets a finite `max_depth`.
pub async fn collect_missing_region(
    blockstore: &dyn Blockstore,
    wants: &[Cid],
    haves: &[Cid],
    present: &[Cid],
    max_depth: Option<u32>,
) -> Result<CarCollectOutcome> {
    let mut walk = Walk {
        present: present.iter().take(MAX_PRESENT_CIDS).copied().collect(),
        ..Walk::default()
    };
    for have in haves.iter().take(MAX_HAVE_CIDS) {
        walk.mark_held(blockstore, *have).await?;
    }
    // With no have held here, the spine walk would serve the whole closure
    // below every wanted block; a caller's max_depth still bounds it, so use
    // the depth-cut fallback (which also leaves present blocks out). Haves
    // ignore max_depth by contract.
    if walk.entries.is_empty() && (walk.present.is_empty() || max_depth.is_some()) {
        return fallback(blockstore, wants, &walk.present, max_depth).await;
    }
    for want in wants {
        if !walk.wants.insert(*want) {
            continue;
        }
        let present = walk.present.contains(want);
        if !walk.room(present) {
            continue;
        }
        if let Some(data) = walk.read_wanted(blockstore, want).await? {
            let named_held = walk.entries.remove(want).is_some();
            walk.insert(*want, data, Colour::Wanted);
            if let Some(entry) = walk.entries.get_mut(want) {
                if !entry.shape.spine {
                    return fallback(blockstore, wants, &walk.present, max_depth).await;
                }
                entry.held_below = named_held;
            }
        }
    }

    while walk.pending_wanted > 0 {
        let Some((_, cid)) = walk.queue.pop() else {
            break;
        };
        let Some(entry) = walk.entries.get_mut(&cid) else {
            continue;
        };
        if entry.popped {
            continue;
        }
        entry.popped = true;
        let colour = entry.colour;
        let held_below = entry.held_below;
        let spine = entry.shape.spine;
        let heads = entry.shape.heads.clone();
        let present = walk.present.contains(&cid);
        match colour {
            Colour::Held => {
                if spine {
                    for head in heads {
                        walk.mark_held(blockstore, head).await?;
                    }
                }
            }
            Colour::Wanted => {
                walk.pending_wanted -= 1;
                if !present {
                    walk.pending_reply -= 1;
                }
                let data = entry.data.clone();
                let attachments = entry.shape.attachments.clone();
                walk.serve(cid, data);
                walk.serve_attachments(blockstore, attachments).await?;
                if spine {
                    for head in heads {
                        if held_below {
                            walk.mark_held(blockstore, head).await?;
                        } else {
                            walk.mark_wanted(blockstore, head).await?;
                        }
                    }
                }
            }
        }
    }
    Ok(walk.outcome)
}

/// The depth-cut closure below `wants`, less the blocks the receiver names
/// present.
async fn fallback(
    blockstore: &dyn Blockstore,
    wants: &[Cid],
    present: &RapidHashSet<Cid>,
    max_depth: Option<u32>,
) -> Result<CarCollectOutcome> {
    collect_dag_blocks_within_excluding(blockstore, wants, max_depth, Some(present)).await
}

#[cfg(test)]
#[path = "../../../tests/unit/car_region.rs"]
mod tests;
