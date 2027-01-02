//! The background pass that rebuilds HNSW graphs when their waste says so,
//! and merges DiskANN indexes' pending inserts and tombstones into their graphs.

use std::sync::Arc;

use crate::collection::Collection;
use crate::database::DB;
use crate::index::vector::engine::diskann::{MergeOutcome, MAX_PLAN_PENDING};
use crate::index::vector::index::VectorIndex;
use crate::txn::DbTxn;
use schema::{IndexDescription, VectorAlgorithm};

#[cfg(not(target_arch = "wasm32"))]
mod threads;

/// How often the sweep looks for due rebuilds when no interval is
/// configured. A due check is one meta read per HNSW index, so a short
/// interval would be cheap; this stays deliberate because a rebuild that
/// fires is anything but.
pub const DEFAULT_VECTOR_INDEX_SWEEP: std::time::Duration = std::time::Duration::from_secs(60);

/// Yields between indexes so the rest of the core can run. On wasm a worker
/// wake is only a microtask, which never lets a timer, worker message or UI
/// event run, so the page waits for the next browser task instead.
async fn yield_between_indexes() {
    #[cfg(target_arch = "wasm32")]
    n0_future::time::sleep(n0_future::time::Duration::ZERO).await;
    #[cfg(not(target_arch = "wasm32"))]
    workers::yield_now().await;
}

/// Logs and counts a DiskANN merge that did not commit, and returns the
/// reason it counted it under: `conflict` for a conflict with a concurrent
/// update, or for a merge `overtaken` by a drop or a reindex clearing its
/// index, logged at `warn`, which the next sweep retries, and `failed` for
/// anything else, logged at `error` because the next sweep plans the same
/// merge again.
pub fn report_merge_failure(
    collection: &str,
    index: &str,
    error: &crate::Error,
    overtaken: bool,
) -> &'static str {
    if overtaken || error.is_txn_conflict() {
        telemetry::record_vector_merge_error(collection, index, "conflict");
        tracing::warn!(collection, index, error = %error, "DiskANN merge conflicted, retrying next sweep");
        "conflict"
    } else {
        telemetry::record_vector_merge_error(collection, index, "failed");
        tracing::error!(collection, index, error = %error, "DiskANN merge failed; its pending backlog is not draining");
        "failed"
    }
}

/// A DiskANN merge that did not commit.
struct FailedMerge {
    error: crate::Error,
    /// Whether a reindex that rebuilds the index, one no unique index had
    /// stopped, was owed in the transaction the merge failed on.
    reindex_owed: bool,
}

impl From<crate::Error> for FailedMerge {
    fn from(error: crate::Error) -> Self {
        Self {
            error,
            reindex_owed: false,
        }
    }
}

impl FailedMerge {
    /// The failure of a merge step on `txn`, which is discarded. The owed
    /// reindex is read there, so it is what the step saw: by the time the
    /// failure is reported the reindex that cleared the index may have
    /// finished (`proofs/tla/DiskAnnMergeReport.tla`). A record that cannot be
    /// read leaves the failure reported as one.
    async fn on(txn: DbTxn, collection_id: &str, index_id: u32, error: crate::Error) -> Self {
        let owed = match txn.systemstore() {
            Ok(systemstore) => {
                crate::definition::migration::reindex_rebuilds(
                    &systemstore,
                    collection_id,
                    index_id,
                )
                .await
            }
            Err(unread) => Err(unread),
        };
        let reindex_owed = owed.unwrap_or_else(|unread| {
            tracing::warn!(
                collection_id,
                index_id,
                error = %unread,
                "cannot read the owed reindex; the failed DiskANN merge is reported as a failure"
            );
            false
        });
        let _ = txn.discard();
        Self {
            error,
            reindex_owed,
        }
    }
}

/// Commits a merge's transaction, then gives back the shared codes the merge
/// made old. A merge that does not commit releases nothing.
async fn commit_merge(
    txn: DbTxn,
    index: &VectorIndex,
    merged: MergeOutcome,
) -> crate::error::Result<MergeOutcome> {
    txn.commit().await?;
    index.release_merged_codes(&merged);
    Ok(merged)
}

