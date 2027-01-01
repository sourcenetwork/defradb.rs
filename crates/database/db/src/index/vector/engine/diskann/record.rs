//! Where a node's graph record and code live: the record's key, its
//! cluster, and the codes a walk ranks edges by.

use std::borrow::Cow;
use std::sync::Arc;

use bytes::Bytes;
use rapidhash::RapidHashMap;

use super::cache::{CodeCache, Coded, MISS_OVERHEAD};
use super::codec::{self, Record, Version};
use super::params::CLUSTER_CANDIDATES;
use super::pending_cache::PendingUpdate;
use super::DiskAnn;
use crate::index::error::Result;
use crate::index::vector::budget::{Charge, MemoryBudget};
use crate::index::vector::store::{NodeId, VectorNodeStore};

/// A graph record as stored, with the cluster its key names.
pub(super) struct Located {
    pub(super) bytes: Bytes,
    /// The node's own code, where codes are resident.
    pub(super) code: Option<Vec<u8>>,
    pub cluster: Option<u32>,
}

/// What one search reads codes under: the version of its snapshot, so it
/// uses and fills the cache only at that version, and how many of the
/// codes it read from storage the budget refused room for. Reads under no
/// version never touch the cache: a write outside a merge has no committed
/// version to read at.
#[derive(Debug, Default)]
pub(super) struct CodeReads<'chunk> {
    pub(super) version: Option<Version>,
    pub(super) refused: usize,
    /// A code these reads take for a node in place of the stored one: the one
    /// linking it writes before its walk, for a walk planned without writing.
    pub(super) own: Option<(NodeId, Coded)>,
    /// For a walk planned ahead of the inserts before it.
    pub(super) watch: Option<Watch<'chunk>>,
}

/// Whether a planned walk read the keys of a node its chunk links before its
/// own, which the walk run in turn would find rewritten.
#[derive(Debug)]
pub(super) struct Watch<'chunk> {
    /// Where each node of the chunk first sits in it.
    chunk: &'chunk RapidHashMap<NodeId, usize>,
    at: usize,
    stale: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl<'chunk> Watch<'chunk> {
    pub(super) fn new(chunk: &'chunk RapidHashMap<NodeId, usize>, at: usize) -> Self {
        Self {
            chunk,
            at,
            stale: false,
        }
    }

    pub(super) fn stale(&self) -> bool {
        self.stale
    }
}

impl CodeReads<'_> {
    /// Notes a read of `id`'s record or code.
    fn saw(&mut self, id: NodeId) {
        if let Some(watch) = &mut self.watch {
            watch.stale |= watch.chunk.get(&id).is_some_and(|&at| at < watch.at);
        }
    }
}

/// What a merge reads codes under, for as long as the merge runs.
///
/// The merge's transaction reads the graph at one [`Version`], and the shared
/// cache holds the codes of one, so the merge takes a code from the cache only
/// where the two agree, and else from its transaction. The codes of that
/// version are committed state, but for one set no other reader can reach
/// (see [`refresh_codes`](DiskAnn::refresh_codes)). Whatever changes a code
/// under a running merge makes it fail rather than commit against codes it
/// did not see: another merge rewrites the graph state, which the merge reads
/// and writes; a clear or a drop removes codebook 0 before any code, which
/// the merge reads; and a truncate moves the index to another epoch by writing
/// the live epoch, which the merge's transaction read to open this one.
///
/// What the merge has itself staged is the one thing its transaction holds
/// that the version's codes do not: a code it put, whether a node's first
/// or its new one, and a code it deleted. The merge notes every such node in
/// `written` as it stages the write, never asks the cache about it again, and
/// never puts what it wrote there, since every reader of that version would
/// rank by it.
///
/// The codes `written` keeps are charged to the node's memory budget, as the
/// shared ones are. A code the budget has no room for, or one staged while a
/// reload of the index runs, is not kept: the node is still noted, and its
/// code is read from the transaction. The notes themselves, for these and for
/// deletes, are not charged: the merge's plan bounds them at one for each of
/// [`MAX_PLAN_PENDING`](super::MAX_PLAN_PENDING) inserts and
/// [`MAX_PLAN_DELETED`](super::MAX_PLAN_DELETED) deletes, 81,920 slots of at
/// most 40 bytes and a control byte, or 5.2 MB with the table's spare slots.
/// Only an index with resident codes keeps any.
///
/// A reload that begins once codes are kept does not take their room back: it
/// loads what fits beside them until the merge ends
/// (`proofs/tla/VectorMemoryBudget.tla` `INV_FullLoad`).
#[derive(Debug, Default)]
pub(super) struct MergeCodes {
    /// The version the merge's transaction reads; `None` outside a merge
    /// and for an engine with no shared resident codes.
    version: Option<Version>,
    /// Every node the merge has put or deleted a code for.
    written: RapidHashMap<NodeId, Written>,
    /// The room the kept codes take, given back when this is dropped; `None`
    /// where `version` is.
    charge: Option<Charge>,
}

