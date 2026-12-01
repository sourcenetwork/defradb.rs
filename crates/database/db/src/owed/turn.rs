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
    /// Whether the turn found the log empty.
    pub(crate) emptied: bool,
    /// Why the turn stopped early. The pages before it committed.
    pub(crate) broke: Option<E>,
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
) -> TurnReport<K::Error>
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
        emptied: false,
        broke: None,
    };
    let mut page = Page { size, skip };
    for _ in 0..pages {
        let worked = match run_page(db, kind, label, target, &page).await {
            Ok(Some(worked)) => worked,
            Ok(None) => {
                report.size = PageSize::default();
                report.seen = 0;
                report.emptied = true;
                return report;
            }
            Err(source) => {
                report.broke = Some(kind.failed(label, target, source));
                return report;
            }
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
            return report;
        }
        report.progress = Progress::Drained;
        // A page is a bounded slice: the core's other tasks run between pages.
        workers::yield_now().await;
    }
    report.progress = Progress::More;
    report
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
        let report = turn(
            db,
            &kind,
            &label,
            target,
            usize::MAX,
            RapidHashSet::default(),
            PageSize::default(),
        )
        .await;
        let item = report.failed.into_iter().next();
        let item = item.map(|(_, source)| kind.failed(&label, target, source));
        if let Some(error) = report.broke.or(item) {
            failure.get_or_insert(error);
        }
    }
    failure.map_or(Ok(()), Err)
}
