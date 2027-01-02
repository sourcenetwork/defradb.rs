//! A bounded maintenance pass over durable view action batches.

use std::cell::Cell;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};

use futures::future::LocalBoxFuture;
use rapidhash::RapidHashSet;
use storage::corekv::IterOptions;

use super::{batch_key, decode, Batch, BATCH_PREFIX};
use crate::database::DB;
use crate::error::{Error, Result};
use crate::owed::{Drive, Page, PageSize, Progress, Target, TurnReport};

const TARGET: Target = Target {
    kind: "view-outcomes",
    collection_short_id: 0,
    id: 0,
};

struct ViewOutcomeDrive {
    db: Weak<DB>,
    after: Cell<Option<u64>>,
}

pub(crate) fn view_outcome_drive(db: &Arc<DB>) -> Box<dyn Drive> {
    Box::new(ViewOutcomeDrive {
        db: Arc::downgrade(db),
        after: Cell::default(),
    })
}

impl DB {
    /// Settles the batches an earlier process left, once per open: whoever
    /// comes first sweeps them all, and the others wait for it. Until it is
    /// done, such a batch owns its views' actions, and registering a build of
    /// one is refused (`proofs/tla/ViewTxnBuildStart.tla`'s `Settle`). A batch
    /// that cannot be settled is left to recovery's later turns.
    pub(crate) async fn settle_leftover_view_batches(self: &Arc<Self>) {
        self.active_actions
            .leftover_batches
            .get_or_init(async {
                let mut after = None;
                loop {
                    let (id, batch) = match next_batch(self, after).await {
                        Ok(Some(found)) => found,
                        Ok(None) => return,
                        Err(error) => {
                            tracing::warn!(%error, "the view action batches left by a stop could not be read");
                            return;
                        }
                    };
                    after = Some(id);
                    if let Err(error) = self.recover_view_action_batch(id, batch).await {
                        tracing::warn!(batch = id, %error, "a view action batch left by a stop could not be settled");
                    }
                    workers::yield_now().await;
                }
            })
            .await;
    }

    /// Drive one bounded page of view action recovery on an embedded host
    /// that does not run the node's background maintenance task.
    /// The first call after an open also settles every batch an earlier
    /// process left.
    pub async fn resume_view_actions(self: &Arc<Self>) -> Result<()> {
        let saved = &self.active_actions.view_resume_after;
        let start = saved.load(Ordering::Relaxed);
        let drive = ViewOutcomeDrive {
            db: Arc::downgrade(self),
            // Zero starts a sweep; otherwise the value encodes the last examined ID.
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
        self.resume_view_registrations().await
    }
}

impl Drive for ViewOutcomeDrive {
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
            db.settle_leftover_view_batches().await;
            for _ in 0..pages {
                let (id, batch) = match next_batch(&db, self.after.get()).await {
                    Ok(Some(batch)) => batch,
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
                match db.recover_view_action_batch(id, batch).await {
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

async fn next_batch(db: &DB, after: Option<u64>) -> Result<Option<(u64, Batch)>> {
    let txn = db.new_txn(true).await?;
    let system = txn.systemstore()?;
    let mut options = IterOptions::new().with_prefix(BATCH_PREFIX.to_vec());
    if let Some(after) = after {
        let mut start = batch_key(after);
        start.push(0);
        options = options.with_start(start);
    }
    let mut iter = system.iterator(options).await?;
    let pair = iter.next().await?;
    iter.close().await?;
    drop(system);
    txn.discard()?;
    pair.map(|pair| Ok((batch_id(&pair.key)?, decode(&pair.value)?)))
        .transpose()
}

fn batch_id(key: &[u8]) -> Result<u64> {
    let suffix = key
        .strip_prefix(BATCH_PREFIX)
        .ok_or_else(|| Error::Serialization("invalid view outcome batch prefix".into()))?;
    Ok(u64::from_be_bytes(suffix.try_into().map_err(|_| {
        Error::Serialization("invalid view outcome batch ID".into())
    })?))
}
