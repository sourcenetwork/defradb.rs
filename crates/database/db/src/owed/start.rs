//! Starting the one task that does every kind of owed work.

#[cfg(target_arch = "wasm32")]
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use storage::corekv::Store;

use super::task::Drain;
use super::Timer;
use crate::database::DB;

/// How often the lane that waits on the network sweeps, and the longest wait
/// before it tries a failing target again.
const REMOTE_SWEEP: Duration = Duration::from_secs(60);

impl<S> DB<S>
where
    S: Store + 'static,
{
    /// The drain of each lane, with the kinds it does.
    fn lanes<T, F>(&self, timer: F) -> [Lane<S, T>; 2]
    where
        T: Timer,
        F: Fn() -> T,
    {
        [
            Lane {
                drain: Drain::new(
                    timer(),
                    self.options().deferred_index_sweep(),
                    self.owed.clone(),
                ),
                kinds: self.owed_kinds(),
            },
            Lane {
                drain: Drain::new(timer(), REMOTE_SWEEP, self.remote_owed.clone()),
                kinds: self.remote_owed_kinds(),
            },
        ]
    }

    /// Owed work on wasm, run on the page's event loop because the database
    /// is not `Send` there. Holding it only while working lets it close.
    /// `sleep` is the page's timer, which the sweep and retries wait on.
    #[cfg(target_arch = "wasm32")]
    pub async fn run_owed_work<T, F>(db: std::sync::Weak<Self>, sleep: T)
    where
        T: FnMut(Duration) -> F + Clone,
        F: Future<Output = ()> + 'static,
    {
        let Some(lanes) = db
            .upgrade()
            .map(|db| db.lanes(|| super::PageTimer(sleep.clone())))
        else {
            return;
        };
        let [local, remote] = lanes;
        futures::future::join(local.run(|| db.upgrade()), remote.run(|| db.upgrade())).await;
    }

    /// Starts owed work on the database's pool: everything owed at open
    /// first, then each request and due retry, and a sweep on a fixed deadline.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn start_owed_work(self: Arc<Self>) -> workers::Background {
        let pool = self.pool().cloned();
        workers::spawn_background(pool.as_ref(), "db::owed_work", move || async move {
            let [local, remote] = self.lanes(|| super::PoolTimer);
            futures::future::join(
                local.run(|| Some(Arc::clone(&self))),
                remote.run(|| Some(Arc::clone(&self))),
            )
            .await;
            tracing::error!(
                task = "db::owed_work",
                "owed work stopped off a worker; it settles at the next open"
            );
        })
    }
}

struct Lane<S, T>
where
    S: Store,
{
    drain: Drain<T>,
    kinds: Vec<Box<dyn super::Drive<S>>>,
}

impl<S, T> Lane<S, T>
where
    S: Store + 'static,
    T: Timer,
{
    /// Drains until `db` is gone or no timer can start here.
    async fn run<D>(self, db: D)
    where
        D: Fn() -> Option<Arc<DB<S>>>,
    {
        let Self { mut drain, kinds } = self;
        match db() {
            Some(db) => drain.settle(&db, &kinds).await,
            None => return,
        }
        while let Some(sweep) = drain.sweep() {
            let mut sweep = std::pin::pin!(sweep);
            loop {
                let wake = drain.next_wake(sweep.as_mut()).await;
                let Some(db) = db() else {
                    return;
                };
                if drain.serve(&db, &kinds, wake).await {
                    break;
                }
            }
        }
    }
}
