//! StreamingMerge (FreshDiskANN §5.3): folding pending inserts and tombstones
//! into the graph.

use std::collections::BTreeMap;
use std::ops::ControlFlow;

use rapidhash::{HashSetExt, RapidHashSet};

use super::codec::{self, GraphState, Record, Version};
use super::graph::decode;
use super::params::{
    CONSOLIDATE_MIN_DELETED, LOG_DELETE_BYTES, MAX_PLAN_DELETED, MAX_PLAN_ENTRIES,
    MAX_PLAN_PENDING, MERGE_MIN_BATCH,
};
use super::record::{ClusterSizes, MergeCodes};
use super::DiskAnn;
use crate::index::error::{Error, Result};
use crate::index::vector::quantize::{ProductQuantizer, Quantizer};
use crate::index::vector::store::{NodeId, VectorNodeStore};

/// Where one merge stands against its budget.
#[derive(Clone, Copy)]
pub(super) struct Round {
    /// The bytes the engine had counted when the merge began.
    start: u64,
    /// What the merge has set aside for the pending-log truncation it ends
    /// with.
    reserve: u64,
}

/// What one merge will do, read from a snapshot.
///
/// Taking it on one transaction and applying it on another is what lets the
/// merge avoid range reads: its own transaction only reads and writes the keys
/// the plan names, so inserts appending to the pending log meanwhile cannot
/// abort it. Whatever they add waits for the next plan.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MergePlan {
    /// The durable build this plan read, independent of graph training state.
    pub epoch: u32,
    /// Pending inserts to link in, in log order, at most [`MAX_PLAN_PENDING`].
    pub pending: Vec<NodeId>,
    /// For each of `pending`, the position of the last log entry before that
    /// vector's first one (0 when none): what a merge that links only a
    /// prefix of `pending` truncates through, and no further.
    pub before: Vec<u64>,
    /// The newest log position `pending` was read through: what the merge
    /// truncates through when it links all of `pending`, and no further
    /// (`proofs/tla/PendingCache.tla`).
    pub through: u64,
    /// How many log entries `pending` and `through` were read from; what
    /// truncating them is at most.
    pub entries: usize,
    /// Tombstones to consolidate, at most [`MAX_PLAN_DELETED`]. Empty unless
    /// enough accumulated to be worth the pass over every record that
    /// finding their in-edges takes.
    pub deleted: Vec<NodeId>,
    /// Graph nodes with an edge to something in `deleted`.
    pub affected: Vec<NodeId>,
}

impl MergePlan {
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty() && self.deleted.is_empty()
    }

    /// The log position a merge that dealt with the first `consumed` of
    /// `pending` truncates through: every entry up to it belongs to one of
    /// them.
    fn through_after(&self, consumed: usize) -> u64 {
        debug_assert_eq!(
            self.before.len(),
            self.pending.len(),
            "a plan names where each of its pending vectors starts"
        );
        match self.before.get(consumed) {
            Some(&before) => before,
            None => self.through,
        }
    }
}

/// What one merge did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MergeOutcome {
    /// The pending vectors it dealt with, from the front of the plan's: each
    /// linked in, or skipped because it was deleted. The log is truncated
    /// through the last of them.
    pub consumed: usize,
    /// Bytes it staged, as the storage engine will log them.
    pub staged_bytes: u64,
    /// Whether it dealt with everything its plan named. Otherwise it stopped
    /// at its byte budget and the next plan carries on.
    pub complete: bool,
    /// The version of the graph once this merge commits, or `None` for a
    /// merge that changed nothing. The codes of the versions it makes old are
    /// released then.
    pub version: Option<Version>,
}

/// The engine while a merge runs. What the merge keeps of the codes it writes,
/// and the room they take, goes when this is dropped: with the merge done,
/// failed or cancelled.
struct Merging<'engine, S>(&'engine mut DiskAnn<S>);

impl<S> Drop for Merging<'_, S> {
    fn drop(&mut self) {
        self.0.merging = MergeCodes::default();
    }
}

