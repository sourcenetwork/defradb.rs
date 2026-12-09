//! The background pass that rebuilds HNSW graphs when their waste says so,
//! and merges DiskANN indexes' pending inserts and tombstones into their graphs.

use storage::corekv::Store;

#[cfg(not(target_arch = "wasm32"))]
use std::sync::Arc;

use crate::database::DB;
use crate::index::vector::index::VectorIndex;
use schema::VectorAlgorithm;

/// How often the sweep looks for due rebuilds. A due check is one meta read
/// per HNSW index, so a short interval would be cheap; this stays deliberate
/// because a rebuild that fires is anything but.
const SWEEP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

/// Indexes one sweep opens between yields. A rebuild is a whole graph, so the
/// slice is counted in indexes: one per slice is already more than a page can
/// afford to miss, and holding fewer would never make progress.
const SWEEP_SLICE: u32 = 1;

impl<S> DB<S>
where
    S: Store + 'static,
{
    /// Starts the vector index rebuild job on the database's pool: a sweep
    /// now, then one every `SWEEP_INTERVAL` on its worker's deadline queue,
    /// until it is aborted or its worker stops.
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
        workers::spawn_background(pool.as_ref(), "db::vector_rebuild", move || async move {
            let sweep = || async {
                if let Err(error) = self.rebuild_due_vector_indexes().await {
                    tracing::warn!(error = %error, "Vector index rebuild sweep failed");
                }
            };
            sweep().await;
            let Err(error) = workers::every(SWEEP_INTERVAL, sweep).await;
            tracing::error!(%error, "the vector rebuild job stopped: it runs only on a worker");
        })
        .into()
    }

    /// The same sweep on the page's one worker: sweep now, then once per
    /// `SWEEP_INTERVAL` on the page's timer, until the database is dropped.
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
            sleep(SWEEP_INTERVAL).await;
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
        let mut budget = workers::Budget::new(SWEEP_SLICE);
        for name in self.list_collections()? {
            let Some(collection) = self.get_collection(&name)? else {
                continue;
            };
            for desc in collection.get_indexes() {
                let Some(vector) = desc.vector() else {
                    continue;
                };
                // Counted before the work, so every path through this index
                // yields, including the ones that skip it.
                budget.spend(1).await;
                if !matches!(
                    vector.algorithm,
                    VectorAlgorithm::Hnsw | VectorAlgorithm::DiskAnn
                ) {
                    continue;
                }
                let mut index =
                    match VectorIndex::try_new(collection.resolved_root_id(), desc.clone()) {
                        Ok(index) => index,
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
                    self.merge_diskann(&name, &desc.name, &index).await;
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

    /// Merges one DiskANN index a plan at a time until nothing is pending. A
    /// failure, such as a conflict with an update to a node being merged, is
    /// logged and retried next sweep.
    async fn merge_diskann(&self, collection: &str, name: &str, index: &VectorIndex) {
        // A plan takes at most `MAX_PLAN_PENDING` inserts; capping the rounds
        // keeps one index's backlog from holding up the sweep.
        const MAX_ROUNDS: usize = 8;
        for _ in 0..MAX_ROUNDS {
            match self.merge_diskann_once(index).await {
                Ok(true) => {}
                Ok(false) => return,
                Err(error) => {
                    tracing::warn!(collection, index = name, error = %error, "DiskANN merge failed");
                    return;
                }
            }
        }
    }

    /// Plans on a read-only snapshot and applies the plan on a write
    /// transaction, so writers appending to the pending set meanwhile neither
    /// abort the merge nor are aborted by it. False when nothing was due.
    async fn merge_diskann_once(&self, index: &VectorIndex) -> crate::Result<bool> {
        let snapshot = self.new_txn(true).await?;
        let plan: crate::Result<_> = match snapshot.datastore() {
            Ok(mut view) => index.merge_plan(&mut view).await,
            Err(error) => Err(error),
        };
        let _ = snapshot.discard();
        let Some(plan) = plan? else {
            return Ok(false);
        };

        let txn = self.new_txn(false).await?;
        let merged: crate::Result<_> = match txn.datastore() {
            Ok(mut view) => index.merge(&mut view, plan).await,
            Err(error) => Err(error),
        };
        if let Err(error) = merged {
            let _ = txn.discard();
            return Err(error);
        }
        txn.commit().await?;
        Ok(true)
    }
}
