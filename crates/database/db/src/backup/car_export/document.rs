//! One document's history: every block its heads reach, and the order an
//! export writes them in (`proofs/lean/BackupEmissionOrder.lean`).
//!
//! The encryption blocks come first: they are leaves, and every block that
//! names one is written after them. The rest are written by key: priority,
//! then kind (a signature leaf before a field or immutable block before a
//! composite), then CID. That order writes every block after the blocks it
//! names as long as each link goes to a smaller key: a head to a lower
//! priority, a composite's field link to the same priority or lower, a
//! signature to the priority of the block it signs. Those facts hold for
//! the blocks this node writes, but a block merged from a peer keeps the
//! priority it came with and nothing checks it, so a history where a link
//! breaks them is written links-first instead ([`super::unordered`]).
//!
//! Memory (`defra.backup.car.export.long_history`): a history grows with
//! every update, so it is never held whole. As every link goes to a smaller
//! key, a walk from the heads that always expands the block with the
//! highest key it holds meets the blocks in exactly the reverse of the
//! written order, and holds only the blocks between (its frontier: about one
//! per field and branch). The first walk checks the history and keeps a
//! checkpoint every [`segment_blocks`] blocks or [`SEGMENT_BYTES`] bytes or
//! so: the frontier at a priority boundary, from which every block of that
//! priority or lower is reachable. The write takes the segments from the
//! lowest up, each walked again from its checkpoint and written reversed
//! (`proofs/tla/BackupHistorySegments.tla`): one segment's bytes and the
//! checkpoints are what it holds: about the square root of the history
//! times its width, and at most a few megabytes of block bytes. A history
//! of at most [`HELD_BLOCKS`] blocks and [`HELD_BYTES`] bytes, nearly every
//! one, is written from the bytes the first walk read. A walk yields after
//! every [`WALK_SLICE`] blocks.

use std::collections::{BTreeMap, BTreeSet};

use bytes::Bytes;
use cid::Cid;
use defra_core::block::{Block, CrdtDelta, DocumentStatus};
use rapidhash::RapidHashSet;

use super::blocks::Blocks;
use super::dag::segment_blocks;
use super::unordered::{self, Unordered};
use crate::backup::BackupError;

/// A signature leaf's kind rank.
const SIGNATURE: u8 = 0;
/// A field or immutable block's kind rank.
const FIELD: u8 = 1;
/// A composite's kind rank.
const COMPOSITE: u8 = 2;
/// How many blocks a walk reads between yields.
pub(super) const WALK_SLICE: usize = 64;
/// Blocks a history may have to be written from its first walk's bytes.
pub(super) const HELD_BLOCKS: usize = 1024;
/// Bytes a history may have to be written from its first walk's bytes.
pub(super) const HELD_BYTES: usize = 4 << 20;
/// Bytes of blocks after which the first walk keeps a checkpoint, at the
/// next priority, however few blocks they are.
const SEGMENT_BYTES: usize = 4 << 20;

/// Where a block is written: priority, kind rank, CID.
type Key = (u64, u8, Cid);

/// What walking a document's history found.
pub(super) enum Walk {
    /// Every block is on the node.
    Whole(Walked),
    /// Some block or signature is not: the history was pruned.
    Pruned,
    /// Every block is, but an encryption block one names is not: the
    /// document's keys are missing.
    MissingKeys,
}

/// A whole history: its encryption blocks, its first composite, and how
/// its other blocks are written.
pub(super) struct Walked {
    /// The encryption blocks its blocks name, in CID order.
    pub encryptions: Vec<Cid>,
    /// The first composite: the one with no heads.
    pub genesis: Option<Cid>,
    pub shape: Shape,
}

/// How a history's blocks, its encryption blocks aside, are written.
pub(super) enum Shape {
    /// Every block with its bytes, oldest first.
    Held(Vec<(Cid, Bytes)>),
    /// Checkpoints, the highest first: written by [`segment`], the lowest
    /// segment first.
    Segmented(Vec<Checkpoint>),
    /// Every block, each after the blocks it names: a history whose links
    /// break the key order.
    Unordered(Vec<Cid>),
}

/// Whether a walk keeps the blocks' bytes for writing them.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Keep {
    /// Only keys: the check pass.
    Keys,
    /// Bytes too, while the history is small: the write pass.
    Bytes,
}

