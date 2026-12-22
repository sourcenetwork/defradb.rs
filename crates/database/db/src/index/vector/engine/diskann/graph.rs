//! The walk, linking a node in, and the pruning they share.

use std::ops::ControlFlow;
use std::sync::Arc;

use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};
use std::collections::hash_map::Entry;

use super::codec::{self, GraphState, Record, Trained};
use super::pending_cache::{Copy, Segment, Tag, MAX_PENDING_CACHE_BYTES};
use super::record::{ClusterSizes, CodeReads};
use super::DiskAnn;
use crate::index::error::Result;
use crate::index::vector::engine::ann::{Admit, Candidate, Neighbor};
use crate::index::vector::engine::flat;
use crate::index::vector::engine::select::RobustPrune;
use crate::index::vector::quantize::{ProductQuantizer, Quantizer};
use crate::index::vector::store::{NodeId, VectorNodeStore};
use defra_core::thread_bounds::MaybeSend;
use defra_core::vector::squared_euclidean;

/// A node the walk reached, ranked by its code.
#[derive(Debug, Clone)]
pub(super) struct Visit {
    pub id: NodeId,
    pub distance: f64,
    pub code: Vec<u8>,
}

/// Nearest first; nodes of one code are adjacent, because they share their
/// distance, in id order.
fn by_distance(a: &Visit, b: &Visit) -> std::cmp::Ordering {
    a.distance
        .total_cmp(&b.distance)
        .then_with(|| a.code.cmp(&b.code))
        .then_with(|| a.id.cmp(&b.id))
}

/// Whether `a` and `b` are copies of one code, which share one place in the
/// candidate list. A pending candidate carries no code and is always alone.
fn same_slot(a: &Visit, b: &Visit) -> bool {
    !a.code.is_empty() && a.distance.total_cmp(&b.distance).is_eq() && a.code == b.code
}

/// Cuts `ranked`, sorted by [`by_distance`], after its nearest `l` slots, and
/// returns how many slots it holds.
fn fit(ranked: &mut Vec<Visit>, l: usize) -> usize {
    let mut slots = 0;
    for at in 0..ranked.len() {
        if at == 0 || !same_slot(&ranked[at - 1], &ranked[at]) {
            if slots == l {
                ranked.truncate(at);
                return slots;
            }
            slots += 1;
        }
    }
    slots
}