/// How much one sweep does for one DiskANN index before it moves on, so one
/// index's backlog does not hold up the others.
///
/// A merge plan takes at most [`MAX_PLAN_PENDING`] inserts, and a sweep stops
/// once it has taken in eight plans' worth of them, or has run
/// [`SweepWork::MAX_MERGES`] merges whatever each links. A merge that links
/// no vector, one that only consolidates tombstones or ran out of budget doing
/// it, counts as a whole plan, so a backlog of tombstones alone is worked in
/// eight merges per sweep and the next sweep carries on.
#[derive(Debug, Default)]
struct SweepWork {
    /// Pending vectors taken in, a merge that took none counting a whole plan.
    pending: usize,
    /// Merges run.
    merges: usize,
}

impl SweepWork {
    const MAX_PENDING: usize = 8 * MAX_PLAN_PENDING;
    const MAX_MERGES: usize = 512;

    /// Whether the sweep may run another merge on this index.
    fn due(&self) -> bool {
        self.pending < Self::MAX_PENDING && self.merges < Self::MAX_MERGES
    }

    /// Counts a merge that committed.
    fn took(&mut self, merged: &MergeOutcome) {
        self.merges += 1;
        self.pending += match merged.consumed {
            0 => MAX_PLAN_PENDING,
            consumed => consumed,
        };
    }
}

