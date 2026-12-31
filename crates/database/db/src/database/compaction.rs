//! Compacting the store when the node has gone quiet, and as it closes.
//!
//! The store's engine reclaims superseded data only when a level fills, so a
//! node that has written and rewritten (every DiskANN merge rewrites graph
//! records) keeps a lot of dead bytes on disk. A full compaction frees them,
//! and rewrites the whole store to do it, so it runs only when it can do no
//! harm and is worth it:
//!
//! - the node has committed no write for the idle period, so a burst of
//!   writes is never compacted under;
//! - the engine has written enough since the last compaction to have left
//!   superseded data behind ([`storage::RegolithStore::compaction_due`]);
//! - one compaction at a time, in slices the engine's own thread runs, so no
//!   read or write waits on it;
//! - a write, or a close, stops it before its next slice.
//!
//! A clean close runs the same compaction until a soft deadline, checked
//! before each slice; planning and a slice already running may overrun it.
//! A node stopped right after a burst leaves a store without the dead bytes.

use std::time::Duration;

#[cfg(not(target_arch = "wasm32"))]
use crate::DB;

/// How long without a committed write before the node compacts its store.
pub const DEFAULT_COMPACT_IDLE_AFTER: Duration = Duration::from_secs(60);

/// How long a clean close compacts the store, checked before each slice.
pub const DEFAULT_COMPACT_ON_CLOSE_BUDGET: Duration = Duration::from_secs(10);

/// How many times per idle period the task looks at the store's writes.
#[cfg(not(target_arch = "wasm32"))]
const CHECKS_PER_IDLE_PERIOD: u32 = 4;

/// The shortest and longest wait between two looks.
#[cfg(not(target_arch = "wasm32"))]
const CHECK_BOUNDS: (Duration, Duration) = (Duration::from_millis(50), Duration::from_secs(5));

/// Where the close compaction reads the time its budget is measured by.
#[cfg(not(target_arch = "wasm32"))]
pub(super) trait Clock {
    fn now(&self) -> web_time::Instant;
}

/// The system's monotonic clock.
#[cfg(not(target_arch = "wasm32"))]
struct WallClock;

