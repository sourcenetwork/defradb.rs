//! When owed work runs: a settle at open, each commit that asks, a sweep for
//! work nobody asked for (a request a crash lost), and a failing target's
//! retry once its backoff is due (`proofs/tla/OwedWork.tla`).

use std::future::{poll_fn, Future};
use std::pin::Pin;
use std::task::Poll;
use std::time::Duration;

use futures::future::LocalBoxFuture;
use futures::stream::{FuturesUnordered, StreamExt};
use inputs::Jitter;
use storage::corekv::Store;

use super::backoff::delay;
use super::health::{Arm, Health};
use super::pass::{pass, Passed, Scope};
use super::{Drive, Requests, Target, Timer};
use crate::database::DB;
use crate::definition::migration::ReindexBackoff;

/// Why the drain task woke.
pub(crate) enum Wake {
    Sweep,
    Retry(Target, u32),
    Request,
}

/// Retry timers, one per failing target at most; each says whose it is.
type Retries = FuturesUnordered<LocalBoxFuture<'static, (Target, u32)>>;

/// The drain task's state between passes.
pub(crate) struct Drain<T> {
    timer: T,
    every: Duration,
    health: Health,
    retries: Retries,
    jitter: Jitter,
    reindexes: ReindexBackoff,
}

impl<T> Drain<T>
where
    T: Timer,
{
    pub(crate) fn new(timer: T, every: Duration) -> Self {
        Self {
            timer,
            every,
            health: Health::default(),
            retries: Retries::new(),
            jitter: Jitter::random(),
            reindexes: ReindexBackoff::default(),
        }
    }

    /// The first pass after open is a sweep: requests made before a crash are gone.
    pub(crate) async fn settle<S>(&mut self, db: &DB<S>, kinds: &[Box<dyn Drive<S>>])
    where
        S: Store + 'static,
    {
        let targets = self.run(db, kinds, Scope::Sweep).await;
        self.settle_reindexes(db, kinds, true).await;
        if targets > 0 {
            tracing::info!(targets, "owed work waited at open; doing it");
        }
    }

    /// Runs one pass and starts the retry timers it left.
    pub(crate) async fn run<S>(
        &mut self,
        db: &DB<S>,
        kinds: &[Box<dyn Drive<S>>],
        scope: Scope,
    ) -> usize
    where
        S: Store + 'static,
    {
        let Passed { worked, arms } = pass(db, kinds, &mut self.health, scope).await;
        for arm in arms {
            self.start(arm);
        }
        worked
    }

    /// Runs the pass a wake calls for. Returns whether it was the sweep.
    pub(crate) async fn serve<S>(
        &mut self,
        db: &DB<S>,
        kinds: &[Box<dyn Drive<S>>],
        wake: Wake,
    ) -> bool
    where
        S: Store + 'static,
    {
        match wake {
            Wake::Sweep => {
                self.run(db, kinds, Scope::Sweep).await;
                self.settle_reindexes(db, kinds, true).await;
                true
            }
            Wake::Request => {
                self.run(db, kinds, Scope::Requests).await;
                self.settle_reindexes(db, kinds, false).await;
                false
            }
            Wake::Retry(target, generation) => {
                if self.health.fired(target, generation) {
                    self.run(db, kinds, Scope::Retry(target)).await;
                }
                false
            }
        }
    }

    /// Settles the owed reindexes this wake is due, draining what each one
    /// leaves owed.
    async fn settle_reindexes<S>(&mut self, db: &DB<S>, kinds: &[Box<dyn Drive<S>>], sweep: bool)
    where
        S: Store + 'static,
    {
        for collection_id in db.take_reindex_turns(&mut self.reindexes, sweep).await {
            db.settle_requested_reindex(&mut self.reindexes, collection_id)
                .await;
            self.run(db, kinds, Scope::Requests).await;
        }
    }

    fn start(&mut self, arm: Arm) {
        let after = delay(arm.level, self.every, &self.jitter);
        let Some(sleep) = self.timer.sleep(after) else {
            // No timer here: the sweep retries it.
            return;
        };
        let (target, generation) = (arm.target, arm.generation);
        self.retries.push(Box::pin(async move {
            sleep.await;
            (target, generation)
        }));
    }

    /// The sweep timer, armed once per sweep so a pass never pushes it back.
    pub(crate) fn sweep(&mut self) -> Option<T::Sleep> {
        self.timer.sleep(self.every)
    }

    /// Waits for the next pass. A due sweep goes first, then a due retry, so
    /// steady requests cannot hold either off.
    pub(crate) async fn next_wake<F>(&mut self, requests: &Requests, mut sweep: Pin<&mut F>) -> Wake
    where
        F: Future<Output = ()>,
    {
        let mut requested = std::pin::pin!(requests.requested());
        let retries = &mut self.retries;
        poll_fn(|cx| {
            if sweep.as_mut().poll(cx).is_ready() {
                return Poll::Ready(Wake::Sweep);
            }
            if !retries.is_empty() {
                if let Poll::Ready(Some((target, generation))) = retries.poll_next_unpin(cx) {
                    return Poll::Ready(Wake::Retry(target, generation));
                }
            }
            if requested.as_mut().poll(cx).is_ready() {
                return Poll::Ready(Wake::Request);
            }
            Poll::Pending
        })
        .await
    }
}

impl<S> DB<S>
where
    S: Store + 'static,
{
    /// Every kind of owed work this database does.
    pub(crate) fn owed_kinds(self: &std::sync::Arc<Self>) -> Vec<Box<dyn Drive<S>>> {
        vec![
            crate::index::deferred::kind(),
            crate::index::vector::pending::kind(),
            crate::database::action::view_outcome_drive(self),
            self.view_registration_drive(),
        ]
    }

    /// How each kind of owed work stands now.
    pub fn owed_work_status(&self) -> super::Status {
        self.owed.status()
    }
}
