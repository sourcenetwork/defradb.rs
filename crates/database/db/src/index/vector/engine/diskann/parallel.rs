//! A merge on several threads: the reads and distance work of a chunk of
//! inserts, or of patches, run ahead of it on the merge's threads, and one
//! thread applies them to the transaction in the serial merge's order
//! (`proofs/tla/DiskAnnParallelMerge.tla`). The merge commits byte for byte
//! what it commits on one thread.
//!
//! Two things one insert writes change what a later insert of the same slice
//! reads: the records and codes of the node itself, which a walk may reach,
//! and the entry point of an empty graph. A plan notes whether its walk read
//! the keys of a node linked before it in its chunk, and which entry it
//! started from, and such an insert is planned again once the ones before it
//! are applied. Patches rewrite one record each and read only it and codes no
//! patch writes, so none depends on another.
//!
//! Everything else a merge decides by, its byte budget, the cluster sizes and
//! the graph's live count, is read and written only as the plans are applied.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use rapidhash::RapidHashMap;
use regolith::sync::ArrayQueue;

use super::codec::GraphState;
use super::merge::Round;
use super::params::CLUSTER_CANDIDATES;
use super::record::{ClusterSizes, Watch};
use super::DiskAnn;
use crate::index::error::{Error, Result};
use crate::index::vector::quantize::{ProductQuantizer, Quantizer};
use crate::index::vector::store::{NodeId, VectorNodeStore};

/// Bytes of planned results one chunk holds at most, past its first: the
/// out-edges of its inserts, or the rewritten records of its patches. This is
/// working memory of the running merge, freed as each chunk is applied, and
/// not charged to the vector memory budget, which bounds what indexes keep
/// between searches. Each thread also holds one walk, as a search does.
const CHUNK_BYTES: u64 = 16 * 1024 * 1024;

/// Inserts a chunk plans for each thread. A longer chunk keeps threads busy
/// longer but plans more walks against a graph its own inserts will change.
const INSERTS_PER_THREAD: usize = 8;

/// Patches a chunk plans for each thread. No patch depends on another, and
/// each is short.
const PATCHES_PER_THREAD: usize = 64;

/// The threads one merge runs on: the caller's and `threads - 1` beside it.
#[derive(Debug, Clone)]
pub struct MergeCrew {
    threads: usize,
    /// Places the threads the merge starts at background priority.
    pool: Option<workers::Pool>,
    /// Set once nothing waits for the merge any more.
    cancelled: Arc<AtomicBool>,
    /// Set once the database closes.
    closing: Arc<AtomicBool>,
}

impl MergeCrew {
    /// A crew of `threads`, the caller's among them.
    pub fn new(threads: usize) -> Self {
        Self {
            threads,
            pool: None,
            cancelled: Arc::default(),
            closing: Arc::default(),
        }
    }

    /// Places the crew's threads with `pool` and stops the merge once
    /// `cancelled` or `closing` is set.
    pub(crate) fn under(
        threads: usize,
        pool: Option<workers::Pool>,
        cancelled: Arc<AtomicBool>,
        closing: Arc<AtomicBool>,
    ) -> Self {
        Self {
            threads,
            pool,
            cancelled,
            closing,
        }
    }

    /// Places the calling thread, one the merge started, as an index merge's:
    /// on any of the pool's CPUs, at background priority.
    pub(crate) fn place(&self) {
        if let Some(pool) = &self.pool {
            pool.place_current_thread(workers::ThreadClass::IndexMerge);
        }
    }

