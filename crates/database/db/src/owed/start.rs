//! Starting the one task that does every kind of owed work.

// Only the pooled starter holds an `Arc`; the wasm one holds a `Weak`.
#[cfg(not(target_arch = "wasm32"))]
use std::sync::Arc;

use storage::corekv::Store;

use super::crowd::Router;
use super::crowd::{OpensDatabase, SaysOver, StartsTimer};
use super::task::Drain;
use super::Timer;
use crate::database::DB;

impl<S> DB<S>
where
    S: Store + 'static,
{
    /// Runs every lane, until `db` is gone or no timer can start here.
    async fn run_lanes<D, F>(db: D, timer: F)
    where
        D: OpensDatabase<S> + Clone + 'static,
        F: StartsTimer,
    {
        let Some(open) = db() else { return };
        let local = Lane {
            drain: Drain::new(
                timer.start(),
                open.options().deferred_index_sweep(),
                open.owed.clone(),
            ),
            kinds: open.owed_kinds(),
        };
        let remote = open.remote_owed_kinds();
        drop(open);
        futures::future::join(
            local.run(db.clone(), || false),
            Router::run(db, timer, remote),
        )
        .await;
    }

    /// Owed work on wasm, run on the page's event loop because the database
    /// is not `Send` there. Holding it only while working lets it close.
    /// `sleep` is the page's timer, which the sweep and retries wait on.
    #[cfg(target_arch = "wasm32")]
    pub async fn run_owed_work<T>(db: std::sync::Weak<Self>, sleep: T)
    where
        T: super::PageSleep + Clone + 'static,
    {
        Self::run_lanes(move || db.upgrade(), || super::PageTimer(sleep.clone())).await;
    }

    /// Starts owed work on the database's pool: everything owed at open
    /// first, then each request and due retry, and a sweep on a fixed deadline.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn start_owed_work(self: Arc<Self>) -> crate::Background {
        let pool = self.pool().cloned();
        workers::spawn_background(pool.as_ref(), "db::owed_work", move || async move {
            Self::run_lanes(move || Some(Arc::clone(&self)), || super::PoolTimer).await;
            tracing::error!(
                task = "db::owed_work",
                "owed work stopped off a worker; it settles at the next open"
            );
        })
        .into()
    }
}

/// One drain with the kinds it does.
pub(super) struct Lane<S, T>
where
    S: Store,
{
    pub(super) drain: Drain<T>,
    pub(super) kinds: Vec<Box<dyn super::Drive<S>>>,
}

impl<S, T> Lane<S, T>
where
    S: Store + 'static,
    T: Timer,
{
    /// Drains until `over` says so after a pass, `db` is gone or no timer can
    /// start here.
    pub(super) async fn run<D, O>(self, db: D, over: O)
    where
        D: OpensDatabase<S>,
        O: SaysOver,
    {
        let Self { mut drain, kinds } = self;
        match db() {
            Some(db) => drain.settle(&db, &kinds).await,
            None => return,
        }
        while !over() {
            let Some(sweep) = drain.sweep() else {
                return;
            };
            let mut sweep = std::pin::pin!(sweep);
            loop {
                let wake = drain.next_wake(sweep.as_mut()).await;
                let Some(db) = db() else {
                    return;
                };
                if drain.serve(&db, &kinds, wake).await || over() {
                    break;
                }
            }
        }
    }
}