#[cfg(not(target_arch = "wasm32"))]
impl Clock for WallClock {
    fn now(&self) -> web_time::Instant {
        web_time::Instant::now()
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl DB {
    /// Starts the job that compacts the store once the node has committed no
    /// write for [`DbOptions::compact_idle_after`](crate::DbOptions::compact_idle_after),
    /// on the database's pool. `None` where nothing would run: the option is
    /// off, or the store is not an on-disk regolith store.
    ///
    /// The job looks at the store's committed write count a few times per
    /// idle period. A look that finds it moved starts the idle period over;
    /// the look that ends a period compacts if the engine says a compaction is
    /// due. The compaction stops before its next slice as soon as a write
    /// commits, and a close ends it at once.
    pub fn start_compaction_task(self: std::sync::Arc<Self>) -> Option<crate::Background> {
        let idle_after = self.options.compact_idle_after()?;
        self.regolith_store()?;
        let looks = idle_after
            .div_f64(f64::from(CHECKS_PER_IDLE_PERIOD))
            .clamp(CHECK_BOUNDS.0, CHECK_BOUNDS.1);
        let quiet_looks = (idle_after.as_secs_f64() / looks.as_secs_f64()).ceil() as u32;
        let pool = self.pool().cloned();
        Some(
            workers::spawn_background(pool.as_ref(), "db::compaction", move || async move {
                let written = std::cell::Cell::new(0);
                let quiet = std::cell::Cell::new(0);
                let looking = workers::every(looks, || async {
                    let Some(store) = self.regolith_store() else {
                        return;
                    };
                    let now = store.committed_writes();
                    if now != written.replace(now) {
                        quiet.set(0);
                        return;
                    }
                    quiet.set(quiet.get() + 1);
                    if quiet.get() < quiet_looks || !store.compaction_due() {
                        return;
                    }
                    quiet.set(0);
                    self.compact_while_idle(store, now).await;
                });
                // The looks end with the database: a closed one is not looked
                // at again, whatever stops the pool.
                let looking = std::pin::pin!(looking);
                let closing = std::pin::pin!(self.closing());
                let outcome = futures::future::select(looking, closing).await;
                if let futures::future::Either::Left((Err(error), _)) = outcome {
                    tracing::error!(%error, "the compaction job stopped: it runs only on a worker");
                }
            })
            .into(),
        )
    }

    /// Compacts `store` in slices until it is done, a write moves its count
    /// from `written`, or the database closes. A close that comes while a
    /// slice runs drops this future; the slice ends on the engine's thread and
    /// the store stays claimed until it does, so the close waits for the claim
    /// before it compacts.
    pub(super) async fn compact_while_idle(&self, store: &storage::RegolithStore, written: u64) {
        let compaction = store.compact_in_slices(|| self.idle_may_resume(store, written));
        let closing = self.closing();
        let compaction = std::pin::pin!(compaction);
        match futures::future::select(compaction, std::pin::pin!(closing)).await {
            futures::future::Either::Left((Err(error), _)) => {
                tracing::warn!(%error, "Compacting the idle store failed");
            }
            futures::future::Either::Left(_) | futures::future::Either::Right(_) => {}
        }
    }

    /// Whether an idle compaction may take its next slice: no write has
    /// committed since the count it started on, `written`, and the database is
    /// not closing.
    pub(super) fn idle_may_resume(&self, store: &storage::RegolithStore, written: u64) -> bool {
        store.committed_writes() == written && !self.closing.is_set()
    }

    /// The compaction a clean close runs, before the store closes: as long as
    /// the engine says one is due, until
    /// [`DbOptions::compact_on_close_budget`](crate::DbOptions::compact_on_close_budget)
    /// passes, checked before each slice. The planning pass and a slice
    /// already running when the budget ends finish on their own threads. The
    /// slices it finishes stay compacted when the budget ends it.
    ///
    /// If another compaction, or a slice a dropped one left running, still
    /// holds the store's claim, the close waits for it within the budget and
    /// then compacts the store if it is still due.
    pub(super) async fn compact_on_close(&self) {
        let Some(budget) = self.options.compact_on_close_budget() else {
            return;
        };
        self.compact_within(budget, &WallClock).await;
    }

    /// Compacts the store in slices while it is due, until `budget` by
    /// `clock` has passed, read before each slice: the planning pass and a
    /// slice already running when the deadline passes are not interrupted. A
    /// budget too long for the clock to reach is no budget. A claim another
    /// compaction holds is waited for within the budget, and the store is
    /// compacted once the claim ends if it is still due.
    pub(super) async fn compact_within<C>(&self, budget: Duration, clock: &C)
    where
        C: Clock,
    {
        let Some(store) = self.regolith_store() else {
            return;
        };
        if !store.compaction_due() {
            return;
        }
        let deadline = clock.now().checked_add(budget);
        loop {
            let resume = || deadline.is_none_or(|end| clock.now() < end);
            match store.compact_in_slices(resume).await {
                Ok(storage::Compaction::Running) => {
                    let watch = store.compaction_watch();
                    match deadline {
                        Some(end) => {
                            let left = end.saturating_duration_since(clock.now());
                            if left.is_zero()
                                || workers::timeout(left, watch.until_free()).await.is_err()
                            {
                                return;
                            }
                        }
                        None => watch.until_free().await,
                    }
                    if deadline.is_some_and(|end| clock.now() >= end) || !store.compaction_due() {
                        return;
                    }
                }
                Ok(_) => return,
                // A retry after a failed close finds the store latching its
                // close already: there is nothing left to compact, and the
                // close that follows finishes it.
                Err(storage::Error::DBClosed) => return,
                Err(error) => {
                    tracing::warn!(%error, "Compacting the store as it closed failed");
                    return;
                }
            }
        }
    }

    /// The database's store when it is an on-disk regolith store with the
    /// engine's compaction worker: the only one a compaction can run on
    /// without borrowing a thread of the node's.
    fn regolith_store(&self) -> Option<&storage::RegolithStore> {
        self.store
            .downcast_ref::<storage::RegolithStore>()
            .filter(|store| store.has_compaction_worker())
    }
}
