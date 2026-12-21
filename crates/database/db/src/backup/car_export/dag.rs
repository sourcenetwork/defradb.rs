//! A block DAG that is not a document's: a collection's definitions, a
//! lens's blocks, a `@branchable` collection's history. Written links-first,
//! from the oldest up, each block once.
//!
//! A `@branchable` collection's history grows with every commit to its
//! documents, so it is never held whole. A collection block's heads carry a
//! lower priority than it (`block/builder/write.rs`), so a walk from the
//! heads that always expands the highest priority block it holds meets each
//! block after every block naming it, and holds only the blocks between
//! (the frontier) rather than all it met. The first walk ([`plan_collection`])
//! keeps the frontier at a boundary every [`segment_blocks`] blocks or so: a
//! checkpoint, from which every block below it is reachable. The write then
//! takes the segments from the lowest up, each walked again from its
//! checkpoint, sorted by priority and written: one segment's blocks and the
//! checkpoints' frontiers are what it holds, about the square root of the
//! history times its width. A peer's block merges with whatever priority it
//! carries, so a history whose links break that fact is written by a
//! links-first walk instead ([`collection_links_first`]), which holds every
//! CID of it and passes the gate and the caller check every page as the
//! first walk does.
//!
//! A collection block links the document commits it records. A document
//! purged from a `@branchable` collection keeps its history there
//! (`collection/ops/purge.rs`) but has no document entry, so the documents'
//! pass does not write it: [`PurgedHistory`] writes it as plain blocks,
//! links-first, just before the first collection block that names it. It
//! writes there too the encryption block a collection block names, which
//! a peer's block may carry and no other block of the file need name.

use std::collections::BTreeMap;

use bytes::Bytes;
use cid::Cid;
use datastore::NamespaceView;
use rapidhash::RapidHashSet;

use super::blocks::Blocks;
use super::scope::Scope;
use super::stream::{Output, Stop};
use crate::backup::links::links_of;
use crate::backup::{BackupError, ExportGate, ExportStep};

/// The blocks `roots` reach that `written` does not hold yet, each after the
/// blocks it links. Every one is added to `written`. A block the node does
/// not hold is refused.
pub(super) async fn links_first(
    blocks: &Blocks,
    roots: &[Cid],
    written: &mut RapidHashSet<Cid>,
) -> crate::Result<Vec<Cid>> {
    let mut order = Vec::new();
    let mut stack: Vec<(Cid, Vec<Cid>, usize)> = Vec::new();
    for root in roots {
        if written.contains(root) {
            continue;
        }
        stack.push((*root, children(blocks, root).await?, 0));
        while let Some((cid, links, next)) = stack.last_mut() {
            match links.get(*next) {
                Some(link) => {
                    *next += 1;
                    let link = *link;
                    if !written.contains(&link) && !stack.iter().any(|(open, ..)| *open == link) {
                        let links = children(blocks, &link).await?;
                        stack.push((link, links, 0));
                    }
                }
                None => {
                    let cid = *cid;
                    stack.pop();
                    if written.insert(cid) {
                        order.push(cid);
                    }
                }
            }
        }
    }
    Ok(order)
}

/// How many blocks a collection history walk reads between yields.
const WALK_SLICE: usize = 64;

/// A `@branchable` collection's history as its first walk found it.
pub(super) enum CollectionHistory {
    /// Checkpoints, the highest first: the history in segments.
    Segmented(Vec<Checkpoint>),
    /// A head carries a priority no lower than its block's: the history is
    /// written by [`collection_links_first`].
    Unordered,
}

/// Where a segment of a collection history starts: every block of priority
/// `top` or lower the history holds is reachable from `frontier`.
pub(super) struct Checkpoint {
    top: u64,
    frontier: Vec<Cid>,
}

/// What a collection block records besides its heads and signature: the
/// document commits it links, from which its purged history is reached,
/// and its encryption block. Both are written before it.
#[derive(Default)]
pub(super) struct Recorded {
    pub links: Vec<Cid>,
    pub encryption: Option<Cid>,
}

impl Recorded {
    fn of(block: &defra_core::Block) -> Self {
        Self {
            links: dag_links(block),
            encryption: block.encryption,
        }
    }
}

