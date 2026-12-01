//! A target's turn: up to a number of pages, then the others get theirs.

use std::sync::Arc;

use rapidhash::RapidHashSet;
use storage::corekv::Store;

use super::{run_page, Kind, Page, PageSize, Target};
use crate::database::DB;

/// What one turn of a target did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Progress {
    Idle,
    Drained,
    More,
}

/// What one turn of a target did with the items it planned.
pub(crate) struct TurnReport<E> {
    pub(crate) progress: Progress,
    pub(crate) moved: Vec<u64>,
    pub(crate) failed: Vec<(u64, E)>,
    pub(crate) carried: bool,
    /// The size the target's next page takes.
    pub(crate) size: PageSize,
    /// Log entries the turn's last page took.
    pub(crate) seen: u64,
}

/// Does up to `pages` pages of one target, carrying forward `skip` and the items
/// that fail. It stops at a page that frees nothing, so those wait for a retry.
pub(crate) async fn turn<K, S>(
    db: &DB<S>,
    kind: &Arc<K>,
    label: &str,
    target: Target,
    pages: usize,
    skip: RapidHashSet<u64>,
    size: PageSize,
) -> Result<TurnReport<K::Error>, K::Error>
where
    K: Kind<S>,
    S: Store + 'static,
{
    let mut report = TurnReport {
        progress: Progress::Idle,
        moved: Vec::new(),
        failed: Vec::new(),
        carried: false,
        size,
        seen: 0,
    };
    let mut page = Page { size, skip };
    for _ in 0..pages {
        let worked = run_page(db, kind, label, target, &page)
            .await
            .map_err(|source| kind.failed(label, target, source))?;
        let Some(worked) = worked else {
            report.size = PageSize::default();
            report.seen = 0;
            return Ok(report);
        };
        report.size = report.size.after(worked.full, worked.progressed);
        report.carried |= worked.carried;
        report.seen = worked.seen;
        page.size = report.size;
        page.skip
            .extend(worked.failed.iter().map(|(item, _)| *item));
        report.moved.extend(worked.moved);
        report.failed.extend(worked.failed);
        if !worked.progressed {
            return Ok(report);
        }
        report.progress = Progress::Drained;
        // A page is a bounded slice: the core's other tasks run between pages.
        workers::yield_now().await;
    }
    report.progress = Progress::More;
    Ok(report)
}

/// Does all of a kind's work but the items that fail, which stay owed. A failing
/// target does not stop the others; the first failure is returned.
pub(crate) async fn drain_all<K, S>(db: &DB<S>, kind: Arc<K>) -> Result<(), K::Error>
where
    K: Kind<S>,
    S: Store + 'static,
{
    let mut failure = None;
    for (label, target) in kind.targets(db)? {
        match turn(
            db,
            &kind,
            &label,
            target,
            usize::MAX,
            RapidHashSet::default(),
            PageSize::default(),
        )
        .await
        {
            Ok(report) => {
                if let Some((_, source)) = report.failed.into_iter().next() {
                    failure.get_or_insert(kind.failed(&label, target, source));
                }
            }
            Err(error) => {
                failure.get_or_insert(error);
            }
        }
    }
    failure.map_or(Ok(()), Err)
}
