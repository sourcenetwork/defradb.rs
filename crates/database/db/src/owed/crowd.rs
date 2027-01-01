//! The lanes of the kinds whose pages wait on the network: one per target, so
//! a target whose remote hangs holds up no other (`proofs/tla/OwedLanes.tla`).

use std::cell::Cell;
use std::future::{poll_fn, Future};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use futures::future::LocalBoxFuture;
use futures::stream::{FuturesUnordered, StreamExt};
use regolith::sync::Semaphore;

use super::start::Lane;
use super::task::Drain;
use super::turn::TurnReport;
use super::{Crowd, Drive, Page, Target, Timer};
use crate::database::DB;

/// How often a lane that waits on the network sweeps, and the longest wait
/// before it tries a failing target again.
const SWEEP: Duration = Duration::from_secs(60);

/// The most targets at work at once, which bounds the memory their pages hold.
const SLOTS: usize = 4;

/// The most of them whose last turn failed.
const FAILED_SLOTS: usize = 2;

struct Slots {
    all: Semaphore,
    failed: Semaphore,
}

/// One target of a kind, as the only one its lane lists.
struct Only {
    kind: Rc<dyn Drive>,
    target: Target,
    slots: Rc<Slots>,
    failed: Cell<bool>,
    gone: Rc<Cell<bool>>,
}

impl Drive for Only {
    fn name(&self) -> &'static str {
        self.kind.name()
    }

    fn targets<'a>(
        &'a self,
        db: &'a DB,
    ) -> LocalBoxFuture<'a, Result<Vec<(String, Target)>, String>> {
        Box::pin(async move {
            let label = self.kind.target(db, self.target).await?;
            self.gone.set(label.is_none());
            Ok(label
                .map(|label| (label, self.target))
                .into_iter()
                .collect())
        })
    }

    fn turn<'a>(
        &'a self,
        db: &'a DB,
        label: &'a str,
        target: Target,
        pages: usize,
        page: Page,
    ) -> LocalBoxFuture<'a, TurnReport<String>> {
        Box::pin(async move {
            let _failed = match self.failed.get() {
                true => Some(self.slots.failed.acquire(1).await),
                false => None,
            };
            let _slot = self.slots.all.acquire(1).await;
            let report = self.kind.turn(db, label, target, pages, page).await;
            self.failed.set(report.broke.is_some());
            report
        })
    }
}

/// Hands each request to its target's lane, and opens and ends the lanes.
pub(super) struct Router<D, F> {
    db: D,
    timer: F,
    crowd: Crowd,
    kinds: Vec<Rc<dyn Drive>>,
    slots: Rc<Slots>,
    running: FuturesUnordered<LocalBoxFuture<'static, Target>>,
}

enum Wake {
    Ended(Target),
    Sweep,
    Request,
}

/// Opens the database the router's lanes work on.
pub(super) trait OpensDatabase: Fn() -> Option<Arc<DB>> {}

impl<F> OpensDatabase for F where F: Fn() -> Option<Arc<DB>> + ?Sized {}

/// Starts the timer the router's lanes wait on.
pub(super) trait StartsTimer: Fn() -> Self::Timer {
    type Timer: Timer + 'static;

    /// A timer for one lane.
    fn start(&self) -> Self::Timer;
}

impl<T, F> StartsTimer for F
where
    F: Fn() -> T,
    T: Timer + 'static,
{
    type Timer = T;

    fn start(&self) -> T {
        self()
    }
}

/// Says whether a lane's bounded run is over.
pub(super) trait SaysOver: Fn() -> bool {}

impl<F> SaysOver for F where F: Fn() -> bool + ?Sized {}

impl<D, F> Router<D, F>
where
    D: OpensDatabase + Clone + 'static,
    F: StartsTimer,
{
    /// Runs every lane until `db` is gone, or, where no timer can start, until
    /// each tried its target once.
    pub(super) async fn run(db: D, timer: F, kinds: Vec<Box<dyn Drive>>) {
        let Some(open) = db() else { return };
        let mut router = Self {
            db,
            timer,
            crowd: open.remote_owed.clone(),
            kinds: kinds.into_iter().map(Rc::from).collect(),
            slots: Rc::new(Slots {
                all: Semaphore::new(SLOTS),
                failed: Semaphore::new(FAILED_SLOTS),
            }),
            running: FuturesUnordered::new(),
        };
        router.open_all(&open).await;
        drop(open);
        loop {
            let Some(sweep) = router.timer.start().sleep(SWEEP) else {
                while router.running.next().await.is_some() {}
                return;
            };
            let mut sweep = std::pin::pin!(sweep);
            loop {
                let wake = router.next_wake(sweep.as_mut()).await;
                let Some(db) = (router.db)() else { return };
                match wake {
                    Wake::Ended(target) => router.ended(target),
                    Wake::Request => router.route(),
                    Wake::Sweep => {
                        router.open_all(&db).await;
                        break;
                    }
                }
            }
        }
    }

    /// Waits for what to do next, polling the lanes meanwhile. A lane that
    /// ended goes first, so no request is handed to it.
    async fn next_wake<P>(&mut self, mut sweep: Pin<&mut P>) -> Wake
    where
        P: Future<Output = ()>,
    {
        let mut requested = std::pin::pin!(self.crowd.requests.requested());
        let running = &mut self.running;
        poll_fn(|cx| {
            if let Poll::Ready(Some(target)) = running.poll_next_unpin(cx) {
                return Poll::Ready(Wake::Ended(target));
            }
            if sweep.as_mut().poll(cx).is_ready() {
                return Poll::Ready(Wake::Sweep);
            }
            if requested.as_mut().poll(cx).is_ready() {
                return Poll::Ready(Wake::Request);
            }
            Poll::Pending
        })
        .await
    }

    /// Opens a lane for every target that has none. A new lane starts with a sweep.
    async fn open_all(&mut self, db: &DB) {
        for kind in self.kinds.clone() {
            match kind.targets(db).await {
                Ok(targets) => {
                    for (_, target) in targets {
                        if !self.crowd.has(target) {
                            self.open(&kind, target);
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!(kind = kind.name(), %error, "owed work could not list its targets; the next sweep retries");
                }
            }
        }
    }

    fn open(&mut self, kind: &Rc<dyn Drive>, target: Target) {
        let owed = self.crowd.add(target);
        let gone = Rc::new(Cell::new(false));
        let lane = Lane {
            drain: Drain::new(self.timer.start(), SWEEP, owed),
            kinds: vec![Box::new(Only {
                kind: Rc::clone(kind),
                target,
                slots: Rc::clone(&self.slots),
                failed: Cell::new(false),
                gone: Rc::clone(&gone),
            }) as Box<dyn Drive>],
        };
        let db = self.db.clone();
        self.running.push(Box::pin(async move {
            lane.run(db, move || gone.get()).await;
            target
        }));
    }

    /// Hands each target asked for to its lane, opening one if it has none.
    /// Whether the target is there is for the lane to find out.
    fn route(&mut self) {
        for target in self.crowd.requests.asked() {
            let running = self.crowd.has(target);
            if !running {
                let kind = self.kinds.iter().find(|kind| kind.name() == target.kind);
                if let Some(kind) = kind.cloned() {
                    self.open(&kind, target);
                }
            }
            self.crowd.hand_over(target, |lane| match running {
                true => lane.request(target),
                // The first pass of a new lane takes it without a wake.
                false => lane.defer(target),
            });
        }
    }

    /// Forgets the lane of `target`, which found it dropped.
    fn ended(&mut self, target: Target) {
        self.crowd.end(target, |router| router.request(target));
    }
}