/// One collection block to write: what it records, its signature, then it.
pub(super) struct CollectionBlock {
    pub cid: Cid,
    pub bytes: Bytes,
    pub signature: Option<Cid>,
    pub recorded: Recorded,
}

/// A collection block the walk holds, read and not yet expanded.
struct Held {
    heads: Vec<Cid>,
    signature: Option<Cid>,
    recorded: Recorded,
    bytes: Bytes,
}

/// The blocks a walk holds, by priority then CID, each once.
#[derive(Default)]
struct Frontier {
    by_key: BTreeMap<(u64, Cid), Held>,
    members: RapidHashSet<Cid>,
}

/// Reading a collection block found its priority facts broken.
struct Broken;

impl Frontier {
    /// Reads `cid` and holds it, unless it is held already or `carried` says
    /// the parent holds it (an incremental's old block). A block the node does
    /// not hold is refused.
    async fn hold(
        &mut self,
        blocks: &Blocks,
        cid: Cid,
        carried: Option<&RapidHashSet<Cid>>,
    ) -> crate::Result<Result<u64, Broken>> {
        if !self.members.insert(cid) || carried.is_some_and(|carried| !carried.contains(&cid)) {
            return Ok(Ok(0));
        }
        let Some(bytes) = blocks.block(&cid).await? else {
            return Err(BackupError::MissingBlock(cid).into());
        };
        let Ok(block) = defra_core::Block::from_dag_cbor(&bytes) else {
            return Ok(Err(Broken));
        };
        let priority = block.delta.priority();
        self.by_key.insert(
            (priority, cid),
            Held {
                recorded: Recorded::of(&block),
                heads: block.heads.unwrap_or_default(),
                signature: block.signature,
                bytes,
            },
        );
        Ok(Ok(priority))
    }

    /// The highest priority held, `None` when nothing is.
    fn top(&self) -> Option<u64> {
        self.by_key
            .last_key_value()
            .map(|((priority, _), _)| *priority)
    }

    /// Takes the held block with the highest key.
    fn pop(&mut self) -> Option<(u64, Cid, Held)> {
        let ((priority, cid), held) = self.by_key.pop_last()?;
        self.members.remove(&cid);
        Some((priority, cid, held))
    }

    /// Holds each of `held`'s heads, refusing one whose priority is not below
    /// `priority`.
    async fn expand(
        &mut self,
        blocks: &Blocks,
        priority: u64,
        held: &Held,
        carried: Option<&RapidHashSet<Cid>>,
    ) -> crate::Result<Result<(), Broken>> {
        for head in &held.heads {
            if self.members.contains(head) || carried.is_some_and(|carried| !carried.contains(head))
            {
                continue;
            }
            match self.hold(blocks, *head, carried).await? {
                Ok(below) if below < priority => {}
                _ => return Ok(Err(Broken)),
            }
        }
        Ok(Ok(()))
    }
}

/// About how many blocks a segment of a history whose heads reach priority
/// `top` holds: the square root of its height, so the segments and the
/// checkpoints both stay near it.
pub(super) fn segment_blocks(top: u64) -> usize {
    (top.isqrt() as usize).max(256)
}

