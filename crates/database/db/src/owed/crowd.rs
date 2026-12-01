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
use rapidhash::fast::RandomState;
use rapidhash::RapidHashSet;
use regolith::sync::{HopscotchMap, Semaphore};
use storage::corekv::Store;

use super::start::Lane;
use super::status::status;
use super::task::Drain;
use super::turn::TurnReport;
use super::{Drive, Failing, Owed, PageSize, Requests, Status, Target, Timer};
use crate::database::DB;

/// How often a lane that waits on the network sweeps, and the longest wait
/// before it tries a failing target again.
const SWEEP: Duration = Duration::from_secs(60);

/// The most targets at work at once, which bounds the memory their pages hold.
const SLOTS: usize = 4;

/// The most of them whose last turn failed.
const FAILED_SLOTS: usize = 2;

/// What every handle of a database shares about these lanes.
#[derive(Clone)]
pub(crate) struct Crowd {
    /// The targets asked for, until the router hands each to its lane.
    pub(crate) requests: Requests,
    pub(super) lanes: Arc<HopscotchMap<Target, Owed, RandomState>>,
}

impl Default for Crowd {
    fn default() -> Self {
        Self {
            requests: Requests::default(),
            lanes: Arc::new(HopscotchMap::with_hasher(RandomState::default())),
        }
    }
}

impl Crowd {
    /// How each kind of owed work stands now.
    pub(crate) fn status(&self) -> Status {
        let mut lanes: Vec<Owed> = self
            .lanes
            .keys()
            .filter_map(|target| self.lanes.get(&target))
            .collect();
        lanes.push(Owed {
            requests: self.requests.clone(),
            ..Owed::default()
        });
        status(&lanes)
    }

    /// What the last tries of `target` left failing.
    pub(crate) fn failing(&self, target: Target) -> Failing {
        self.lanes
            .get(&target)
            .map(|lane| lane.failing(target))
            .unwrap_or_default()
    }
}

struct Slots {
    all: Semaphore,
    failed: Semaphore,
}

/// One target of a kind, as the only one its lane lists.
struct Only<S>
where
    S: Store + 'static,
{
    kind: Rc<dyn Drive<S>>,
    target: Target,
    slots: Rc<Slots>,
    failed: Cell<bool>,
    gone: Rc<Cell<bool>>,
}

impl<S> Drive<S> for Only<S>
where
    S: Store + 'static,
{
    fn name(&self) -> &'static str {
        self.kind.name()
    }

    fn targets(&self, db: &DB<S>) -> Result<Vec<(String, Target)>, String> {
        let mut targets = self.kind.targets(db)?;
        targets.retain(|(_, target)| *target == self.target);
        self.gone.set(targets.is_empty());
        Ok(targets)
    }

    fn turn<'a>(
        &'a self,
        db: &'a DB<S>,
        label: &'a str,
        target: Target,
        pages: usize,
        skip: RapidHashSet<u64>,
        size: PageSize,
    ) -> LocalBoxFuture<'a, TurnReport<String>> {
        Box::pin(async move {
            let _failed = match self.failed.get() {
                true => Some(self.slots.failed.acquire(1).await),
                false => None,
            };
            let _slot = self.slots.all.acquire(1).await;
            let report = self.kind.turn(db, label, target, pages, skip, size).await;
            self.failed.set(report.broke.is_some());
            report
        })
    }
}

/// Hands each request to its target's lane, and opens and ends the lanes.
pub(super) struct Router<S, D, F>
where
    S: Store + 'static,
{
    db: D,
    timer: F,
    crowd: Crowd,
    kinds: Vec<Rc<dyn Drive<S>>>,
    slots: Rc<Slots>,
    running: FuturesUnordered<LocalBoxFuture<'static, Target>>,
}

enum Wake {
    Ended(Target),
    Sweep,
    Request,
}

impl<S, D, F, T> Router<S, D, F>
where
    S: Store + 'static,
    D: Fn() -> Option<Arc<DB<S>>> + Clone + 'static,
    F: Fn() -> T,
    T: Timer + 'static,
{
    /// Runs every lane until `db` is gone, or, where no timer can start, until
    /// each tried its target once.
    pub(super) async fn run(db: D, timer: F, kinds: Vec<Box<dyn Drive<S>>>) {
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
        router.open_all(&open);
        drop(open);
        loop {
            let Some(sweep) = (router.timer)().sleep(SWEEP) else {
                while router.running.next().await.is_some() {}
                return;
            };
            let mut sweep = std::pin::pin!(sweep);
            loop {
                let wake = router.next_wake(sweep.as_mut()).await;
                let Some(db) = (router.db)() else { return };
                match wake {
                    Wake::Ended(target) => router.ended(target),
                    Wake::Request => router.route(&db),
                    Wake::Sweep => {
                        router.open_all(&db);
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
    fn open_all(&mut self, db: &DB<S>) {
        for kind in self.kinds.clone() {
            match kind.targets(db) {
                Ok(targets) => {
                    for (_, target) in targets {
                        if self.crowd.lanes.get(&target).is_none() {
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

    fn open(&mut self, kind: &Rc<dyn Drive<S>>, target: Target) {
        let owed = Owed::default();
        self.crowd.lanes.insert(target, owed.clone());
        let gone = Rc::new(Cell::new(false));
        let lane = Lane {
            drain: Drain::new((self.timer)(), SWEEP, owed),
            kinds: vec![Box::new(Only {
                kind: Rc::clone(kind),
                target,
                slots: Rc::clone(&self.slots),
                failed: Cell::new(false),
                gone: Rc::clone(&gone),
            }) as Box<dyn Drive<S>>],
        };
        let db = self.db.clone();
        self.running.push(Box::pin(async move {
            lane.run(db, move || gone.get()).await;
            target
        }));
    }

    /// Hands each target asked for to its lane, opening one it has none for.
    fn route(&mut self, db: &DB<S>) {
        let mut missing = false;
        for target in self.crowd.requests.take(|_| {}) {
            match self.crowd.lanes.get(&target) {
                Some(lane) => lane.requests.request(target),
                // A target that is listed gets a lane, whose sweep does what was asked.
                None => missing = true,
            }
        }
        if missing {
            self.open_all(db);
        }
    }

    /// Forgets the lane of `target`, which found it dropped. What it was asked
    /// meanwhile is asked again, in case the target came back.
    fn ended(&mut self, target: Target) {
        if let Some(lane) = self.crowd.lanes.remove(&target) {
            if !lane.requests.take(|_| {}).is_empty() {
                self.crowd.requests.request(target);
            }
        }
    }
}
