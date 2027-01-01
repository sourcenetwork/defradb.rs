//! Reclaim pages on a schedule (`proofs/tla/ProllyNodeReclaim.tla`).
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use super::{Marks, ProllyNodes, ReclaimPage};
use crate::corekv::Store;
use crate::dyn_store::DynStore;

/// How long after one page a node reclaims the next.
pub const RECLAIM_PERIOD: Duration = Duration::from_secs(60);

/// Runs one page of [`ProllyNodes::reclaim`] against the stored roots every `period`
/// on the calling worker, forever. Each page examines at most `limit` node
/// keys and resumes where the last one stopped. A sweep marks once, from a
/// snapshot, before its first page ([`ProllyNodes::mark`]) and keeps those
/// marks until a page reaches the end of `t`; the page after that starts a
/// new sweep from the beginning. A mark or a page that fails is logged and
/// runs again, from the same place and with the marks the sweep has, a
/// period later. Spawn it as background work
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
    let mut sweep = None;
    loop {
        workers::sleep(period)?.await;
        match reclaim_page(&store, &mut sweep, start.clone(), limit).await {
            Ok(page) => {
                tracing::debug!(
                    scanned = page.scanned,
                    marked = page.marked,
                    marked_again = page.marked_again,
                    caught_up = page.caught_up,
                    remarked = page.remarked,
                    deleted = page.deleted,
                    "reclaimed a page of prolly nodes"
                );
                #[cfg(test)]
                page_finished(&page);
                start = page.next_start;
                if start.is_none() {
                    sweep = None;
                }
            }
            Err(error) => {
                tracing::warn!(%error, "a prolly node reclaim page failed; it runs again next period");
            }
        }
    }
}

/// One page of the sweep `sweep` holds, marking first when no sweep is under
/// way. The marks stay in `sweep` whether the page commits, fails or is
/// dropped.
pub(super) async fn reclaim_page<S>(
    store: &S,
    sweep: &mut Option<Marks>,
    start: Option<Vec<u8>>,
    limit: usize,
) -> crate::Result<ReclaimPage>
where
    S: Store + 'static,
{
    let marks = match sweep {
        Some(marks) => marks,
        None => sweep.insert(ProllyNodes::mark(store).await?),
    };
    ProllyNodes::reclaim(store, marks, start, limit).await
}