/// Where a segment starts: every block of priority `top` or lower is
/// reachable from `frontier`. A checkpoint falls between two priorities, so
/// it holds no signature: a signature is held only once the block it signs,
/// of the same priority, is expanded.
pub(super) struct Checkpoint {
    top: u64,
    frontier: Vec<Cid>,
}

/// A block the walk holds, read and not yet expanded.
struct Held {
    /// Heads and field links.
    links: Vec<Cid>,
    signature: Option<Cid>,
    size: usize,
    bytes: Option<Bytes>,
}

/// The blocks a walk holds, by key, each once.
#[derive(Default)]
struct Frontier {
    by_key: BTreeMap<Key, Held>,
    members: RapidHashSet<Cid>,
}

/// What a walk learns beyond the order: the encryption blocks, whether one
/// is missing, and the genesis.
#[derive(Default)]
pub(super) struct Facts {
    encryptions: BTreeSet<Cid>,
    /// The keys its blocks name that the node does not hold: a refusal only
    /// when the file would carry one (`Facts::walked`).
    missing: BTreeSet<Cid>,
    genesis: Option<Cid>,
}

impl Facts {
    /// Notes what the block `cid` tells: whether it is the genesis, and the
    /// encryption block it names, read once to see the node holds it.
    pub(super) async fn note(
        &mut self,
        blocks: &Blocks,
        cid: Cid,
        block: &Block,
    ) -> crate::Result<()> {
        if rank(block) == COMPOSITE
            && block.heads.as_deref().unwrap_or_default().is_empty()
            && self.genesis.is_none_or(|first| cid < first)
        {
            self.genesis = Some(cid);
        }
        if let Some(encryption) = block.encryption {
            if self.encryptions.insert(encryption)
                && blocks.encryption(&encryption).await?.is_none()
            {
                self.missing.insert(encryption);
            }
        }
        Ok(())
    }

    /// The walk's outcome: a key the file would carry and the node does not
    /// hold refuses it, a key the chain holds and the file skips does not
    /// (`defra.backup.car.export.keys`).
    fn walked(self, shape: Shape, carried: Option<&RapidHashSet<Cid>>) -> Walk {
        let written = |cid: &Cid| carried.is_none_or(|carried| carried.contains(cid));
        if self.missing.iter().any(written) {
            return Walk::MissingKeys;
        }
        Walk::Whole(Walked {
            encryptions: self.encryptions.into_iter().collect(),
            genesis: self.genesis,
            shape,
        })
    }
}

/// A block's kind rank: a composite, or a field or immutable block.
fn rank(block: &Block) -> u8 {
    match &block.delta {
        CrdtDelta::Composite(_) | CrdtDelta::Collection(_) => COMPOSITE,
        _ => FIELD,
    }
}

/// A link to a key no smaller than its block's: the order breaks.
struct Broken;

/// Why reading a block for the frontier stopped.
enum Miss {
    /// The node does not hold it.
    Absent,
    /// It breaks the key order.
    Broken,
}

impl Frontier {
    /// The highest priority held.
    fn top(&self) -> Option<u64> {
        self.by_key
            .last_key_value()
            .map(|((priority, ..), _)| *priority)
    }

    /// Takes the held block with the highest key.
    fn pop(&mut self) -> Option<(Key, Held)> {
        let (key, held) = self.by_key.pop_last()?;
        self.members.remove(&key.2);
        Some((key, held))
    }

    /// Reads the block `cid` and holds it, unless it is held already or
    /// `carried` says it is not this backup's (the parent holds it). One whose
    /// key is not below `below` breaks the order.
    async fn block(
        &mut self,
        blocks: &Blocks,
        cid: Cid,
        keep: bool,
        below: Option<&Key>,
        carried: Option<&RapidHashSet<Cid>>,
        facts: &mut Facts,
    ) -> crate::Result<Result<(), Miss>> {
        if self.members.contains(&cid) || carried.is_some_and(|carried| !carried.contains(&cid)) {
            return Ok(Ok(()));
        }
        let Some(bytes) = blocks.block(&cid).await? else {
            return Ok(Err(Miss::Absent));
        };
        let block = Block::from_dag_cbor(&bytes).map_err(|_| BackupError::UndecodableBlock(cid))?;
        let key = (block.delta.priority(), rank(&block), cid);
        if below.is_some_and(|parent| key >= *parent) {
            return Ok(Err(Miss::Broken));
        }
        facts.note(blocks, cid, &block).await?;
        let links = block.all_links();
        self.members.insert(cid);
        self.by_key.insert(
            key,
            Held {
                links,
                signature: block.signature,
                size: bytes.len(),
                bytes: keep.then_some(bytes),
            },
        );
        Ok(Ok(()))
    }