/// What a merge keeps of a code it staged.
#[derive(Debug)]
enum Written {
    /// The code, its room taken.
    Held(Coded),
    /// The code was deleted.
    Deleted,
    /// Not kept, for want of room: the transaction holds it.
    InTransaction,
}

/// A merge borrows its engine, so only an engine running none is ever cloned;
/// a clone takes no charge with it.
impl Clone for MergeCodes {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl MergeCodes {
    pub(super) fn at(version: Version, budget: &Arc<MemoryBudget>) -> Self {
        Self {
            version: Some(version),
            written: RapidHashMap::default(),
            charge: Some(Charge::empty(budget)),
        }
    }

    /// Notes the code staged for `id`, or its delete (`None`). The code is
    /// kept where it needs no more room than `id` already holds, or where
    /// `hold` lets room be taken and the budget has the rest. `hold` is asked
    /// only then, and what it gives is held until the room is taken. Outside a
    /// merge over the cache nothing is noted: reads go to the transaction.
    fn note<'codes, H>(&mut self, id: NodeId, coded: Option<(&[u8], Option<u32>)>, hold: H)
    where
        H: HoldRoom<'codes>,
    {
        let Some(charge) = &self.charge else {
            return;
        };
        let cost = |code: &[u8]| code.len() as u64 + MISS_OVERHEAD;
        let slot = self.written.entry(id).or_insert(Written::InTransaction);
        let held = match slot {
            Written::Held((code, _)) => cost(code),
            Written::Deleted | Written::InTransaction => 0,
        };
        *slot = match coded {
            None => {
                charge.shrink(held);
                Written::Deleted
            }
            Some((code, cluster)) => {
                let bytes = cost(code);
                if bytes <= held || hold().is_some_and(|_room| charge.grow(bytes - held)) {
                    charge.shrink(held.saturating_sub(bytes));
                    Written::Held((code.to_vec(), cluster))
                } else {
                    charge.shrink(held);
                    Written::InTransaction
                }
            }
        };
    }
}

/// Holds off a reload while a merge takes room; `None` while one runs.
pub(super) trait HoldRoom<'codes>: FnOnce() -> Option<PendingUpdate<'codes>> {}

impl<'codes, CallbackImplementation> HoldRoom<'codes> for CallbackImplementation where
    CallbackImplementation: FnOnce() -> Option<PendingUpdate<'codes>> + ?Sized
{
}

#[cfg(test)]
#[path = "../../../../../tests/vector/merge_codes_charge.rs"]
mod tests;

/// How many records each cluster a merge touches holds, counted from the
/// store the first time a cluster is asked about and kept up to date as the
/// merge adds to it.
#[derive(Debug, Default)]
pub(super) struct ClusterSizes(RapidHashMap<u32, usize>);

impl ClusterSizes {
    /// Counts one more record in `tag`'s cluster.
    pub(super) fn add(&mut self, tag: u32) {
        *self.0.entry(tag).or_default() += 1;
    }
}

impl<S> DiskAnn<S>
where
    S: VectorNodeStore,
{
    /// Where `id`'s record is, and its bytes. With resident codes the key
    /// starts with the cluster the node's code names: the code cache's,
    /// and else the transaction's own
    /// (`proofs/tla/DiskAnnClusterKeys.tla` `Locate`). A node with no code
    /// has no record.
    pub(super) async fn locate(&self, m: usize, id: NodeId) -> Result<Option<Located>> {
        self.locate_under(m, id, &mut self.write_reads()).await
    }

    /// [`locate`](Self::locate) under a search's `reads`.
    pub(super) async fn locate_under(
        &self,
        m: usize,
        id: NodeId,
        reads: &mut CodeReads<'_>,
    ) -> Result<Option<Located>> {
        if !self.params.resident_codes {
            reads.saw(id);
            let key = codec::record_key(id);
            return Ok(self
                .store()
                .get_aux(codec::GRAPH, &key)
                .await?
                .map(|bytes| Located {
                    bytes,
                    code: None,
                    cluster: None,
                }));
        }
        let Some((code, cluster)) = self.code_under(m, id, reads).await? else {
            return Ok(None);
        };
        let key = codec::graph_key(id, cluster);
        if let Some(bytes) = self.store().get_aux(codec::GRAPH, &key).await? {
            return Ok(Some(Located {
                bytes,
                code: Some(code),
                cluster,
            }));
        }
        let Some((code, stored)) = self.stored_code(m, id).await? else {
            return Ok(None);
        };
        if stored == cluster {
            return Ok(None);
        }
        let key = codec::graph_key(id, stored);
        Ok(self
            .store()
            .get_aux(codec::GRAPH, &key)
            .await?
            .map(|bytes| Located {
                bytes,
                code: Some(code),
                cluster: stored,
            }))
    }

    /// A node's record and the cluster it is keyed by, with its neighbours'
    /// codes filled in from the cache or their own keys when codes are
    /// resident. A neighbour whose code is gone was consolidated away and is
    /// left out.
    pub(super) async fn record(
        &self,
        m: usize,
        id: NodeId,
    ) -> Result<Option<(Record, Option<u32>)>> {
        self.record_under(m, id, &mut self.write_reads()).await
    }

    /// [`record`](Self::record) under a search's `reads`.
    pub(super) async fn record_under(
        &self,
        m: usize,
        id: NodeId,
        reads: &mut CodeReads<'_>,
    ) -> Result<Option<(Record, Option<u32>)>> {
        let Some(located) = self.locate_under(m, id, reads).await? else {
            return Ok(None);
        };
        let Some(code) = located.code else {
            return Ok(Some((codec::decode_record(&located.bytes, m)?, None)));
        };
        let mut neighbors = Vec::new();
        for neighbor in codec::decode_ids(&located.bytes)? {
            if let Some((code, _)) = self.code_under(m, neighbor, reads).await? {
                neighbors.push((neighbor, code));
            }
        }
        Ok(Some((Record { code, neighbors }, located.cluster)))
    }

    /// Calls `visit` with each of a node's edges and its code, borrowed from
    /// the record where the record carries codes. False when the node has no
    /// record.
    pub(super) async fn each_edge<F>(
        &self,
        m: usize,
        id: NodeId,
        reads: &mut CodeReads<'_>,
        mut visit: F,
    ) -> Result<bool>
    where
        F: EachEdgeCallback,
    {
        if self.params.resident_codes {
            let Some((record, _)) = self.record_under(m, id, reads).await? else {
                return Ok(false);
            };
            for (id, code) in record.neighbors {
                visit(id, Cow::Owned(code));
            }
            return Ok(true);
        }
        reads.saw(id);
        let key = codec::record_key(id);
        let Some(bytes) = self.store().get_aux(codec::GRAPH, &key).await? else {
            return Ok(false);
        };
        let edges = codec::record_edges(&bytes, m)?;
        for (id, code) in edges {
            visit(id, Cow::Borrowed(code));
        }
        Ok(true)
    }

    /// Writes the record's edges under `cluster`. A resident-codes record
    /// holds only ids; the node's own code is written once, by
    /// [`link`](Self::link).
    pub(super) async fn put_record(
        &mut self,
        id: NodeId,
        cluster: Option<u32>,
        record: &Record,
    ) -> Result<()> {
        let bytes = self.record_bytes(record);
        self.stage_put(codec::GRAPH, &codec::graph_key(id, cluster), &bytes)
            .await
    }

    /// `record` as the index's layout stores it.
    pub(super) fn record_bytes(&self, record: &Record) -> Vec<u8> {
        if self.params.resident_codes {
            codec::encode_ids(&record.neighbors)
        } else {
            codec::encode_record(record)
        }
    }

    /// A node's code and cluster, from the cache where it has them.
    pub(super) async fn code(&self, m: usize, id: NodeId) -> Result<Option<Coded>> {
        self.code_under(m, id, &mut self.write_reads()).await
    }

    /// What a write reads codes under: the version of the merge it is
    /// part of, and no version, so no cache, outside one.
    pub(super) fn write_reads(&self) -> CodeReads<'static> {
        CodeReads {
            version: self.merging.version,
            ..CodeReads::default()
        }
    }