impl<S> DiskAnn<S>
where
    S: VectorNodeStore,
{
    /// Whether at least `wanted` entries of `kind` exist, counting no further.
    async fn aux_at_least(&self, kind: u8, wanted: usize) -> Result<bool> {
        Ok(self.aux_ids(kind, wanted).await?.len() >= wanted)
    }

    /// The first `limit` ids of `kind`, in key order.
    async fn aux_ids(&self, kind: u8, limit: usize) -> Result<Vec<NodeId>> {
        let mut ids = Vec::new();
        if limit == 0 {
            return Ok(ids);
        }
        let stop = "vector index: DISKANN aux scan stopped early";
        match self
            .store()
            .iterate_aux(kind, b"", &mut |key, _| {
                ids.push(codec::id_from_key(key)?);
                if ids.len() < limit {
                    Ok(())
                } else {
                    Err(Error::Other(stop.into()))
                }
            })
            .await
        {
            Ok(()) => Ok(ids),
            Err(_) if ids.len() >= limit => Ok(ids),
            Err(err) => Err(err),
        }
    }

    /// Tombstones worth a consolidation pass: a tenth of the graph, and never
    /// fewer than [`CONSOLIDATE_MIN_DELETED`].
    fn consolidation_threshold(graph: &GraphState) -> usize {
        CONSOLIDATE_MIN_DELETED.max(graph.live / 10) as usize
    }

    pub(super) async fn merge_due(&self) -> Result<bool> {
        if self.store().pending_log_tail().await?.is_some() {
            return Ok(true);
        }
        let threshold = Self::consolidation_threshold(&self.graph_state().await?);
        self.aux_at_least(codec::DELETED, threshold).await
    }

    /// The first [`MAX_PLAN_PENDING`] distinct vectors the pending log
    /// inserts, oldest first, where each one's first entry sits in the log,
    /// reading at most [`Self::plan_entry_cap`] entries; the position of the
    /// last entry read, and how many were read.
    async fn plan_pending(&self, m: usize) -> Result<(Vec<NodeId>, Vec<u64>, u64, usize)> {
        let cap = self.plan_entry_cap();
        let mut pending = Vec::new();
        let mut before = Vec::new();
        let mut seen = RapidHashSet::new();
        let mut through = 0;
        let mut entries = 0;
        self.store()
            .iterate_pending_log(&mut |position, entry| {
                if pending.len() >= MAX_PLAN_PENDING || entries >= cap {
                    return Ok(ControlFlow::Break(()));
                }
                let (id, _) = codec::decode_log_entry(entry, m)?;
                if seen.insert(id) {
                    pending.push(id);
                    before.push(through);
                }
                through = position;
                entries += 1;
                Ok(ControlFlow::Continue(()))
            })
            .await?;
        Ok((pending, before, through, entries))
    }

    /// Most pending-log entries one plan reads: [`MAX_PLAN_ENTRIES`], and no
    /// more than a quarter of the merge budget's worth of the deletes that
    /// truncating them stages, so the truncation always fits what the merge
    /// is allowed.
    fn plan_entry_cap(&self) -> usize {
        let by_budget = self.merge_budget / 4 / LOG_DELETE_BYTES;
        MAX_PLAN_ENTRIES.min(by_budget as usize).max(1)
    }

    /// Reads what a merge should do. Empty when untrained or nothing is due.
    pub async fn merge_plan(&self) -> Result<MergePlan> {
        let Some(trained) = self.trained().await? else {
            return Ok(MergePlan::default());
        };
        let m = trained.m as usize;
        let (pending, before, through, entries) = self.plan_pending(m).await?;
        let threshold = Self::consolidation_threshold(&self.graph_state().await?);
        if !self.aux_at_least(codec::DELETED, threshold).await? {
            return Ok(MergePlan {
                epoch: self.store().epoch(),
                pending,
                before,
                through,
                entries,
                ..MergePlan::default()
            });
        }

        // Key order is id order, so the tombstones kept are the lowest ids.
        let deleted = self.aux_ids(codec::DELETED, MAX_PLAN_DELETED).await?;
        let planned: RapidHashSet<NodeId> = deleted.iter().copied().collect();
        let mut affected = Vec::new();
        self.store()
            .iterate_aux(codec::GRAPH, b"", &mut |key, value| {
                let id = codec::graph_id(key)?;
                // A planned tombstone counts too: one re-inserted before the
                // round applies is live again, and its edges into the other
                // tombstones are patched like any node's.
                let neighbors = codec::neighbor_ids(value, m, self.params.resident_codes)?;
                if neighbors.iter().any(|n| *n != id && planned.contains(n)) {
                    affected.push(id);
                }
                Ok(())
            })
            .await?;
        // Clustered keys scan in cluster order; id order keeps the first
        // affected node, a deleted entry's replacement, what it was.
        affected.sort();
        Ok(MergePlan {
            epoch: self.store().epoch(),
            pending,
            before,
            through,
            entries,
            deleted,
            affected,
        })
    }

    /// Loads the shared codes of the version this store reads, ahead of the
    /// merge of `plan`, so it reads them from memory instead of one point read
    /// each. A load scans every code, so only a plan whose merge reads enough
    /// of them to pay for that loads (see
    /// [`SCANNED_CODES_PER_READ`](super::params::SCANNED_CODES_PER_READ)).
    /// Any other merge reads what the cache already holds of this version and
    /// the rest from its transaction, and writes the same graph. Nothing is
    /// loaded either when the index has no shared cache or no resident codes,
    /// the cache already holds this version, or another search is loading it.
    ///
    /// Meant for the read-only snapshot a plan is made on, which holds only
    /// committed state: the load publishes what it reads for every search of
    /// that version, so a transaction with a merge's own writes in it must
    /// not load (see `MergeCodes` in `record.rs`).
    pub async fn load_codes(&self, plan: &MergePlan) -> Result<()> {
        if self.codes.is_none() || !self.params.resident_codes {
            return Ok(());
        }
        let Some(trained) = self.trained().await? else {
            return Ok(());
        };
        let graph = self.graph_state().await?;
        if !self
            .params
            .pays_for_code_load(plan.pending.len(), plan.affected.len(), graph.live)
        {
            return Ok(());
        }
        let version = trained.version(self.store().epoch(), &graph);
        self.refresh_codes(trained.m as usize, version).await
    }

    /// Applies `plan`: consolidates its tombstones, then links its pending
    /// inserts in slices, each slice's back-edges patched in before the next
    /// is linked.
    ///
    /// It stages at most about the merge budget ([`MERGE_TXN_BYTES`](super::MERGE_TXN_BYTES)): past
    /// it a merge stops taking work, commits what it did, and leaves the rest
    /// to the next plan. A merge never stops mid-insert, so the graph and the
    /// log it commits agree: the log is truncated through the entries of the
    /// vectors it linked and no further, so the entries it left stay pending.
    ///
    /// Reads and writes only the keys `plan` names, plus the records a walk
    /// expands and the graph state. An entry the plan names that changed since
    /// the snapshot is handled as it now is: a pending insert deleted meanwhile
    /// is skipped, a tombstone re-inserted meanwhile is kept, and a vector
    /// updated meanwhile is linked as it now is, its newer log entry linking
    /// it again in the next merge.
    ///
    /// With a shared code cache, the codes the merge ranks by come from the
    /// cache wherever it holds those of the version the merge's
    /// transaction reads, and from the transaction otherwise and for every
    /// code the merge itself writes (`MergeCodes` in `record.rs`).
    /// The output is the same either way.
    pub async fn merge(&mut self, plan: MergePlan) -> Result<MergeOutcome> {
        let merging = Merging(self);
        merging.0.apply(plan).await
    }

    pub(super) async fn apply(&mut self, plan: MergePlan) -> Result<MergeOutcome> {
        let nothing = MergeOutcome {
            complete: true,
            ..MergeOutcome::default()
        };
        if plan.epoch != self.store().epoch() {
            return Ok(nothing);
        }
        let Some(trained) = self.trained().await? else {
            return Ok(nothing);
        };
        if plan.is_empty() {
            return Ok(nothing);
        }
        // A clear or a drop removes a build a page at a time, in key order,
        // codebook 0 first. A shared quantizer and shared codes would leave
        // the merge no other read of what goes first, so it reads it: a
        // merge of a build being cleared fails or conflicts. A truncate moves
        // the index to another epoch first and clears the old one afterwards;
        // the read of the live epoch that opened this store conflicts then.
        let first = self
            .store()
            .get_aux(codec::CODEBOOK, &0u32.to_be_bytes())
            .await?;
        if first.is_none() {
            return Err(Error::Other("vector index: codebook 0 is missing".into()));
        }
        let pq = self.quantizer(&trained).await?;
        pq.prepare_encode();
        let mut graph = self.graph_state().await?;
        // Only an engine with shared resident codes has any use for the
        // version.
        if let Some(codes) = self.codes.as_ref().filter(|_| self.params.resident_codes) {
            let version = trained.version(self.store().epoch(), &graph);
            self.merging = MergeCodes::at(version, codes.budget());
        }
        let round = Round {
            start: self.staged,
            // What the truncation at the end of the merge will stage at
            // most: a delete for each entry the plan read.
            reserve: plan.entries as u64 * LOG_DELETE_BYTES,
        };
        let start = round.start;

        let mut consolidated = true;
        if !plan.deleted.is_empty() {
            consolidated = self
                .consolidate(&pq, &mut graph, &plan.deleted, &plan.affected, round)
                .await?;
        }

        // A merge that ran out of room consolidating has none left for
        // inserts, so it links nothing.
        let slice = MERGE_MIN_BATCH.max(graph.live as usize / 10);
        let mut sizes = ClusterSizes::default();
        let mut consumed = 0;
        #[cfg(not(target_arch = "wasm32"))]
        let crew = self.crew();
        for ids in plan.pending.chunks(slice) {
            #[cfg(not(target_arch = "wasm32"))]
            let dealt = match &crew {
                Some(crew) => {
                    self.merge_slice_on(crew, &pq, &mut graph, &mut sizes, ids, round)
                        .await?
                }
                None => {
                    self.merge_slice(&pq, &mut graph, &mut sizes, ids, round)
                        .await?
                }
            };
            #[cfg(target_arch = "wasm32")]
            let dealt = self
                .merge_slice(&pq, &mut graph, &mut sizes, ids, round)
                .await?;
            consumed += dealt;
            if dealt < ids.len() {
                break;
            }
        }
        graph.generation += 1;
        self.put_graph_state(&graph).await?;
        if consumed > 0 {
            self.truncate_pending_log(plan.through_after(consumed))
                .await?;
        }
        Ok(MergeOutcome {
            consumed,
            staged_bytes: self.staged - start,
            complete: consolidated && consumed == plan.pending.len(),
            version: Some(trained.version(self.store().epoch(), &graph)),
        })
    }

    /// Drops the log entries through `through`, the ones the plan linked:
    /// entries past it are still pending. A search at the new generation loads
    /// its copy by a scan, so it never needs the dropped ones; a search still
    /// at an older snapshot reads them there. Each position is a delete the
    /// merge's byte count includes.
    pub(super) async fn truncate_pending_log(&mut self, through: u64) -> Result<()> {
        if let Some(tail) = self.store().pending_log_tail().await? {
            if tail <= through {
                self.store_mut().truncate_pending_log(tail, through).await?;
                self.staged += (through - tail + 1) * LOG_DELETE_BYTES;
            }
        }
        Ok(())
    }

    /// The insert and patch phases for one slice of pending inserts. Stops
    /// taking inserts once the ones taken, with the back-edges they owe,
    /// could not all be staged within the merge's budget, and returns how
    /// many of `ids` it dealt with.
    async fn merge_slice(
        &mut self,
        pq: &ProductQuantizer,
        graph: &mut GraphState,
        sizes: &mut ClusterSizes,
        ids: &[NodeId],
        round: Round,
    ) -> Result<usize> {
        let m = pq.code_len();
        let record_bound = self.params.record_bound(m);
        let insert_bound = self.params.insert_bound(m);
        let out_degree = u64::from(self.params.r);
        // Insert phase: link each node, buffering the back-edges it is owed
        // (the paper's Δ) rather than rewriting each neighbour per insert.
        let mut owed: BTreeMap<NodeId, Vec<(NodeId, Vec<u8>)>> = BTreeMap::new();
        let mut dealt = 0;
        for &id in ids {
            // What staging this insert and then patching every neighbour
            // owed a back-edge, this one's included, could take at most.
            let more = insert_bound + (owed.len() as u64 + out_degree) * record_bound;
            if !self.has_room(round, more) {
                break;
            }
            dealt += 1;
            let Some(node) = self.store().get_node(id).await? else {
                continue;
            };
            // No vector to place: a document that no longer holds one.
            if node.deleted || node.vector.is_empty() {
                continue;
            }
            let mut code = vec![0u8; m];
            pq.encode(&node.vector, &mut code);
            for (neighbor, _) in self.link(pq, graph, sizes, id, &node.vector, &code).await? {
                owed.entry(neighbor).or_default().push((id, code.clone()));
            }
        }

        // Patch phase: each owed neighbour is read and written once. Never
        // cut short: a node linked without its back-edges is one no walk
        // reaches.
        for (neighbor, edges) in owed {
            self.add_back_edges(pq, neighbor, edges).await?;
        }
        Ok(dealt)
    }

    /// Whether a merge in `round` can stage `more` and stay within its
    /// budget, with what it has set aside for its truncation. It always can
    /// while it has staged nothing, so a merge whose first insert alone
    /// passes the budget still makes progress.
    pub(super) fn has_room(&self, round: Round, more: u64) -> bool {
        self.staged == round.start
            || self.staged - round.start + round.reserve + more <= self.merge_budget
    }

    /// Delete phase (paper Algorithm 4): every node with an edge to a
    /// tombstone takes that tombstone's out-edges in its place, re-pruned, and
    /// the tombstones' records are dropped.
    ///
    /// A tombstone re-inserted since the plan was taken has left the delete
    /// list and is kept.
    ///
    /// Stops, returning `false`, when the next node's record would pass the
    /// merge's budget. The nodes it patched stay patched, which drops their
    /// edges to the tombstones, and the tombstones and their records stay
    /// until a later merge, planned from what is left, patches the rest and
    /// returns `true`.
    async fn consolidate(
        &mut self,
        pq: &ProductQuantizer,
        graph: &mut GraphState,
        planned: &[NodeId],
        affected: &[NodeId],
        round: Round,
    ) -> Result<bool> {
        let m = pq.code_len();
        let mut deleted = RapidHashSet::with_capacity(planned.len());
        for &id in planned {
            if self
                .store()
                .get_aux(codec::DELETED, &codec::record_key(id))
                .await?
                .is_some()
            {
                deleted.insert(id);
            }
        }
        if deleted.is_empty() {
            return Ok(true);
        }

        let record_bound = self.params.record_bound(m);
        let mut fallback_entry = None;
        for &id in affected {
            if deleted.contains(&id) {
                continue;
            }
            // Out of room: what is patched stays patched, and the tombstones
            // stay too, with the edges still into them, until a later merge
            // has patched every node that has one.
            if !self.has_room(round, record_bound) {
                return Ok(false);
            }
            #[cfg(not(target_arch = "wasm32"))]
            self.check_stop()?;
            let Some((record, cluster)) = self.record(m, id).await? else {
                continue;
            };
            let mut edges = Vec::with_capacity(record.neighbors.len());
            for (neighbor, code) in record.neighbors {
                if !deleted.contains(&neighbor) {
                    edges.push((neighbor, code));
                    continue;
                }
                if let Some((gone, _)) = self.record(m, neighbor).await? {
                    edges.extend(
                        gone.neighbors
                            .into_iter()
                            .filter(|(n, _)| *n != id && !deleted.contains(n)),
                    );
                }
            }
            let base = decode(pq, &record.code);
            let neighbors = self.prune(pq, &base, edges);
            self.put_record(
                id,
                cluster,
                &Record {
                    code: record.code,
                    neighbors,
                },
            )
            .await?;
            fallback_entry.get_or_insert(id);
        }

        if graph.entry.is_some_and(|entry| deleted.contains(&entry)) {
            graph.entry = match fallback_entry {
                Some(id) => Some(id),
                None => self.any_live_record(&deleted).await?,
            };
        }
        let mut removed = 0;
        for id in &deleted {
            let key = codec::record_key(*id);
            if let Some(located) = self.locate(m, *id).await? {
                let graph_key = codec::graph_key(*id, located.cluster);
                self.stage_delete(codec::GRAPH, &graph_key).await?;
                self.delete_code(*id).await?;
                removed += 1;
            }
            self.stage_delete(codec::DELETED, &key).await?;
        }
        graph.live = graph.live.saturating_sub(removed);
        Ok(true)
    }

    async fn any_live_record(&self, deleted: &RapidHashSet<NodeId>) -> Result<Option<NodeId>> {
        let mut found = None;
        let stop = "vector index: any_live_record stopped early";
        match self
            .store()
            .iterate_aux(codec::GRAPH, b"", &mut |key, _| {
                let id = codec::graph_id(key)?;
                if deleted.contains(&id) {
                    return Ok(());
                }
                found = Some(id);
                Err(Error::Other(stop.into()))
            })
            .await
        {
            Ok(()) => Ok(None),
            Err(_) if found.is_some() => Ok(found),
            Err(err) => Err(err),
        }
    }
}