    /// Holds the signature `cid` of a block of priority `priority`.
    async fn signature(
        &mut self,
        blocks: &Blocks,
        cid: Cid,
        priority: u64,
        keep: bool,
    ) -> crate::Result<Result<(), Miss>> {
        if self.members.contains(&cid) {
            return Ok(Ok(()));
        }
        let Some(bytes) = blocks.block(&cid).await? else {
            return Ok(Err(Miss::Absent));
        };
        self.members.insert(cid);
        self.by_key.insert(
            (priority, SIGNATURE, cid),
            Held {
                links: Vec::new(),
                signature: None,
                size: bytes.len(),
                bytes: keep.then_some(bytes),
            },
        );
        Ok(Ok(()))
    }

    /// Holds what the block of `key` names: its links, each below it, then
    /// its signature.
    async fn expand(
        &mut self,
        blocks: &Blocks,
        key: &Key,
        held: &Held,
        keep: bool,
        carried: Option<&RapidHashSet<Cid>>,
        facts: &mut Facts,
    ) -> crate::Result<Result<(), Miss>> {
        for link in &held.links {
            if let Err(miss) = self
                .block(blocks, *link, keep, Some(key), carried, facts)
                .await?
            {
                return Ok(Err(miss));
            }
        }
        match held.signature {
            Some(signature) if carried.is_none_or(|carried| carried.contains(&signature)) => {
                self.signature(blocks, signature, key.0, keep).await
            }
            _ => Ok(Ok(())),
        }
    }
}

/// Walks the history `heads` reach, reading each block once: whether it is
/// whole, its encryption blocks and genesis, and how it is written.
pub(super) async fn walk(
    blocks: &Blocks,
    heads: &[Cid],
    keep: Keep,
    carried: Option<&RapidHashSet<Cid>>,
    force_unordered: bool,
) -> crate::Result<Walk> {
    let mut facts = Facts::default();
    let first = match force_unordered {
        // A test asks for the links-first shape a history whose links break the
        // key order gets, without such a history to write.
        true => Err(Broken),
        false => ordered(blocks, heads, keep, carried, &mut facts).await?,
    };
    match first {
        Ok(Some(shape)) => Ok(facts.walked(shape, carried)),
        Ok(None) => Ok(Walk::Pruned),
        Err(Broken) => {
            let mut facts = Facts::default();
            match unordered::walk(blocks, heads, carried, &mut facts).await? {
                Unordered::Pruned => Ok(Walk::Pruned),
                Unordered::Whole(order) => Ok(facts.walked(Shape::Unordered(order), carried)),
            }
        }
    }
}

