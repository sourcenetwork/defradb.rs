//! The note a write leaves for the work it owes.

use std::sync::atomic::{AtomicBool, Ordering};

use datastore::NamespaceView;
use storage::corekv::{AppendLog, OnCommit};

use super::log::item_bytes;
use super::{Requests, Target};

/// The targets one attempt already asked to drain. It is built per attempt,
/// so an aborted attempt does not stop the next one from asking.
pub(crate) struct Asks {
    requests: Requests,
    asked: Box<[(Target, AtomicBool)]>,
}

impl Asks {
    pub(crate) fn new<I>(requests: Requests, targets: I) -> Self
    where
        I: IntoIterator<Item = Target>,
    {
        Self {
            requests,
            asked: targets
                .into_iter()
                .map(|target| (target, AtomicBool::new(false)))
                .collect(),
        }
    }

    /// The drain the attempt asks.
    pub(crate) fn requests(&self) -> &Requests {
        &self.requests
    }

    /// Whether this is the attempt's first owe of `target`. A target it was
    /// not built with always counts as first.
    fn first(&self, target: Target) -> bool {
        self.asked
            .iter()
            .find(|(asked, _)| *asked == target)
            .is_none_or(|(_, asked)| !asked.swap(true, Ordering::Relaxed))
    }
}

/// Owes `target` work on `item` with a blind append, so it never conflicts and
/// lands with the write. The attempt's first owe of a target asks for a drain.
pub(crate) async fn owe(
    datastore: &NamespaceView,
    log: &AppendLog,
    target: Target,
    item: u64,
    asks: Option<&Asks>,
) -> datastore::Result<()> {
    datastore.append(log, &item_bytes(item), None).await?;
    match asks {
        Some(asks) => ask(datastore, target, asks, || {}).await,
        None => Ok(()),
    }
}

/// Asks for a drain of `target` once the write commits, if the attempt has
/// not asked yet. `counted` runs first, in the same callback.
pub(crate) async fn ask<F>(
    datastore: &NamespaceView,
    target: Target,
    asks: &Asks,
    counted: F,
) -> datastore::Result<()>
where
    F: CountOwedWork + Send + Sync + 'static,
{
    if !asks.first(target) {
        return Ok(());
    }
    let requests = asks.requests.clone();
    datastore
        .on_commit(OnCommit::Sync(Box::new(move || {
            counted();
            requests.request(target);
        })))
        .await
}

pub(crate) trait CountOwedWork: FnOnce() {}

impl<F> CountOwedWork for F where F: FnOnce() + ?Sized {}