    /// The cache a read of `id` under `version` may use: none outside a
    /// version, and none for a node whose code this merge staged, which
    /// only the merge and its transaction hold.
    pub(super) fn cache_for(
        &self,
        id: NodeId,
        version: Option<Version>,
    ) -> Option<&Arc<CodeCache>> {
        let codes = self.codes.as_ref()?;
        (version.is_some() && !self.merging.written.contains_key(&id)).then_some(codes)
    }

    /// What the merge can say of `id`'s code without reading it: the code it
    /// staged and kept, `Some(None)` if it deleted it, and `None` if it did
    /// neither, or staged a code it did not keep.
    pub(super) fn written_code(&self, id: NodeId) -> Option<Option<&Coded>> {
        match self.merging.written.get(&id)? {
            Written::Held(coded) => Some(Some(coded)),
            Written::Deleted => Some(None),
            Written::InTransaction => None,
        }
    }

    /// Notes that the merge has put `id`'s code (`coded` is `Some`) or
    /// deleted it. While a reload of the index runs no room is taken for the
    /// code: the reload dropped the old codes to have that room.
    fn note_code_written(&mut self, id: NodeId, coded: Option<(&[u8], Option<u32>)>) {
        // Held from the check until the room is taken: a reload beginning
        // between the two would find the room it freed already gone.
        let codes = self.codes.as_deref();
        self.merging
            .note(id, coded, || codes.and_then(CodeCache::hold_room));
    }

