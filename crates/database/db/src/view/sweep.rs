//! The view generation sweep as owed work: the drain task runs it at open, on
//! every maintenance sweep, and whenever a commit leaves a generation that
//! nothing serves or builds, a page per transaction (`proofs/tla/ViewGeneration.tla`,
//! `Sweep`).

use std::cell::RefCell;

use async_trait::async_trait;
use datastore::{BasicTxn, NamespaceView};
use futures::future::LocalBoxFuture;
use rapidhash::RapidHashSet;
use storage::corekv::OnCommit;
use views::generation::{sweep_page, SweptPage};

use crate::database::DB;
use crate::error::{Error, Result};
use crate::index::pages::{Page, PAGE_ITEMS};
use crate::owed::{Drive, PageSize, Progress, Target, TurnReport};

/// The sweep's one target: it covers every view.
pub(crate) const TARGET: Target = Target {
    kind: "view-generations",
    collection_short_id: 0,
    id: 0,
};

/// The sweep as the drain task drives it. Where it stopped is kept in
/// memory only: a restart sweeps from the start, which finds what is left.
#[derive(Default)]
pub(crate) struct ViewSweepDrive {
    after: RefCell<Option<Vec<u8>>>,
}

impl DB {
    /// Asks for a sweep once `datastore`'s transaction commits: it replaced or
    /// ended a generation.
    pub(crate) async fn sweep_view_generations_on_commit(
        &self,
        datastore: &NamespaceView,
    ) -> Result<()> {
        let requests = self.owed.requests.clone();
        datastore
            .on_commit(OnCommit::Sync(Box::new(move || requests.request(TARGET))))
            .await?;
        Ok(())
    }

    /// Asks for a sweep now: a committed transaction replaced or ended a
    /// generation.
    pub(crate) fn sweep_view_generations(&self) {
        self.owed.requests.request(TARGET);
    }

    /// Sweeps every view generation nothing serves or builds now, to the
    /// end, a page per transaction, without waiting for the drain task; how
    /// many keys it removed. The drain task does the same in the background.
    pub async fn drain_view_sweep(&self) -> Result<usize> {
        let (mut after, mut removed) = (None, 0);
        loop {
            let mut size = PAGE_ITEMS;
            let page = self.run_page(SweepPage { after }, &mut size).await?;
            removed += page.removed;
            if page.exhausted {
                return Ok(removed);
            }
            after = page.last;
        }
    }
}

impl Drive for ViewSweepDrive {
    fn name(&self) -> &'static str {
        TARGET.kind
    }

    fn targets<'a>(
        &'a self,
        _db: &'a DB,
    ) -> LocalBoxFuture<'a, std::result::Result<Vec<(String, Target)>, String>> {
        Box::pin(async { Ok(vec![(TARGET.kind.into(), TARGET)]) })
    }

    fn turn<'a>(
        &'a self,
        db: &'a DB,
        _label: &'a str,
        _target: Target,
        pages: usize,
        _skip: RapidHashSet<u64>,
        size: PageSize,
    ) -> LocalBoxFuture<'a, TurnReport<String>> {
        Box::pin(async move {
            let mut report = TurnReport {
                progress: Progress::Idle,
                moved: Vec::new(),
                failed: Vec::new(),
                carried: false,
                size,
                emptied: false,
                broke: None,
            };
            let mut items = size.entries().min(PAGE_ITEMS);
            for _ in 0..pages {
                let after = self.after.borrow().clone();
                let page = match db.run_page(SweepPage { after }, &mut items).await {
                    Ok(page) => page,
                    Err(error) => {
                        report.broke = Some(error.to_string());
                        return report;
                    }
                };
                if page.removed > 0 {
                    report.progress = Progress::Drained;
                }
                if page.exhausted {
                    *self.after.borrow_mut() = None;
                    report.emptied = true;
                    return report;
                }
                *self.after.borrow_mut() = page.last;
                workers::yield_now().await;
            }
            report.progress = Progress::More;
            report
        })
    }
}

/// One page of the sweep, starting after the key `after`.
struct SweepPage {
    after: Option<Vec<u8>>,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl Page for SweepPage {
    type Output = SweptPage;

    async fn run(&mut self, txn: &mut BasicTxn, size: usize) -> Result<SweptPage> {
        sweep_page(
            &txn.headstore(),
            &txn.datastore(),
            self.after.as_deref(),
            size,
        )
        .await
        .map_err(Error::from)
    }
}

#[cfg(test)]
#[path = "../../tests/view/sweep.rs"]
mod tests;
