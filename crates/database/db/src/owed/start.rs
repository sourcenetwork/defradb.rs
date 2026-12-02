//! Starting the one task that does every kind of owed work.

#[cfg(target_arch = "wasm32")]
use std::future::Future;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::Arc;

use storage::corekv::Store;

use super::task::Drain;
use crate::database::DB;

impl<S> DB<S>
where
    S: Store + 'static,
{
    /// Owed work on wasm, run on the page's event loop because the database
    /// is not `Send` there. Holding it only while working lets it close.
    /// `sleep` is the page's timer, which the sweep and retries wait on.
    #[cfg(target_arch = "wasm32")]
    pub async fn run_owed_work<T, F>(db: std::sync::Weak<Self>, sleep: T)
    where
        T: FnMut(std::time::Duration) -> F,
        F: Future<Output = ()> + 'static,
    {
        let Some((requests, kinds, every)) = db.upgrade().map(|db| {
            (
                db.owed.requests.clone(),
                db.owed_kinds(),
                db.options().deferred_index_sweep(),
            )
        }) else {
            return;
        };
        let mut drain = Drain::new(super::PageTimer(sleep), every);
        match db.upgrade() {
            Some(db) => drain.settle(&db, &kinds).await,
            None => return,
        }
        loop {
            let Some(sweep) = drain.sweep() else {
                return;
            };
            let mut sweep = std::pin::pin!(sweep);
            loop {
                let wake = drain.next_wake(&requests, sweep.as_mut()).await;
                let Some(db) = db.upgrade() else {
                    return;
                };
                if drain.serve(&db, &kinds, wake).await {
                    break;
                }
            }
        }
    }

    /// Starts owed work on the database's pool: everything owed at open
    /// first, then each request and due retry, and a sweep on a fixed deadline.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn start_owed_work(self: Arc<Self>) -> workers::Background {
        let pool = self.pool().cloned();
        workers::spawn_background(pool.as_ref(), "db::owed_work", move || async move {
            let kinds = self.owed_kinds();
            let mut drain = Drain::new(super::PoolTimer, self.options().deferred_index_sweep());
            drain.settle(&self, &kinds).await;
            loop {
                let Some(sweep) = drain.sweep() else {
                    tracing::error!(
                        task = "db::owed_work",
                        "owed work stopped off a worker; it settles at the next open"
                    );
                    return;
                };
                let mut sweep = std::pin::pin!(sweep);
                loop {
                    let wake = drain.next_wake(&self.owed.requests, sweep.as_mut()).await;
                    if drain.serve(&self, &kinds, wake).await {
                        break;
                    }
                }
            }
        })
    }
}