    pub(crate) fn stopped(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst) || self.closing.load(Ordering::SeqCst)
    }

    /// An error once the merge is to stop, which discards its transaction.
    pub(super) fn check(&self) -> Result<()> {
        if self.stopped() {
            return Err(Error::Other(
                "vector index: the DISKANN merge was stopped: the database is closing or \
                 nothing waits for the merge"
                    .into(),
            ));
        }
        Ok(())
    }

    /// Whether a merge called here may start threads and wait for them: a
    /// pool worker never does.
    fn applies(&self) -> bool {
        self.threads > 1 && !workers::on_worker()
    }

    /// How many items of at most `bytes` of result one chunk takes.
    fn chunk_len(&self, bytes: u64, per_thread: usize) -> usize {
        let fit = usize::try_from(CHUNK_BYTES / bytes.max(1)).unwrap_or(usize::MAX);
        self.threads.saturating_mul(per_thread).min(fit).max(1)
    }

    /// `work` of every item, on the caller and its helpers, in the items'
    /// order. A thread the OS refuses leaves its share to the others. A panic
    /// in `work` resumes on the caller once every thread has ended.
    fn run<T, O, F>(&self, items: Vec<T>, work: F) -> Vec<Result<O>>
    where
        T: Send,
        O: Send,
        F: PlanItem<T, O>,
    {
        let len = items.len();
        let queue = ArrayQueue::new(len.max(1));
        for item in items.into_iter().enumerate() {
            // The queue is sized for every item.
            let _ = queue.push(item);
        }
        let drain = || {
            let mut done = Vec::new();
            while let Some((at, item)) = queue.pop() {
                let result = self.check().and_then(|()| {
                    workers::block_on(work(item))
                        .unwrap_or_else(|error| Err(Error::Other(error.to_string())))
                });
                done.push((at, result));
            }
            done
        };
        let mut done = std::thread::scope(|scope| {
            let helpers: Vec<_> = (1..self.threads.min(len))
                .map_while(|_| {
                    std::thread::Builder::new()
                        .name("diskann-merge".into())
                        .spawn_scoped(scope, || {
                            self.place();
                            drain()
                        })
                        .ok()
                })
                .collect();
            let mut done = drain();
            for helper in helpers {
                match helper.join() {
                    Ok(part) => done.extend(part),
                    Err(panic) => std::panic::resume_unwind(panic),
                }
            }
            done
        });
        done.sort_unstable_by_key(|(at, _)| *at);
        done.into_iter().map(|(_, result)| result).collect()
    }
}

/// What a crew's threads do with one item of a chunk.
trait PlanItem<T, O>: AsyncFn(T) -> Result<O> + Sync {}

impl<F, T, O> PlanItem<T, O> for F where F: AsyncFn(T) -> Result<O> + Sync {}

/// An insert worked out ahead of its turn: everything linking it reads and
/// computes, and nothing it writes.
struct PlannedInsert {
    code: Vec<u8>,
    /// The cluster of the record it already has, `None` for a new node.
    linked: Option<Option<u32>>,
    /// The entry point the walk started from.
    entry: Option<NodeId>,
    /// The nodes a new node's cluster is chosen from, and its out-edges.
    /// Empty for the first node of an empty graph.
    near: Vec<NodeId>,
    neighbors: Vec<(NodeId, Vec<u8>)>,
    /// Whether it read the keys of a node linked before it in its chunk.
    stale: bool,
}

