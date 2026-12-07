use std::future::Future;
use std::pin::Pin;

use futures::future::{select, Either};
use storage::corekv::Store;

use crate::database::DB;
use crate::search::async_embedding::drain::drain_pending;

enum Wake {
    Sweep,
    Request,
}

async fn next_wake<F>(
    requests: &crate::search::async_embedding::EmbeddingRequests,
    sweep: Pin<&mut F>,
) -> Wake
where
    F: Future<Output = ()>,
{
    match select(sweep, std::pin::pin!(requests.requested())).await {
        Either::Left(_) => Wake::Sweep,
        Either::Right(_) => Wake::Request,
    }
}

async fn pass<S>(db: &std::sync::Arc<DB<S>>) -> bool
where
    S: Store + 'static,
{
    match drain_pending(db).await {
        Ok(count) => count > 0,
        Err(crate::error::Error::DatabaseClosed) => false,
        Err(error) => {
            tracing::warn!(%error, "deferred embedding drain failed; the next sweep retries it");
            false
        }
    }
}

/// The page's timer [`run_embedding_drain`] waits on between passes.
#[cfg(target_arch = "wasm32")]
pub trait DrainSleep<F>: FnMut(std::time::Duration) -> F {}

#[cfg(target_arch = "wasm32")]
impl<CallbackImplementation, F> DrainSleep<F> for CallbackImplementation where
    CallbackImplementation: FnMut(std::time::Duration) -> F + ?Sized
{
}

/// The drain on wasm, run on the page's event loop because the database is
/// not `Send` there. `sleep` is the page's timer.
#[cfg(target_arch = "wasm32")]
pub(crate) async fn run_embedding_drain<S, T, F>(db: std::sync::Weak<DB<S>>, mut sleep: T)
where
    S: Store + 'static,
    T: DrainSleep<F>,
    F: Future<Output = ()>,
{
    let Some((requests, every)) = db.upgrade().map(|db| {
        (
            db.embedding_drains.clone(),
            db.options().async_embedding_sweep(),
        )
    }) else {
        return;
    };
    if let Some(db) = db.upgrade() {
        match crate::search::async_embedding::count_backlog(&db).await {
            Ok(()) => {
                let _ = pass(&db).await;
            }
            Err(crate::error::Error::DatabaseClosed) => return,
            Err(error) => {
                tracing::warn!(%error, "deferred embedding backlog could not be counted");
            }
        }
    }
    loop {
        let mut sweep = std::pin::pin!(sleep(every));
        loop {
            match next_wake(&requests, sweep.as_mut()).await {
                Wake::Request => {
                    let Some(db) = db.upgrade() else {
                        return;
                    };
                    let _ = pass(&db).await;
                }
                Wake::Sweep => {
                    let Some(db) = db.upgrade() else {
                        return;
                    };
                    let _ = pass(&db).await;
                    break;
                }
            }
        }
    }
}

/// Starts the deferred embedding drain on the database's pool.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn start_embedding_task<S>(db: std::sync::Arc<DB<S>>) -> workers::Background
where
    S: Store + 'static,
{
    let pool = db.pool().cloned();
    workers::spawn_background(pool.as_ref(), "db::embedding", move || async move {
        let _ = pass(&db).await;
        loop {
            let Ok(sweep) = workers::sleep(db.options().async_embedding_sweep()) else {
                tracing::error!(
                    task = "db::embedding",
                    "the deferred embedding drain stopped off a worker; owed entries settle at the next open"
                );
                return;
            };
            let mut sweep = std::pin::pin!(sweep);
            loop {
                match next_wake(&db.embedding_drains, sweep.as_mut()).await {
                    Wake::Request => {
                        let _ = pass(&db).await;
                    }
                    Wake::Sweep => {
                        let _ = pass(&db).await;
                        break;
                    }
                }
            }
        }
    })
}