/// The first walk of a `@branchable` collection's history from `heads`: every
/// block and signature is on the node, and so is every block of the purged
/// history it links (else `MissingBlock`), and the checkpoints its write
/// starts each segment from. Each page of the walk passes `gate` and stops
/// once the caller is gone.
pub(super) async fn plan_collection(
    blocks: &Blocks,
    heads: &[Cid],
    carried: Option<&RapidHashSet<Cid>>,
    purged: &mut PurgedHistory<'_>,
    output: &Output,
    gate: Option<&dyn ExportGate>,
) -> Result<CollectionHistory, Stop> {
    let mut frontier = Frontier::default();
    for head in heads {
        if frontier.hold(blocks, *head, carried).await?.is_err() {
            return check_unordered(blocks, heads, carried, purged, output, gate).await;
        }
    }
    let Some(top) = frontier.top() else {
        return Ok(CollectionHistory::Segmented(Vec::new()));
    };
    let segment = segment_blocks(top);
    let mut checkpoints = vec![Checkpoint {
        top,
        frontier: heads.to_vec(),
    }];
    let mut last = top;
    let mut since = 0usize;
    let mut read = 0usize;
    while let Some(priority) = frontier.top() {
        if read.is_multiple_of(WALK_SLICE) {
            page(output, gate).await?;
        }
        if since >= segment && priority < last {
            checkpoints.push(Checkpoint {
                top: priority,
                frontier: frontier.members.iter().copied().collect(),
            });
            since = 0;
        }
        let Some((priority, cid, held)) = frontier.pop() else {
            break;
        };
        // A block the parent holds is old: not written, and its heads, which
        // the parent holds too, are not read.
        if carried.is_some_and(|carried| !carried.contains(&cid)) {
            last = priority;
            since += 1;
            read += 1;
            continue;
        }
        if let Some(signature) = &held.signature {
            let carried_here = carried.is_none_or(|carried| carried.contains(signature));
            if carried_here && blocks.block(signature).await?.is_none() {
                return Err(BackupError::MissingBlock(*signature).into());
            }
        }
        purged.before(&held.recorded, output, gate).await?;
        if frontier
            .expand(blocks, priority, &held, carried)
            .await?
            .is_err()
        {
            return check_unordered(blocks, heads, carried, purged, output, gate).await;
        }
        last = priority;
        since += 1;
        read += 1;
    }
    Ok(CollectionHistory::Segmented(checkpoints))
}

/// The first walk of a history whose links break the priority order: every
/// block is on the node, and so is every block of the purged history each
/// links.
async fn check_unordered(
    blocks: &Blocks,
    heads: &[Cid],
    carried: Option<&RapidHashSet<Cid>>,
    purged: &mut PurgedHistory<'_>,
    output: &Output,
    gate: Option<&dyn ExportGate>,
) -> Result<CollectionHistory, Stop> {
    for (read, cid) in collection_links_first(blocks, heads, carried, output, gate)
        .await?
        .into_iter()
        .enumerate()
    {
        if read.is_multiple_of(WALK_SLICE) {
            page(output, gate).await?;
        }
        purged
            .before(&recorded(blocks, &cid).await?, output, gate)
            .await?;
    }
    Ok(CollectionHistory::Unordered)
}

/// Between two pages of a walk: the gate (on the first walk, before the
/// file starts), then the caller, then the other tasks.
async fn page(output: &Output, gate: Option<&dyn ExportGate>) -> Result<(), Stop> {
    if let Some(gate) = gate {
        gate.enter(ExportStep::HistoryPage, Box::pin(output.gone_wait()))
            .await;
    }
    output.gone()?;
    workers::yield_now().await;
    Ok(())
}

/// The blocks of the segment `checkpoints[index]` starts, above the next
/// checkpoint's top, oldest first: each after its heads. Its signature is
/// written just before it.
pub(super) async fn segment(
    blocks: &Blocks,
    checkpoints: &[Checkpoint],
    index: usize,
    carried: Option<&RapidHashSet<Cid>>,
) -> crate::Result<Vec<CollectionBlock>> {
    let floor = checkpoints.get(index + 1).map(|below| below.top);
    let mut frontier = Frontier::default();
    for cid in &checkpoints[index].frontier {
        // The first walk read every block below the checkpoint in order.
        if frontier.hold(blocks, *cid, carried).await?.is_err() {
            return Err(BackupError::BrokenOrder(*cid).into());
        }
    }
    let mut segment = Vec::new();
    let mut read = 0usize;
    while let Some((priority, cid, held)) = frontier.pop() {
        if floor.is_some_and(|floor| priority <= floor) {
            break;
        }
        if carried.is_some_and(|carried| !carried.contains(&cid)) {
            continue;
        }
        // The first walk read every block of the segment in order, on this
        // snapshot: a block it cannot read now means the two reads disagree.
        if frontier
            .expand(blocks, priority, &held, carried)
            .await?
            .is_err()
        {
            return Err(BackupError::BrokenOrder(cid).into());
        }
        segment.push(CollectionBlock {
            cid,
            bytes: held.bytes,
            signature: held.signature,
            recorded: held.recorded,
        });
        read += 1;
        if read.is_multiple_of(WALK_SLICE) {
            workers::yield_now().await;
        }
    }
    segment.reverse();
    Ok(segment)
}