    /// [`code`](Self::code) under a search's `reads`.
    async fn code_under(
        &self,
        m: usize,
        id: NodeId,
        reads: &mut CodeReads<'_>,
    ) -> Result<Option<Coded>> {
        reads.saw(id);
        if let Some((own, coded)) = &reads.own {
            if *own == id {
                return Ok(Some(coded.clone()));
            }
        }
        if let Some(written) = self.written_code(id) {
            return Ok(written.cloned());
        }
        let cache = self.cache_for(id, reads.version);
        if let Some(coded) = cache.and_then(|codes| codes.get_at(id, reads.version)) {
            return Ok(Some(coded));
        }
        let coded = self.stored_code(m, id).await?;
        if let (Some(codes), Some(coded)) = (cache, &coded) {
            let kept = codes.insert_at(id, coded.clone(), reads.version);
            reads.refused += usize::from(!kept);
        }
        Ok(coded)
    }

    /// A node's code and cluster as the transaction reads them.
    pub(super) async fn stored_code(&self, m: usize, id: NodeId) -> Result<Option<Coded>> {
        let Some(bytes) = self
            .store()
            .get_aux(codec::CODE, &codec::record_key(id))
            .await?
        else {
            return Ok(None);
        };
        let (code, cluster) = codec::decode_code(&bytes, m)?;
        Ok(Some((code.to_vec(), cluster)))
    }

