//! A merge on threads of its own: one thread owns the merge's transaction,
//! plans beside its helpers, applies and commits, while the sweep's task
//! waits. The transaction reads and commits blocking that thread, so no pool
//! worker does the merge's I/O.
//!
//! The database's close counts the merge from before its transaction opens
//! until the thread holds nothing of the store, and waits for that before it
//! closes the store (`proofs/tla/DiskAnnMergeThreads.tla`).

use std::panic::AssertUnwindSafe;
use std::sync::atomic::AtomicBool;
use std::sync::{mpsc, Arc};

use super::{commit_merge, FailedMerge};
use crate::database::DB;
use crate::index::vector::engine::diskann::{MergeCrew, MergeOutcome, MergePlan};
use crate::index::vector::index::VectorIndex;
use crate::index::vector::merge_workers::StopOnDrop;
use crate::txn::DbTxn;

type Merged = Result<Option<MergeOutcome>, FailedMerge>;

/// What came of asking for a merge on threads.
pub(super) enum Ran {
    /// It ran there.
    Merged(Merged),
    /// It is to run on the caller with `MergePlan`: one thread is all it gets.
    Here(MergePlan),
}

/// What the merge's thread is sent to do once it exists.
type Job = Box<dyn FnOnce() + Send>;

impl DB {
    /// Runs `plan` on threads of their own, when the database gives a merge
    /// more than one and the OS a thread.
    pub(super) async fn merge_on_threads(
        &self,
        collection_id: &str,
        index_id: u32,
        index: &Arc<VectorIndex>,
        plan: MergePlan,
    ) -> Ran {
        let Some((threads, pool)) = self.merge_pool() else {
            return Ran::Here(plan);
        };
        // The thread first, so a refused one leaves the plan to run here.
        let (send, job) = mpsc::sync_channel::<Job>(1);
        let spawned = std::thread::Builder::new()
            .name("diskann-merge".into())
            .spawn(move || {
                if let Ok(job) = job.recv() {
                    job();
                }
            });
        if let Err(error) = spawned {
            tracing::warn!(%error, "no thread for a DiskANN merge; it runs on the sweep's worker");
            return Ran::Here(plan);
        }

        // Counted before the transaction opens: a close either sees the count
        // or refuses the transaction.
        let running = self.merge_threads.enter();
        let txn = match self.new_blocking_txn().await {
            Ok(txn) => txn,
            Err(error) => return Ran::Merged(Err(error.into())),
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        let _stop = StopOnDrop(Arc::clone(&cancelled));
        let crew = MergeCrew::under(threads, Some(pool), cancelled, self.merge_threads.closing());
        let (report, merged) = futures::channel::oneshot::channel();
        let index = Arc::clone(index);
        let collection_id = collection_id.to_owned();
        // The thread logs where the sweep's task does.
        let logs = tracing::dispatcher::get_default(Clone::clone);
        let span = tracing::Span::current();
        let work: Job = Box::new(move || {
            // Locals drop in reverse order: the merge stays counted until the
            // index and, with it, everything the merge held are gone.
            let running = running;
            let result = std::panic::catch_unwind(AssertUnwindSafe(move || {
                let _logs = tracing::dispatcher::set_default(&logs);
                let _entered = span.entered();
                crew.place();
                workers::block_on(apply(txn, &index, plan, &collection_id, index_id, &crew))
            }));
            drop(running);
            let _ = report.send(match result {
                Ok(Ok(merged)) => merged,
                Ok(Err(error)) => Err(failed(error.to_string())),
                Err(panic) => Err(failed(format!(
                    "a DiskANN merge thread panicked: {}",
                    panic
                        .downcast_ref::<&str>()
                        .copied()
                        .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
                        .unwrap_or("no message")
                ))),
            });
        });
        if send.send(work).is_err() {
            return Ran::Merged(Err(failed("the DiskANN merge thread ended early".into())));
        }
        Ran::Merged(merged.await.unwrap_or_else(|_| {
            Err(failed(
                "the DiskANN merge thread ended without a result".into(),
            ))
        }))
    }
}

fn failed(reason: String) -> FailedMerge {
    crate::Error::Other(reason).into()
}

/// The merge on its thread: as the sweep runs it on its worker, but a merge
/// told to stop commits nothing and counts as no failure.
async fn apply(
    txn: DbTxn,
    index: &VectorIndex,
    plan: MergePlan,
    collection_id: &str,
    index_id: u32,
    crew: &MergeCrew,
) -> Merged {
    let merged: crate::Result<_> = match txn.datastore() {
        Ok(mut view) => index.merge_with_crew(&mut view, plan, crew.clone()).await,
        Err(error) => Err(error),
    };
    if crew.stopped() {
        let _ = txn.discard();
        return Ok(None);
    }
    let merged = match merged {
        Ok(merged) => merged,
        Err(error) => return Err(FailedMerge::on(txn, collection_id, index_id, error).await),
    };
    Ok(Some(commit_merge(txn, index, merged).await?))
}