/// A `@branchable` collection's blocks, from `heads` back through each
/// block's heads and signature only, each after the blocks it names: the
/// document blocks a collection block links come before it in the file.
/// Holds every CID of the history: only for one whose links break the
/// priority order ([`CollectionHistory::Unordered`]). Every
/// [`WALK_SLICE`] blocks it reads it passes `gate` and stops once the caller
/// is gone.
pub(super) async fn collection_links_first(
    blocks: &Blocks,
    heads: &[Cid],
    carried: Option<&RapidHashSet<Cid>>,
    output: &Output,
    gate: Option<&dyn ExportGate>,
) -> Result<Vec<Cid>, Stop> {
    let mut roots = heads.to_vec();
    roots.sort();
    let mut written: RapidHashSet<Cid> = RapidHashSet::default();
    let mut order = Vec::new();
    let mut stack: Vec<(Cid, Vec<Cid>, usize)> = Vec::new();
    let mut read = 0usize;
    for root in roots {
        if written.contains(&root) || carried.is_some_and(|carried| !carried.contains(&root)) {
            continue;
        }
        if read.is_multiple_of(WALK_SLICE) {
            page(output, gate).await?;
        }
        read += 1;
        stack.push((root, earlier(blocks, &root).await?, 0));
        while let Some((cid, links, next)) = stack.last_mut() {
            match links.get(*next) {
                Some(link) => {
                    *next += 1;
                    let link = *link;
                    if written.contains(&link)
                        || carried.is_some_and(|carried| !carried.contains(&link))
                    {
                        continue;
                    }
                    if read.is_multiple_of(WALK_SLICE) {
                        page(output, gate).await?;
                    }
                    read += 1;
                    let links = earlier(blocks, &link).await?;
                    stack.push((link, links, 0));
                }
                None => {
                    let cid = *cid;
                    stack.pop();
                    if written.insert(cid) {
                        order.push(cid);
                    }
                }
            }
        }
    }
    Ok(order)
}

/// What the collection block `cid` records.
pub(super) async fn recorded(blocks: &Blocks, cid: &Cid) -> crate::Result<Recorded> {
    let Some(bytes) = blocks.block(cid).await? else {
        return Err(BackupError::MissingBlock(*cid).into());
    };
    Ok(defra_core::Block::from_dag_cbor(&bytes)
        .map(|block| Recorded::of(&block))
        .unwrap_or_default())
}

/// The blocks `block`'s named links point to.
fn dag_links(block: &defra_core::Block) -> Vec<Cid> {
    block.links.iter().flatten().map(|link| link.link).collect()
}

/// The history of documents purged from a `@branchable` collection, which
/// its collection blocks still link, and the encryption blocks those
/// collection blocks name. No document entry names them, so they are
/// written as plain blocks, each after the blocks it names, just before the
/// first collection block that records them: an import stores them and
/// creates no document. A block a covered document owns was written with
/// that document and is not written again. Holds the CIDs of the purged
/// history it has written.
pub(super) struct PurgedHistory<'export> {
    blocks: &'export Blocks,
    systemstore: &'export NamespaceView,
    scope: &'export Scope,
    written: RapidHashSet<Cid>,
    /// The blocks the file carries, when it is an incremental's: a block the
    /// chain holds is not written again, and the walk stops at it
    /// (`defra.backup.car.incremental.contents`). `None` for a full backup.
    carried: Option<&'export RapidHashSet<Cid>>,
    /// Whether it names an encryption block.
    pub keys: bool,
}

/// A block of the purged history being walked: its bytes, the blocks it
/// names, how many of those the walk has visited, and whether it is an
/// encryption key leaf.
type Open = (Cid, Bytes, Vec<(Cid, bool)>, usize, bool);

impl<'export> PurgedHistory<'export> {
    pub fn new(
        blocks: &'export Blocks,
        systemstore: &'export NamespaceView,
        scope: &'export Scope,
        carried: Option<&'export RapidHashSet<Cid>>,
    ) -> Self {
        Self {
            blocks,
            systemstore,
            scope,
            written: RapidHashSet::default(),
            carried,
            keys: false,
        }
    }