/// The first walk, by key: the shape, `None` for a pruned history, or
/// `Broken` once a link breaks the key order.
async fn ordered(
    blocks: &Blocks,
    heads: &[Cid],
    keep: Keep,
    carried: Option<&RapidHashSet<Cid>>,
    facts: &mut Facts,
) -> crate::Result<Result<Option<Shape>, Broken>> {
    let mut frontier = Frontier::default();
    let mut held: Option<(Vec<(Cid, Bytes)>, usize)> =
        (keep == Keep::Bytes).then(|| (Vec::new(), 0));
    for head in heads {
        match frontier
            .block(blocks, *head, held.is_some(), None, carried, facts)
            .await?
        {
            Ok(()) => {}
            Err(Miss::Absent) => return Ok(Ok(None)),
            Err(Miss::Broken) => return Ok(Err(Broken)),
        }
    }
    let Some(top) = frontier.top() else {
        return Ok(Ok(Some(Shape::Held(Vec::new()))));
    };
    let segment = segment_blocks(top);
    let mut checkpoints = vec![Checkpoint {
        top,
        frontier: frontier.members.iter().copied().collect(),
    }];
    let (mut last, mut since, mut since_bytes, mut read) = (top, 0usize, 0usize, 0usize);
    while let Some(priority) = frontier.top() {
        if (since >= segment || since_bytes >= SEGMENT_BYTES) && priority < last {
            checkpoints.push(Checkpoint {
                top: priority,
                frontier: frontier.members.iter().copied().collect(),
            });
            (since, since_bytes) = (0, 0);
        }
        let Some((key, block)) = frontier.pop() else {
            break;
        };
        // A block the parent holds is old: not carried, and its links, which
        // the parent holds too (a chain is closed under links), are not read.
        let old = carried.is_some_and(|carried| !carried.contains(&key.2));
        if old {
            (last, since, read) = (key.0, since + 1, read + 1);
            since_bytes += block.size;
            if read.is_multiple_of(WALK_SLICE) {
                workers::yield_now().await;
            }
            continue;
        }
        match frontier
            .expand(blocks, &key, &block, held.is_some(), carried, facts)
            .await?
        {
            Ok(()) => {}
            Err(Miss::Absent) => return Ok(Ok(None)),
            Err(Miss::Broken) => return Ok(Err(Broken)),
        }
        if let Some((order, bytes)) = &mut held {
            if let Some(kept) = block.bytes {
                *bytes += kept.len();
                order.push((key.2, kept));
            }
            if order.len() > HELD_BLOCKS || *bytes > HELD_BYTES {
                held = None;
            }
        }
        (last, since, read) = (key.0, since + 1, read + 1);
        since_bytes += block.size;
        if read.is_multiple_of(WALK_SLICE) {
            workers::yield_now().await;
        }
    }
    Ok(Ok(Some(match held {
        Some((mut order, _)) => {
            order.reverse();
            Shape::Held(order)
        }
        None => Shape::Segmented(checkpoints),
    })))
}

/// The blocks of the segment `checkpoints[index]` starts, above the next
/// checkpoint's top, oldest first, with their bytes.
pub(super) async fn segment(
    blocks: &Blocks,
    checkpoints: &[Checkpoint],
    index: usize,
    carried: Option<&RapidHashSet<Cid>>,
) -> crate::Result<Vec<(Cid, Bytes)>> {
    let floor = checkpoints.get(index + 1).map(|below| below.top);
    let mut facts = Facts::default();
    let mut frontier = Frontier::default();
    for cid in &checkpoints[index].frontier {
        if frontier
            .block(blocks, *cid, true, None, carried, &mut facts)
            .await?
            .is_err()
        {
            return Err(BackupError::MissingBlock(*cid).into());
        }
    }
    let mut segment = Vec::new();
    while let Some((key, held)) = frontier.pop() {
        if floor.is_some_and(|floor| key.0 <= floor) {
            break;
        }
        // A block the parent holds is old: not written, and its links, which
        // the parent holds too, are not read.
        if carried.is_some_and(|carried| !carried.contains(&key.2)) {
            continue;
        }
        // The first walk read every block of the segment in key order, on
        // this snapshot: a miss here means the walk and this read disagree.
        match frontier
            .expand(blocks, &key, &held, true, carried, &mut facts)
            .await?
        {
            Ok(()) => {}
            Err(Miss::Absent) => return Err(BackupError::MissingBlock(key.2).into()),
            Err(Miss::Broken) => return Err(BackupError::BrokenOrder(key.2).into()),
        }
        let Some(bytes) = held.bytes else {
            return Err(BackupError::MissingBlock(key.2).into());
        };
        segment.push((key.2, bytes));
        if segment.len().is_multiple_of(WALK_SLICE) {
            workers::yield_now().await;
        }
    }
    segment.reverse();
    Ok(segment)
}

/// The composites among `heads` that delete the document, and their
/// signatures: what a chunk document's deletes are.
pub(super) async fn deletes(blocks: &Blocks, heads: &[Cid]) -> crate::Result<RapidHashSet<Cid>> {
    let mut found = RapidHashSet::default();
    for head in heads {
        let Some(bytes) = blocks.block(head).await? else {
            return Err(BackupError::MissingBlock(*head).into());
        };
        let block =
            Block::from_dag_cbor(&bytes).map_err(|_| BackupError::UndecodableBlock(*head))?;
        if matches!(
            &block.delta,
            CrdtDelta::Composite(delta) if delta.status == DocumentStatus::Deleted as u8
        ) {
            found.insert(*head);
            found.extend(block.signature);
        }
    }
    Ok(found)
}