impl DB {
    /// Starts the vector index rebuild job on the database's pool: a sweep
    /// now, then one every configured interval on its worker's deadline
    /// queue, until it is aborted or its worker stops. The interval defaults
    /// to [`DEFAULT_VECTOR_INDEX_SWEEP`]; a zero interval disables the sweep,
    /// including the initial pass.
    ///
    /// HNSW maintenance is lazy by design: updates keep the graph reachable
    /// but leave waste behind, and a whole-graph rebuild is far too heavy to
    /// price into a single write. This job owns that rebuild instead. Each
    /// sweep asks every HNSW index whether its waste says a rebuild is due:
    /// a fresh or clean graph answers one meta read and nothing more, while a
    /// graph owed one (last written before self-link-free inserts, or heavy
    /// with tombstones) is rebuilt on the sweep's own transaction.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn start_vector_rebuild_task(self: Arc<Self>) -> crate::Background {
        let pool = self.pool().cloned();
        let interval = self.options().vector_index_sweep();
        workers::spawn_background(pool.as_ref(), "db::vector_rebuild", move || async move {
            if interval.is_zero() {
                return;
            }
            let sweep = || async {
                if let Err(error) = self.rebuild_due_vector_indexes().await {
                    tracing::warn!(error = %error, "Vector index rebuild sweep failed");
                }
            };
            sweep().await;
            let Err(error) = workers::every(interval, sweep).await;
            tracing::error!(%error, "the vector rebuild job stopped: it runs only on a worker");
        })
        .into()
    }

    /// The same sweep on the page's one worker: sweep now, then once per
    /// `DEFAULT_VECTOR_INDEX_SWEEP` on the page's timer, until the database is dropped.
    /// The driver differs from the native one; the sweep does not.
    #[cfg(target_arch = "wasm32")]
    pub async fn run_vector_rebuild_sweep<T>(db: std::sync::Weak<Self>, mut sleep: T)
    where
        T: crate::owed::PageSleep,
    {
        loop {
            let Some(handle) = db.upgrade() else {
                return;
            };
            if let Err(error) = handle.rebuild_due_vector_indexes().await {
                tracing::warn!(error = %error, "Vector index rebuild sweep failed");
            }
            drop(handle);
            sleep(DEFAULT_VECTOR_INDEX_SWEEP).await;
        }
    }

    /// Rebuilds every HNSW index whose engine says a rebuild is due, and
    /// merges every DiskANN index with anything pending.
    ///
    /// Each index rebuilds on its own transaction, committed only when it
    /// ran, so an idle sweep writes nothing. A failure is logged and skipped
    /// rather than failing the sweep: one index's store trouble must not
    /// starve the others.
    pub async fn rebuild_due_vector_indexes(&self) -> crate::error::Result<()> {
        for name in self.list_collections()? {
            let Some(collection) = self.get_collection(&name)? else {
                continue;
            };
            for desc in collection.get_indexes() {
                let Some(vector) = desc.vector() else {
                    continue;
                };
                // Done before the work, so every path through this index
                // yields, including the ones that skip it.
                yield_between_indexes().await;
                if !matches!(
                    vector.algorithm,
                    VectorAlgorithm::Hnsw | VectorAlgorithm::DiskAnn
                ) {
                    continue;
                }
                let mut index =
                    match VectorIndex::try_new(collection.resolved_root_id(), desc.clone()) {
                        Ok(index) => index.over_collection(&collection),
                        Err(error) => {
                            tracing::warn!(
                                collection = %name,
                                index = %desc.name,
                                error = %error,
                                "Skipping vector index the rebuild sweep cannot open"
                            );
                            continue;
                        }
                    };
                index.defer_through(self.owed.requests.backlogs());
                if vector.algorithm == VectorAlgorithm::DiskAnn {
                    // The merge reads the codes searches keep in memory rather
                    // than one point read each.
                    index = index.with_code_caches(self.vector_codes());
                    // The index may have been dropped while this yielded, and
                    // its caches evicted before they were made again here. A
                    // drop publishes the definition before it evicts, so
                    // looking after making them misses none.
                    if !self.holds_index(&name, &collection, desc.id)? {
                        self.vector_codes()
                            .evict(collection.resolved_root_id(), desc.id);
                        continue;
                    }
                    if let Some(bytes) = self.options().vector_merge_budget {
                        index = index.with_merge_budget(bytes);
                    }
                    self.merge_diskann(&name, &collection, desc, &Arc::new(index))
                        .await;
                    continue;
                }
                let txn = match self.new_txn(false).await {
                    Ok(txn) => txn,
                    Err(error) => {
                        tracing::warn!(
                            collection = %name,
                            index = %desc.name,
                            error = %error,
                            "Vector index rebuild sweep could not open a transaction"
                        );
                        continue;
                    }
                };
                // Vector index keys live in the datastore namespace, so the
                // engine runs on that view of the sweep's transaction.
                let mut datastore = match txn.datastore() {
                    Ok(datastore) => datastore,
                    Err(error) => {
                        let _ = txn.discard();
                        tracing::warn!(
                            collection = %name,
                            index = %desc.name,
                            error = %error,
                            "Vector index rebuild sweep could not open the datastore"
                        );
                        continue;
                    }
                };
                let rebuilt = index.rebuild_if_due(&mut datastore).await;
                // Committing needs the transaction's last reference.
                drop(datastore);
                match rebuilt {
                    Ok(Some(applied)) => {
                        if let Err(error) = txn.commit().await {
                            tracing::warn!(
                                collection = %name,
                                index = %desc.name,
                                error = %error,
                                "Vector index rebuild failed to commit"
                            );
                        } else if let Some(backlog) = index.backlog() {
                            backlog.sub(applied as u64);
                        }
                    }
                    Ok(None) => {
                        let _ = txn.discard();
                    }
                    Err(error) => {
                        let _ = txn.discard();
                        tracing::warn!(
                            collection = %name,
                            index = %desc.name,
                            error = %error,
                            "Vector index rebuild failed"
                        );
                    }
                }
            }
        }
        Ok(())
    }

    /// Whether the collection named `name` is still the one `collection` was
    /// read from, with the index `index_id`.
    fn holds_index(
        &self,
        name: &str,
        collection: &Collection,
        index_id: u32,
    ) -> crate::error::Result<bool> {
        Ok(self.get_collection(name)?.is_some_and(|now| {
            now.resolved_root_id() == collection.resolved_root_id()
                && now.get_indexes().iter().any(|index| index.id == index_id)
        }))
    }

    /// Merges one DiskANN index a plan at a time until nothing is pending or
    /// a sweep's worth of work is done. A merge stops at its byte budget
    /// rather than outgrow what one write may log, so a large backlog takes
    /// several merges, each on its own transaction; every one commits what it
    /// linked, and the next plans from what is left.
    ///
    /// A conflict with an update to a node being merged is logged at `warn`
    /// and retried next sweep. So is a merge that failed because its index was
    /// being cleared, not because it is damaged: the index is no longer there,
    /// or a reindex that rebuilds it was owed and had not stopped. Any other
    /// failure is logged at `error`, one under a reindex that stopped at a
    /// unique index included, because the next sweep plans the same merge
    /// again and a merge that cannot commit leaves the backlog where it is.
    /// All are counted in `defradb.vector.merge.errors`. Returns the reason a
    /// failed merge was counted under.
    async fn merge_diskann(
        &self,
        name: &str,
        collection: &Collection,
        desc: &IndexDescription,
        index: &Arc<VectorIndex>,
    ) -> Option<&'static str> {
        let mut sweep = SweepWork::default();
        while sweep.due() {
            match self
                .merge_diskann_once(collection.collection_id(), desc.id, index)
                .await
            {
                Ok(Some(merged)) => sweep.took(&merged),
                Ok(None) => break,
                Err(failed) => {
                    // A drop publishes the definition before it clears, and
                    // never gives the ID out again, so looking now misses none.
                    let overtaken = failed.reindex_owed
                        || matches!(self.holds_index(name, collection, desc.id), Ok(false));
                    return Some(report_merge_failure(
                        name,
                        &desc.name,
                        &failed.error,
                        overtaken,
                    ));
                }
            }
        }
        None
    }

    /// Plans on a read-only snapshot and applies the plan on a write
    /// transaction, so writers appending to the pending set meanwhile neither
    /// abort the merge nor are aborted by it. `None` when nothing was due, or
    /// the merge was stopped because the database is closing. The codes a
    /// committed merge made old leave the node's memory with it.
    ///
    /// A merge given more than one thread runs on threads of its own, and the
    /// sweep's task only waits for it (`threads.rs`).
    async fn merge_diskann_once(
        &self,
        collection_id: &str,
        index_id: u32,
        index: &Arc<VectorIndex>,
    ) -> Result<Option<MergeOutcome>, FailedMerge> {
        let snapshot = self.new_txn(true).await?;
        let plan: crate::Result<_> = match snapshot.datastore() {
            Ok(mut view) => index.merge_plan(&mut view).await,
            Err(error) => Err(error),
        };
        let plan = match plan {
            Ok(plan) => plan,
            Err(error) => {
                return Err(FailedMerge::on(snapshot, collection_id, index_id, error).await)
            }
        };
        let _ = snapshot.discard();
        let Some(plan) = plan else {
            return Ok(None);
        };

        #[cfg(not(target_arch = "wasm32"))]
        let plan = match self
            .merge_on_threads(collection_id, index_id, index, plan)
            .await
        {
            threads::Ran::Merged(merged) => return merged,
            threads::Ran::Here(plan) => plan,
        };

        let txn = self.new_txn(false).await?;
        let merged: crate::Result<_> = match txn.datastore() {
            Ok(mut view) => index.merge(&mut view, plan).await,
            Err(error) => Err(error),
        };
        let merged = match merged {
            Ok(merged) => merged,
            Err(error) => return Err(FailedMerge::on(txn, collection_id, index_id, error).await),
        };
        Ok(Some(commit_merge(txn, index, merged).await?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How many merges a sweep runs when each one takes in `consumed` vectors.
    fn merges_in_a_sweep(consumed: usize) -> usize {
        let mut sweep = SweepWork::default();
        let merged = MergeOutcome {
            consumed,
            ..MergeOutcome::default()
        };
        while sweep.due() {
            sweep.took(&merged);
        }
        sweep.merges
    }

    /// A backlog of tombstones alone takes in no vector, and each merge of it
    /// counts as a whole plan: the sweep ends after eight, and the next one
    /// carries on, rather than one index holding the sweep for hundreds of
    /// merges.
    #[test]
    #[mantra_macros::req_test("defra.index.vector.diskann_merge_bounded")]
    fn a_sweep_of_merges_that_link_nothing_stops_after_eight() {
        assert_eq!(merges_in_a_sweep(0), 8);
    }

    #[test]
    #[mantra_macros::req_test("defra.index.vector.diskann_merge_bounded")]
    fn a_sweep_of_full_plans_stops_after_eight() {
        assert_eq!(merges_in_a_sweep(MAX_PLAN_PENDING), 8);
    }

    /// Merges that each link a few vectors are bounded by their count.
    #[test]
    #[mantra_macros::req_test("defra.index.vector.diskann_merge_bounded")]
    fn a_sweep_of_small_merges_stops_at_its_merge_limit() {
        assert_eq!(merges_in_a_sweep(1), SweepWork::MAX_MERGES);
    }
}

#[cfg(test)]
#[path = "../../../tests/vector/sweep_drop.rs"]
mod sweep_drop_tests;

#[cfg(test)]
#[path = "../../../tests/vector/sweep_overtaken.rs"]
mod sweep_overtaken_tests;

#[cfg(test)]
#[path = "../../../tests/vector/sweep_release.rs"]
mod sweep_release_tests;

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "../../../tests/vector/sweep_threads.rs"]
mod sweep_threads_tests;