    /// The blocks a collection block records that are not written yet: its
    /// encryption block and the purged history its links reach, each after
    /// the blocks it names, with their bytes. A block the node does not hold
    /// is refused. Every [`WALK_SLICE`] blocks it reads it passes `gate` and
    /// stops once the caller is gone.
    pub async fn before(
        &mut self,
        recorded: &Recorded,
        output: &Output,
        gate: Option<&dyn ExportGate>,
    ) -> Result<Vec<(Cid, Bytes)>, Stop> {
        let mut order = Vec::new();
        let mut stack: Vec<Open> = Vec::new();
        let mut read = 0usize;
        let roots = recorded
            .encryption
            .iter()
            .map(|cid| (*cid, true))
            .chain(recorded.links.iter().map(|cid| (*cid, false)));
        for (root, is_key) in roots {
            if !self.wanted(&root, &stack).await? {
                continue;
            }
            if read.is_multiple_of(WALK_SLICE) {
                page(output, gate).await?;
            }
            read += 1;
            let (bytes, children) = self.read(&root).await?;
            stack.push((root, bytes, children, 0, is_key));
            while let Some((_, _, children, next, _)) = stack.last_mut() {
                match children.get(*next).copied() {
                    Some((child, is_key)) => {
                        *next += 1;
                        if self.wanted(&child, &stack).await? {
                            if read.is_multiple_of(WALK_SLICE) {
                                page(output, gate).await?;
                            }
                            read += 1;
                            let (bytes, children) = self.read(&child).await?;
                            stack.push((child, bytes, children, 0, is_key));
                        }
                    }
                    None => {
                        let Some((cid, bytes, _, _, is_key)) = stack.pop() else {
                            break;
                        };
                        if self.written.insert(cid) {
                            if is_key {
                                self.keys = true;
                            }
                            order.push((cid, bytes));
                        }
                    }
                }
            }
        }
        Ok(order)
    }

    /// Whether `cid` is a block of the purged history still to write: not
    /// written, not open on the walk, and owned by no covered document.
    async fn wanted(&self, cid: &Cid, stack: &[Open]) -> crate::Result<bool> {
        if self.written.contains(cid) || stack.iter().any(|(open, ..)| open == cid) {
            return Ok(false);
        }
        if self.carried.is_some_and(|carried| !carried.contains(cid)) {
            return Ok(false);
        }
        for doc_id in
            crate::docid::map::get_doc_ids_for_block(self.systemstore, &cid.to_string()).await?
        {
            let doc_ref = crate::docid::map::peek_doc_ref(self.systemstore, &doc_id).await?;
            if doc_ref.is_some_and(|doc_ref| {
                self.scope
                    .by_short_id(doc_ref.collection_short_id)
                    .is_some()
            }) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The bytes of `cid` and the blocks it names: its heads, field links,
    /// signature and encryption block. A signature or encryption block names
    /// nothing. Each child says whether it is an encryption key leaf.
    async fn read(&mut self, cid: &Cid) -> crate::Result<(Bytes, Vec<(Cid, bool)>)> {
        let Some(bytes) = self.blocks.any(cid).await? else {
            return Err(BackupError::MissingBlock(*cid).into());
        };
        let children = match defra_core::Block::from_dag_cbor(&bytes) {
            Ok(block) => {
                let mut children: Vec<(Cid, bool)> = block
                    .all_links()
                    .into_iter()
                    .map(|child| (child, false))
                    .collect();
                children.extend(block.signature.map(|signature| (signature, false)));
                children.extend(block.encryption.map(|key| (key, true)));
                children
            }
            Err(_) => Vec::new(),
        };
        Ok((bytes, children))
    }
}

/// What a collection block names before it: its heads and its signature. A
/// signature names nothing.
async fn earlier(blocks: &Blocks, cid: &Cid) -> crate::Result<Vec<Cid>> {
    let Some(bytes) = blocks.block(cid).await? else {
        return Err(BackupError::MissingBlock(*cid).into());
    };
    let Ok(block) = defra_core::Block::from_dag_cbor(&bytes) else {
        return Ok(Vec::new());
    };
    let mut names = block.heads.unwrap_or_default();
    names.extend(block.signature);
    Ok(names)
}

/// The blocks `cid` links.
async fn children(blocks: &Blocks, cid: &Cid) -> crate::Result<Vec<Cid>> {
    let Some(bytes) = blocks.any(cid).await? else {
        return Err(BackupError::MissingBlock(*cid).into());
    };
    Ok(links_of(cid, &bytes)?)
}