impl<S> DiskAnn<S>
where
    S: VectorNodeStore,
{
    /// The merge's threads, when it has more than its caller's.
    pub(super) fn crew(&self) -> Option<MergeCrew> {
        self.crew.as_ref().filter(|crew| crew.applies()).cloned()
    }

    /// An error once the running merge is to stop.
    pub(super) fn check_stop(&self) -> Result<()> {
        self.crew.as_ref().map_or(Ok(()), MergeCrew::check)
    }

    /// [`merge_slice`](Self::merge_slice) with `crew`'s threads planning
    /// ahead. The budget is spent, and every write staged, in the order the
    /// serial slice does both.
    pub(super) async fn merge_slice_on(
        &mut self,
        crew: &MergeCrew,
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
        let planned_bytes = out_degree * (m as u64 + 32) + 512;
        let mut owed: BTreeMap<NodeId, Vec<(NodeId, Vec<u8>)>> = BTreeMap::new();
        let mut dealt = 0;
        'slice: for chunk in ids.chunks(crew.chunk_len(planned_bytes, INSERTS_PER_THREAD)) {
            let more = insert_bound + (owed.len() as u64 + out_degree) * record_bound;
            if !self.has_room(round, more) {
                break;
            }
            let positions: RapidHashMap<NodeId, usize> = chunk
                .iter()
                .enumerate()
                .rev()
                .map(|(at, &id)| (id, at))
                .collect();
            let planned = {
                let engine = &*self;
                let entry = graph.entry;
                crew.run((0..chunk.len()).collect(), async |at| {
                    let watch = Watch::new(&positions, at);
                    engine.plan_insert(pq, entry, chunk[at], Some(watch)).await
                })
            };
            for (&id, planned) in chunk.iter().zip(planned) {
                let more = insert_bound + (owed.len() as u64 + out_degree) * record_bound;
                if !self.has_room(round, more) {
                    break 'slice;
                }
                crew.check()?;
                dealt += 1;
                // The read of the node the commit validates: the plan's own
                // is not validated, so a plan the budget cuts off fails no
                // commit over a node it never took.
                self.store().get_node_stored(id).await?;
                let Some(mut insert) = planned? else {
                    continue;
                };
                if insert.stale || insert.entry != graph.entry {
                    let Some(again) = self.plan_insert(pq, graph.entry, id, None).await? else {
                        continue;
                    };
                    insert = again;
                }
                let (code, neighbors) = self.apply_insert(graph, sizes, id, insert).await?;
                for (neighbor, _) in neighbors {
                    owed.entry(neighbor).or_default().push((id, code.clone()));
                }
            }
        }

        let patches = crew.chunk_len(record_bound, PATCHES_PER_THREAD);
        let mut owed = owed.into_iter();
        loop {
            let chunk: Vec<_> = owed.by_ref().take(patches).collect();
            if chunk.is_empty() {
                return Ok(dealt);
            }
            let planned = {
                let engine = &*self;
                crew.run(chunk, async |(target, edges)| {
                    engine.plan_back_edges(pq, target, edges).await
                })
            };
            for patch in planned {
                crew.check()?;
                if let Some(patch) = patch? {
                    self.stage_patch(patch).await?;
                }
            }
        }
    }

    /// What linking `id` in from `entry` would do to the graph as it is,
    /// without writing. `None` for a node the merge skips. `watch` notes
    /// whether the walk read the keys of a node linked before this one.
    async fn plan_insert(
        &self,
        pq: &ProductQuantizer,
        entry: Option<NodeId>,
        id: NodeId,
        watch: Option<Watch<'_>>,
    ) -> Result<Option<PlannedInsert>> {
        let Some(node) = self.store().peek_node(id).await? else {
            return Ok(None);
        };
        if node.deleted || node.vector.is_empty() {
            return Ok(None);
        }
        let m = pq.code_len();
        let mut code = vec![0u8; m];
        pq.encode(&node.vector, &mut code);
        let mut reads = self.write_reads();
        reads.watch = watch;
        let linked = self
            .locate_under(m, id, &mut reads)
            .await?
            .map(|located| located.cluster);
        // Linking writes a re-linked node's new code before it walks, so the
        // walk ranks the node by it.
        if let (true, Some(cluster)) = (self.params.resident_codes, linked) {
            reads.own = Some((id, (code.clone(), cluster)));
        }
        let (mut near, mut neighbors) = (Vec::new(), Vec::new());
        if let Some(entry) = entry {
            let visited = self.walk_from(pq, entry, &node.vector, &mut reads).await?;
            if self.params.resident_codes && linked.is_none() {
                near = visited
                    .iter()
                    .map(|visit| visit.id)
                    .filter(|near| *near != id)
                    .take(CLUSTER_CANDIDATES)
                    .collect();
            }
            neighbors = self.out_edges(pq, id, &node.vector, visited);
        }
        Ok(Some(PlannedInsert {
            code,
            linked,
            entry,
            near,
            neighbors,
            stale: reads.watch.is_some_and(|watch| watch.stale()),
        }))
    }

    /// Writes what `insert` planned, as [`link`](Self::link) would: its code
    /// and its out-edges.
    async fn apply_insert(
        &mut self,
        graph: &mut GraphState,
        sizes: &mut ClusterSizes,
        id: NodeId,
        insert: PlannedInsert,
    ) -> Result<(Vec<u8>, Vec<(NodeId, Vec<u8>)>)> {
        let PlannedInsert {
            code,
            linked,
            entry,
            near,
            neighbors,
            stale: _,
        } = insert;
        self.begin_link(graph, id, &code, linked).await?;
        if entry.is_none() {
            self.found_graph(graph, sizes, id, &code, linked).await?;
            return Ok((code, Vec::new()));
        }
        let cluster = self
            .join_cluster(sizes, id, &code, linked, near.into_iter())
            .await?;
        let neighbors = self.store_link(id, cluster, &code, neighbors).await?;
        Ok((code, neighbors))
    }
}
