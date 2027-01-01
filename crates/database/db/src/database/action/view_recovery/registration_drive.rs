//! Bounded receipt recovery for standalone and parked view registrations.

use std::cell::Cell;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};

use futures::future::LocalBoxFuture;
use rapidhash::RapidHashSet;
use storage::corekv::IterOptions;

use super::{cleanup_key, RegistrationEdit, CLEANUP_PREFIX};
use crate::database::DB;
use crate::error::{Error, Result};
use crate::owed::{Drive, Page, PageSize, Progress, Target, TurnReport};
use crate::txn::ViewRegistrationCheckpointKey;

const TARGET: Target = Target {
    kind: "view-registrations",
    collection_short_id: 0,
    id: 0,
};

struct ViewRegistrationDrive {
    db: Weak<DB>,
    after: Cell<Option<u64>>,
}

impl DB {
    pub(super) async fn resume_view_registrations(self: &Arc<Self>) -> Result<()> {
        let saved = &self.active_actions.view_registration_resume_after;
        let start = saved.load(Ordering::Relaxed);
        let drive = ViewRegistrationDrive {
            db: Arc::downgrade(self),
            after: Cell::new(start.checked_sub(1)),
        };
        let report = drive
            .turn(
                self,
                TARGET.kind,
                TARGET,
                4,
                Page {
                    size: PageSize::default(),
                    skip: RapidHashSet::default(),
                    retried: RapidHashSet::default(),
                },
            )
            .await;
        let end = drive
            .after
            .into_inner()
            .and_then(|id| id.checked_add(1))
            .unwrap_or(0);
        let _ = saved.compare_exchange(start, end, Ordering::Relaxed, Ordering::Relaxed);
        if let Some(error) = report
            .broke
            .or_else(|| report.failed.into_iter().next().map(|(_, error)| error))
        {
            return Err(Error::Other(error));
        }
        Ok(())
    }
    pub(crate) fn view_registration_drive(self: &Arc<Self>) -> Box<dyn Drive> {
        Box::new(ViewRegistrationDrive {
            db: Arc::downgrade(self),
            after: Cell::default(),
        })
    }

    async fn recover_standalone_registration(self: &Arc<Self>, id: u64) -> Result<bool> {
        let _lease = match self.claim_view_registration_cleanup(id) {
            Ok(lease) => lease,
            Err(Error::ActionInProgress { .. }) => return Ok(false),
            Err(error) => return Err(error),
        };
        let cleanup = self
            .edit_registration_checkpoint(
                ViewRegistrationCheckpointKey::Standalone(id),
                RegistrationEdit::CancelPlanned,
            )
            .await?;
        self.recover_bound_view_registrations(id, cleanup).await
    }
}

impl Drive for ViewRegistrationDrive {
    fn name(&self) -> &'static str {
        TARGET.kind
    }

    fn targets<'a>(
        &'a self,
        _db: &'a DB,
    ) -> LocalBoxFuture<'a, std::result::Result<Vec<(String, Target)>, String>> {
        Box::pin(async move { Ok(vec![(TARGET.kind.into(), TARGET)]) })
    }

    fn turn<'a>(
        &'a self,
        _db: &'a DB,
        _label: &'a str,
        _target: Target,
        pages: usize,
        page: Page,
    ) -> LocalBoxFuture<'a, TurnReport<String>> {
        Box::pin(async move {
            let Page { size, skip, .. } = page;
            let mut report = TurnReport {
                progress: Progress::Idle,
                moved: Vec::new(),
                failed: Vec::new(),
                carried: false,
                size,
                emptied: false,
                broke: None,
            };
            let Some(db) = self.db.upgrade() else {
                return report;
            };
            for _ in 0..pages {
                let id = match next_cleanup_id(&db, self.after.get()).await {
                    Ok(Some(id)) => id,
                    Ok(None) => {
                        self.after.set(None);
                        return report;
                    }
                    Err(error) => {
                        report.broke = Some(error.to_string());
                        return report;
                    }
                };
                self.after.set(Some(id));
                if skip.contains(&id) {
                    report.carried = true;
                    continue;
                }
                match db.recover_standalone_registration(id).await {
                    Ok(true) => report.moved.push(id),
                    Ok(false) => report.carried = true,
                    Err(error) => report.failed.push((id, error.to_string())),
                }
                report.progress = Progress::Drained;
                workers::yield_now().await;
            }
            report.progress = Progress::More;
            report
        })
    }
}

async fn next_cleanup_id(db: &DB, after: Option<u64>) -> Result<Option<u64>> {
    let txn = db.new_txn(true).await?;
    let system = txn.systemstore()?;
    let mut options = IterOptions::new().with_prefix(CLEANUP_PREFIX.to_vec());
    if let Some(after) = after {
        let mut start = cleanup_key(after);
        start.push(0);
        options = options.with_start(start);
    }
    let mut iter = system.iterator(options).await?;
    let pair = iter.next().await?;
    iter.close().await?;
    drop(system);
    txn.discard()?;
    pair.map(|pair| {
        let id = pair
            .key
            .strip_prefix(CLEANUP_PREFIX)
            .and_then(|suffix| suffix.try_into().ok())
            .ok_or_else(|| Error::Serialization("invalid view cleanup ID".into()))?;
        Ok(u64::from_be_bytes(id))
    })
    .transpose()
}
