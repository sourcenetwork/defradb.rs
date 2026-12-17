//! Reclaim pages on a schedule (`proofs/tla/ProllyNodeReclaim.tla`).
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use super::ProllyNodes;
#[cfg(test)]
use super::ReclaimPage;
use crate::corekv::Store;
use crate::dyn_store::DynStore;

/// Runs one page of [`ProllyNodes::reclaim`] against the stored roots every `period`
/// on the calling worker, forever. Each page examines at most `limit` node
/// keys and resumes where the last one stopped, while reading every node the
/// live roots reach; the page after the end of `t` starts over from its
/// beginning. A page that fails is logged and runs again, from the same place,
/// a period later. Spawn it as background work
/// ([`workers::spawn_background`]). Fails only off a worker.
pub async fn reclaim_every<S>(
    store: Arc<S>,
    period: Duration,
    limit: usize,
) -> crate::Result<Infallible>
where
    S: Store + 'static,
{
    run_schedule(
        DynStore::from_arc(store),
        period,
        limit,
        #[cfg(test)]
        &mut |_| {},
    )
    .await
}

#[cfg(test)]
type PageFinished<'observer> = dyn FnMut(&ReclaimPage) + 'observer;

pub(super) async fn run_schedule(
    store: DynStore,
    period: Duration,
    limit: usize,
    #[cfg(test)] page_finished: &mut PageFinished<'_>,
) -> crate::Result<Infallible> {
    let mut start = None;
    loop {
        workers::sleep(period)?.await;
        match ProllyNodes::reclaim(&store, start.clone(), limit).await {
            Ok(page) => {
                tracing::debug!(
                    scanned = page.scanned,
                    marked = page.marked,
                    deleted = page.deleted,
                    "reclaimed a page of prolly nodes"
                );
                #[cfg(test)]
                page_finished(&page);
                start = page.next_start;
            }
            Err(error) => {
                tracing::warn!(%error, "a prolly node reclaim page failed; it runs again next period");
            }
        }
    }
}