impl<S> DiskAnn<S>
where
    S: VectorNodeStore,
{
    /// GreedySearch (paper Algorithm 1) over codes: every node expanded, with
    /// its own code, nearest first. One record read per expansion.
    ///
    /// Copies of one code take one of the candidate list's `l` places, so a
    /// group of identical vectors does not crowd the list with a single
    /// vector, and one expansion of the walk's slot budget. Each copy is still
    /// expanded, nearest slot first, because the edges into the group are
    /// spread over its copies and each copy's record holds some of the edges
    /// out of it: reaching a node near the group can take any of them. The
    /// further copies of a slot are what the copy budget pays for.
    ///
    /// Stops after [`walk_budget`](super::DiskAnnParams::walk_budget)
    /// expanded slots and [`walk_copy_budget`](super::DiskAnnParams::walk_copy_budget)
    /// further copies, so what a walk holds is bounded by `l` and `R`, never
    /// by the corpus or a group's size: the frontier keeps `l` slots, and
    /// `seen`, `expanded` and the visited list grow only per expansion. A copy
    /// found but past the copy budget is returned unexpanded.
    pub(super) async fn walk(
        &self,
        pq: &ProductQuantizer,
        entry: NodeId,
        table: &[f32],
        l: usize,
        reads: &mut CodeReads,
    ) -> Result<Vec<Visit>> {
        let m = pq.code_len();
        let Some((start, _)) = self.record_under(m, entry, reads).await? else {
            return Ok(Vec::new());
        };
        let mut frontier = vec![Visit {
            id: entry,
            distance: pq.distance(table, &start.code),
            code: start.code,
        }];
        let mut slots = 1;
        // Each node found, with the nearest distance an edge has given it.
        let mut seen = RapidHashMap::from_iter([(entry, frontier[0].distance)]);
        let mut expanded = RapidHashSet::new();
        // The codes some copy of which was expanded: the slots spent.
        let mut spent: RapidHashSet<Vec<u8>> = RapidHashSet::new();
        let mut copies = 0;
        let mut visited = Vec::new();
        let budget = self.params.walk_budget(l);
        let copy_budget = self.params.walk_copy_budget(l);

        // The nearest node not expanded: the first of its slot while slots are
        // left, or a further copy while copies are left.
        while let Some(next) = frontier
            .iter()
            .find(|visit| {
                !expanded.contains(&visit.id)
                    && if spent.contains(visit.code.as_slice()) {
                        copies < copy_budget
                    } else {
                        spent.len() < budget
                    }
            })
            .cloned()
        {
            expanded.insert(next.id);
            if spent.contains(next.code.as_slice()) {
                copies += 1;
            } else {
                spent.insert(next.code.clone());
            }
            // A neighbour ranked after the frontier's last slot is cut by the
            // fit below, so its code is never copied. A copy of a slot in the
            // frontier is never after it.
            let last = (slots >= l).then(|| frontier[frontier.len() - 1].distance);
            let mut added = Vec::new();
            let mut nearer = Vec::new();
            let found = self
                .each_edge(m, next.id, reads, |id, code| {
                    let distance = pq.distance(table, &code);
                    // An edge holds the code its target had when the edge was
                    // written, so a node updated since is found at its old
                    // place by the edges written before: a later edge, with
                    // the newer code, puts it where it now is.
                    match seen.entry(id) {
                        Entry::Occupied(mut found) => {
                            if distance >= *found.get() || expanded.contains(&id) {
                                return;
                            }
                            found.insert(distance);
                            nearer.push(id);
                        }
                        Entry::Vacant(found) => {
                            found.insert(distance);
                        }
                    }
                    if last.is_none_or(|last| distance.total_cmp(&last).is_le()) {
                        added.push(Visit {
                            id,
                            distance,
                            code: code.into_owned(),
                        });
                    }
                })
                .await?;
            // Absent when consolidation removed it after an edge was read.
            if !found {
                continue;
            }
            visited.push(next);
            if !nearer.is_empty() {
                frontier.retain(|visit| !nearer.contains(&visit.id));
            }
            frontier.append(&mut added);
            frontier.sort_by(by_distance);
            slots = fit(&mut frontier, l);
        }
        // The copies found of the codes expanded, left unexpanded by the
        // copy budget.
        visited.extend(frontier.into_iter().filter(|visit| {
            !expanded.contains(&visit.id) && spent.contains(visit.code.as_slice())
        }));
        visited.sort_by(by_distance);
        Ok(visited)
    }

    /// Walks to `vector`'s neighbourhood and writes `id`'s record with the
    /// out-edges RobustPrune keeps from what the walk expanded. Returns those
    /// out-edges, each of which owes `id` a back-edge.
    ///
    /// `copies` are nodes already linked with this very `code` whose records
    /// nothing points to yet, as the earlier copies of a merge slice are: no
    /// walk can find them, so they join the candidates here and the copies
    /// of one vector keep edges among themselves.
    ///
    /// A node already in the graph keeps the cluster its record is keyed by,
    /// so it never has two records (`proofs/tla/DiskAnnClusterKeys.tla`
    /// `INV_OneRecord`); a new one joins a cluster near it.
    ///
    /// The first node of an empty graph becomes its entry, with no edges.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn link(
        &mut self,
        pq: &ProductQuantizer,
        graph: &mut GraphState,
        sizes: &mut ClusterSizes,
        id: NodeId,
        vector: &[f32],
        code: &[u8],
        copies: &[NodeId],
    ) -> Result<Vec<(NodeId, Vec<u8>)>> {
        let m = pq.code_len();
        let linked = self.locate(m, id).await?.map(|located| located.cluster);
        if linked.is_none() {
            graph.live += 1;
        }
        if let (true, Some(cluster)) = (self.params.resident_codes, linked) {
            self.put_code(id, code, cluster).await?;
        }
        let Some(entry) = graph.entry else {
            graph.entry = Some(id);
            let cluster = match linked {
                Some(cluster) => cluster,
                None => self.found_cluster(sizes, id, code).await?,
            };
            self.put_record(
                id,
                cluster,
                &Record {
                    code: code.to_vec(),
                    neighbors: Vec::new(),
                },
            )
            .await?;
            return Ok(Vec::new());
        };
        let table = pq.distance_table(vector);
        let visited = self
            .walk(
                pq,
                entry,
                &table,
                self.params.l_build as usize,
                &mut CodeReads::default(),
            )
            .await?;
        let cluster = match linked {
            Some(cluster) => cluster,
            None if self.params.resident_codes => {
                let tag = self.choose_cluster(m, id, &visited, sizes).await?;
                sizes.add(tag);
                self.put_code(id, code, Some(tag)).await?;
                Some(tag)
            }
            None => None,
        };
        // Candidates are decoded codes, so the base is compared decoded too:
        // raw and decoded distances agree only while the codebook is exact.
        let base = decode(pq, code);
        let neighbors = self.prune(
            pq,
            id,
            &base,
            visited
                .into_iter()
                .filter(|visit| visit.id != id)
                .map(|visit| (visit.id, visit.code))
                .chain(copies.iter().map(|&copy| (copy, code.to_vec())))
                .collect(),
        );
        self.put_record(
            id,
            cluster,
            &Record {
                code: code.to_vec(),
                neighbors: neighbors.clone(),
            },
        )
        .await?;
        Ok(neighbors)
    }

    /// Insert (paper Algorithm 2), back-edges applied at once: how training
    /// builds the graph one node at a time.
    pub(super) async fn graph_insert(
        &mut self,
        trained: &Trained,
        graph: &mut GraphState,
        sizes: &mut ClusterSizes,
        id: NodeId,
        vector: &[f32],
    ) -> Result<()> {
        let pq = self.quantizer(trained).await?;
        let mut code = vec![0u8; pq.code_len()];
        pq.encode(vector, &mut code);
        for (neighbor, _) in self.link(&pq, graph, sizes, id, vector, &code, &[]).await? {
            self.add_back_edges(&pq, neighbor, vec![(id, code.clone())])
                .await?;
        }
        Ok(())
    }

    /// RobustPrune over decoded codes, as StreamingMerge does: the full
    /// vectors are on disk and the codes are already in hand.
    pub(super) fn prune(
        &self,
        pq: &ProductQuantizer,
        base_id: NodeId,
        base: &[f32],
        edges: Vec<(NodeId, Vec<u8>)>,
    ) -> Vec<(NodeId, Vec<u8>)> {
        let mut codes: RapidHashMap<NodeId, Vec<u8>> = RapidHashMap::with_capacity(edges.len());
        let candidates: Vec<Candidate> = edges
            .into_iter()
            .filter_map(|(id, code)| {
                let vector = decode_shared(pq, &code);
                codes.insert(id, code).is_none().then(|| Candidate {
                    id,
                    distance: squared_euclidean(base, &vector),
                    vector,
                })
            })
            .collect();
        RobustPrune::new(self.params.alpha())
            .select_ranked(base_id, &candidates, self.params.r as usize)
            .into_iter()
            .filter_map(|kept| codes.remove(&kept.id).map(|code| (kept.id, code)))
            .collect()
    }

    /// Every vector the snapshot and the transaction itself have pending,
    /// ranked by the latest code it holds: an update appends a new code, and
    /// the older ones must not take its place (`proofs/tla/PendingCache.tla`
    /// `INV_ScoresLatest`). The transaction's own appends are newer than any
    /// logged entry, so a vector it appended is ranked by its last append.
    async fn pending_candidates(
        &self,
        pq: &ProductQuantizer,
        table: &[f32],
        generation: u64,
        out: &mut Vec<Visit>,
    ) -> Result<()> {
        let m = pq.code_len();
        let start = out.len();
        let mut scanned = RapidHashMap::new();
        let mut latest = |id: NodeId, code: &[u8]| {
            out.push(Visit {
                id,
                distance: pq.distance(table, code),
                code: Vec::new(),
            })
        };
        let mut every = |id: NodeId, code: &[u8]| {
            scanned.insert(id, pq.distance(table, code));
        };
        self.snapshot_pending(m, generation, &mut latest, &mut every)
            .await?;
        let mut own = RapidHashMap::new();
        for entry in self.store().own_pending_log().await? {
            let (id, code) = codec::decode_log_entry(&entry, m)?;
            own.insert(id, pq.distance(table, code));
        }
        if !own.is_empty() {
            let mut index = 0;
            out.retain(|visit| {
                index += 1;
                index <= start || !own.contains_key(&visit.id)
            });
            scanned.retain(|id, _| !own.contains_key(id));
        }
        out.extend(scanned.into_iter().chain(own).map(|(id, distance)| Visit {
            id,
            distance,
            code: Vec::new(),
        }));
        Ok(())
    }

    /// Visits what the snapshot's pending log holds. From the shared copy,
    /// where it provably covers the snapshot, `latest` gets each vector's
    /// latest entry at or before the snapshot's head, once. From a scan of
    /// the log, where the copy may not cover it, `every` gets every entry,
    /// oldest first. A scan the copy could not stand in for reloads it, and
    /// so does a gap too big to fit under the cap: one ordered scan instead
    /// of a point read per missing entry.
    async fn snapshot_pending<L, E>(
        &self,
        m: usize,
        generation: u64,
        latest: &mut L,
        every: &mut E,
    ) -> Result<()>
    where
        L: SnapshotPendingCallback,
        E: SnapshotPendingCallback + MaybeSend,
    {
        let Some(codes) = &self.codes else {
            return self.scan_pending(m, None, every).await;
        };
        let cache = &codes.pending;
        let head = self.store().pending_log_head().await?;
        let copy = cache.load();
        if copy.is_oversized() && copy.tag().is_some_and(|tag| tag.generation >= generation) {
            return self.scan_pending(m, None, every).await;
        }
        let reload = match copy.tag() {
            Some(tag) if tag.generation == generation => {
                if tag.position >= head {
                    copy.for_each_latest_through(head, m, latest);
                    return Ok(());
                }
                if copy.can_hold(head - tag.position, m) {
                    if let Some(added) = self.read_pending_log(m, tag.position, head).await? {
                        let next = Arc::new(copy.caught_up(head, added));
                        next.for_each_latest_through(head, m, latest);
                        codes.publish_pending(next);
                        return Ok(());
                    }
                }
                true
            }
            Some(tag) => tag.generation < generation,
            None => true,
        };
        if !reload {
            return self.scan_pending(m, None, every).await;
        }
        let mut segment = Segment::default();
        self.scan_pending(m, Some(&mut segment), every).await?;
        let tag = Tag {
            generation,
            position: head,
        };
        codes.publish_pending(Arc::new(Copy::loaded(tag, segment)));
        Ok(())
    }

    /// Visits every vector the snapshot's pending log inserts, copying each
    /// into `into` when given one, and stops copying once `into` is past the
    /// cap.
    async fn scan_pending<F>(
        &self,
        m: usize,
        mut into: Option<&mut Segment>,
        visit: &mut F,
    ) -> Result<()>
    where
        F: SnapshotPendingCallback + MaybeSend,
    {
        self.store()
            .iterate_pending_log(&mut |position, entry| {
                let (id, code) = codec::decode_log_entry(entry, m)?;
                if let Some(segment) = into.as_deref_mut() {
                    segment.push(position, id, code);
                    if segment.bytes() > MAX_PENDING_CACHE_BYTES {
                        into = None;
                    }
                }
                visit(id, code);
                Ok(ControlFlow::Continue(()))
            })
            .await
    }

    /// The inserts logged after `from` through `through`, or `None` when an
    /// entry is gone: a truncate the copy did not see, which only a scan can
    /// stand in for.
    async fn read_pending_log(&self, m: usize, from: u64, through: u64) -> Result<Option<Segment>> {
        let mut added = Segment::default();
        for position in from + 1..=through {
            let Some(bytes) = self.store().pending_log_entry(position).await? else {
                return Ok(None);
            };
            let (id, code) = codec::decode_log_entry(&bytes, m)?;
            added.push(position, id, code);
        }
        Ok(Some(added))
    }

    /// Walks the graph and scans the pending codes, then re-ranks with full
    /// vectors the best `L` slots of admitted candidates of both, or `2 * L`
    /// while anything is pending. The copies of one code share a slot, and
    /// every copy of a slot taken is re-ranked, so `k` counts nodes however
    /// many copies the best slots hold.
    ///
    /// A pending node is ranked by its latest pending code. One both in the
    /// graph and pending (an update not merged yet) is ranked once, by the
    /// nearer of that and its graph code; re-ranking reads its current vector.
    ///
    /// Falls back to the exact scan when fewer than `k` survive: a selective
    /// filter, or a corpus smaller than `k`. That scan is bounded by the
    /// corpus, which is what the unrouted query would have read anyway.
    pub(super) async fn search_graph(
        &self,
        trained: &Trained,
        prepared: &[f32],
        k: usize,
        effort: Option<usize>,
        admit: &dyn Admit,
    ) -> Result<Vec<Neighbor>> {
        if k == 0 {
            return Ok(Vec::new());
        }
        if prepared.len() != trained.dimensions as usize {
            return Err(crate::index::error::VectorDimensionMismatch {
                indexed: trained.dimensions as usize,
                got: prepared.len(),
            }
            .into());
        }
        let l = effort.unwrap_or(self.params.l_search as usize).max(k);
        let pq = self.quantizer(trained).await?;
        let table = pq.distance_table(prepared);

        let graph = self.graph_state().await?;
        let activity = self
            .codes
            .as_ref()
            .filter(|_| self.params.resident_codes)
            .and_then(|cache| cache.search());
        self.refresh_codes(pq.code_len(), graph.generation).await?;
        let mut reads = CodeReads {
            generation: Some(graph.generation),
            refused: 0,
        };
        let mut candidates = match graph.entry {
            Some(entry) => self.walk(&pq, entry, &table, l, &mut reads).await?,
            None => Vec::new(),
        };
        if let Some(activity) = activity {
            activity.finish(reads.refused);
        }
        let walked = candidates.len();
        self.pending_candidates(&pq, &table, graph.generation, &mut candidates)
            .await?;
        // The walk and the pending codes share one pool ranked by coarse code
        // distance. While anything is pending, re-rank twice `LSearch` slots of
        // live admitted candidates rather than `LSearch`: a coarse ranking over
        // a large pending set puts true neighbours past the first `LSearch`
        // codes, so the deeper re-rank holds recall near the merged figure at
        // the cost of up to `LSearch` extra slots of successful re-ranks of
        // live admitted candidates per query. Refused, duplicate and deleted
        // candidates may be read and then skipped without filling a slot, so
        // the bound is on successful re-ranks, not all vector reads. A merged
        // index pays none.
        let depth = if candidates.len() > walked {
            l.saturating_mul(2)
        } else {
            l
        };
        candidates.sort_by(by_distance);

        let mut seen = RapidHashSet::new();
        let mut ranked = Vec::with_capacity(candidates.len().min(depth));
        // The slots re-ranked so far, and the last candidate re-ranked, whose
        // copies join its slot after the depth is reached.
        let mut slots = 0;
        let mut last: Option<usize> = None;
        for (at, candidate) in candidates.iter().enumerate() {
            let copy = last.is_some_and(|last| same_slot(&candidates[last], candidate));
            if slots >= depth && !copy {
                break;
            }
            if !seen.insert(candidate.id) || !admit.admits(candidate.id) {
                continue;
            }
            // The document's vector: the node's own where it keeps one, and
            // else the field of the document the node indexes. A node whose
            // document is gone or holds no vector is dropped here, exactly as
            // a tombstone is.
            let Some(node) = self.store().get_node(candidate.id).await? else {
                continue;
            };
            if node.deleted || node.vector.is_empty() {
                continue;
            }
            if !copy {
                slots += 1;
            }
            last = Some(at);
            ranked.push(Neighbor {
                id: candidate.id,
                distance: self.metric.distance_stored(prepared, &node.vector),
            });
        }
        if ranked.len() < k {
            return flat::search_prepared(self.staging.store(), self.metric, prepared, k, admit)
                .await;
        }
        ranked.sort_by(|a, b| {
            a.distance
                .total_cmp(&b.distance)
                .then_with(|| a.id.cmp(&b.id))
        });
        ranked.truncate(k);
        Ok(ranked)
    }
}

pub(super) fn decode(pq: &ProductQuantizer, code: &[u8]) -> Vec<f32> {
    let mut vector = vec![0.0f32; pq.dimensions()];
    pq.decode(code, &mut vector);
    vector
}

/// [`decode`] into a shared vector, written where it is allocated.
fn decode_shared(pq: &ProductQuantizer, code: &[u8]) -> Arc<[f32]> {
    let mut vector: Arc<[f32]> = std::iter::repeat_n(0.0, pq.dimensions()).collect();
    let slot = Arc::get_mut(&mut vector).expect("a vector just allocated has no other owner");
    pq.decode(code, slot);
    vector
}

trait SnapshotPendingCallback: FnMut(NodeId, &[u8]) {}

impl<CallbackImplementation> SnapshotPendingCallback for CallbackImplementation where
    CallbackImplementation: FnMut(NodeId, &[u8]) + ?Sized
{
}