    /// Reloads the cache when a merge or a training has run since it was
    /// loaded, unless another search is already reloading it.
    ///
    /// Reads the codes from this store and publishes them to every reader of
    /// `version`, so a store holding a merge's own staged codes must not
    /// load (see [`MergeCodes`]). One store with uncommitted codes does: a
    /// search inside an explicit transaction that itself trained the index
    /// publishes that transaction's codes under the random training ID it
    /// drew. No other reader has that ID, and the next load of a committed
    /// version replaces them.
    pub(super) async fn refresh_codes(&self, m: usize, version: Version) -> Result<()> {
        let Some(cache) = &self.codes else {
            return Ok(());
        };
        if !self.params.resident_codes || cache.is_current(version) {
            return Ok(());
        }
        let Some(mut reload) = cache.begin_reload(version) else {
            return Ok(());
        };
        self.store()
            .iterate_aux_while(codec::CODE, b"", &mut |key: &[u8], value: &[u8]| {
                let (code, cluster) = codec::decode_code(value, m)?;
                reload.insert(codec::id_from_key(key)?, code, cluster)
            })
            .await?;
        reload.finish();
        Ok(())
    }

    /// The cluster a new node's record joins: that of the nearest of the
    /// first [`CLUSTER_CANDIDATES`] nodes its walk found whose cluster has
    /// room, or else a cluster of its own. The choice only places the record,
    /// so a cluster read from another generation costs locality, never
    /// correctness.
    pub(super) async fn choose_cluster<I>(
        &self,
        m: usize,
        id: NodeId,
        visited: I,
        sizes: &mut ClusterSizes,
    ) -> Result<u32>
    where
        I: Iterator<Item = NodeId> + Send,
    {
        let capacity = self.params.cluster_capacity();
        for near in visited.filter(|near| *near != id).take(CLUSTER_CANDIDATES) {
            let Some((_, Some(tag))) = self.code(m, near).await? else {
                continue;
            };
            if self.cluster_size(sizes, tag).await? < capacity {
                return Ok(tag);
            }
        }
        Ok(codec::cluster_tag(id))
    }

    pub(super) async fn cluster_size(&self, sizes: &mut ClusterSizes, tag: u32) -> Result<usize> {
        if let Some(size) = sizes.0.get(&tag) {
            return Ok(*size);
        }
        let mut size = 0;
        self.store()
            .iterate_aux(codec::GRAPH, &tag.to_be_bytes(), &mut |key, _| {
                size += usize::from(key.len() == 12);
                Ok(())
            })
            .await?;
        sizes.0.insert(tag, size);
        Ok(size)
    }

    /// The cluster the entry of an empty graph starts: its own, where codes
    /// are resident.
    pub(super) async fn found_cluster(
        &mut self,
        sizes: &mut ClusterSizes,
        id: NodeId,
        code: &[u8],
    ) -> Result<Option<u32>> {
        if !self.params.resident_codes {
            return Ok(None);
        }
        let tag = codec::cluster_tag(id);
        sizes.add(tag);
        self.put_code(id, code, Some(tag)).await?;
        Ok(Some(tag))
    }

    /// Stages `id`'s code, which from here on only this merge's transaction
    /// holds (see [`MergeCodes`]).
    pub(super) async fn put_code(
        &mut self,
        id: NodeId,
        code: &[u8],
        cluster: Option<u32>,
    ) -> Result<()> {
        self.note_code_written(id, Some((code, cluster)));
        self.stage_put(
            codec::CODE,
            &codec::record_key(id),
            &codec::encode_code(code, cluster),
        )
        .await
    }

    /// Stages the delete of `id`'s code, which the merge's transaction then
    /// reads as gone while the committed generation still holds it.
    pub(super) async fn delete_code(&mut self, id: NodeId) -> Result<()> {
        self.note_code_written(id, None);
        self.stage_delete(codec::CODE, &codec::record_key(id)).await
    }
}

pub(super) trait EachEdgeCallback: FnMut(NodeId, Cow<'_, [u8]>) {}

impl<CallbackImplementation> EachEdgeCallback for CallbackImplementation where
    CallbackImplementation: FnMut(NodeId, Cow<'_, [u8]>) + ?Sized
{
}
