//! What the router, its lanes and their status share. A request moves between
//! the router and a lane, and a status read that meets a move does not miss it
//! (`proofs/tla/OwedHandover.tla`).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use rapidhash::fast::RandomState;
use regolith::sync::HopscotchMap;

use super::status::Tally;
use super::{Failing, Owed, Requests, Status, Target};

/// Asks a lane.s requests, so a request that meets a read is not lost.
pub(super) trait AsksRequests: FnOnce(&Requests) {}

impl<F> AsksRequests for F where F: FnOnce(&Requests) + ?Sized {}

/// Runs after each place a status read looks at, so a move is not missed.
pub(super) trait MarksPlaces: FnMut() {}

impl<F> MarksPlaces for F where F: FnMut() + ?Sized {}

/// Reads what a settled read returns, once no request moved meanwhile.
pub(super) trait ReadsSettled: FnMut() -> Self::Value {
    type Value;
}

impl<T, F> ReadsSettled for F
where
    F: FnMut() -> T,
{
    type Value = T;
}

/// What every handle of a database shares about these lanes.
#[derive(Clone)]
pub(crate) struct Crowd {
    /// The targets asked for, until the router hands each to its lane.
    pub(crate) requests: Requests,
    pub(super) lanes: Arc<HopscotchMap<Target, Shared, RandomState>>,
    pub(super) moves: Arc<Moves>,
}

/// How many requests moved so far, so a read knows which moved while it ran.
#[derive(Default)]
pub(super) struct Moves {
    pub(super) handed: AtomicU64,
    pub(super) returned: AtomicU64,
}

/// What a lane shares with the router and the status.
#[derive(Clone, Default)]
pub(super) struct Shared {
    pub(super) owed: Owed,
    /// The number of the last request handed to it.
    pub(super) handed: Arc<AtomicU64>,
}

impl Default for Crowd {
    fn default() -> Self {
        Self {
            requests: Requests::default(),
            lanes: Arc::new(HopscotchMap::with_hasher(RandomState::default())),
            moves: Arc::default(),
        }
    }
}

impl Crowd {
    pub(super) fn has(&self, target: Target) -> bool {
        self.lanes.get(&target).is_some()
    }

    /// A lane of its own for `target`.
    pub(super) fn add(&self, target: Target) -> Owed {
        let lane = Shared::default();
        self.lanes.insert(target, lane.clone());
        lane.owed
    }

    /// Moves the request for `target` to its lane with `ask`. Only for the
    /// task that runs the lanes: one that ran meanwhile could lose a request.
    pub(super) fn hand_over<F>(&self, target: Target, ask: F)
    where
        F: AsksRequests,
    {
        self.give(target, ask);
        self.requests.take_one(target);
    }

    /// A read that started before and misses the request sees the number,
    /// so the number comes after the request.
    pub(super) fn give<F>(&self, target: Target, ask: F)
    where
        F: AsksRequests,
    {
        if let Some(lane) = self.lanes.get(&target) {
            ask(&lane.owed.requests);
            let handed = self.moves.handed.fetch_add(1, Ordering::SeqCst) + 1;
            lane.handed.store(handed, Ordering::SeqCst);
        }
    }

    /// Forgets the lane of `target`. What it was asked meanwhile goes back to
    /// the router with `ask`, in case the target came back.
    pub(super) fn end<F>(&self, target: Target, ask: F)
    where
        F: AsksRequests,
    {
        self.give_back(target, ask);
        self.lanes.remove(&target);
    }

    pub(super) fn give_back<F>(&self, target: Target, ask: F)
    where
        F: AsksRequests,
    {
        if let Some(lane) = self.lanes.get(&target) {
            lane.owed.requests.take(|asked| {
                if !asked.is_empty() {
                    ask(&self.requests);
                    self.moves.returned.fetch_add(1, Ordering::SeqCst);
                }
            });
        }
    }

    /// How each kind of owed work stands now.
    pub(crate) fn status(&self) -> Status {
        self.status_at(|| {})
    }

    /// The status, with a call of `between` after each place it looks at.
    pub(super) fn status_at<F>(&self, mut between: F) -> Status
    where
        F: MarksPlaces,
    {
        self.settled(|| {
            let mut tally = Tally::default();
            let before = self.moves.handed.load(Ordering::SeqCst);
            for lane in self.lanes.values() {
                tally.add(&lane.owed);
            }
            between();
            tally.waits(self.requests.asked());
            between();
            tally.waits(self.handed_since(before));
            between();
            tally.status()
        })
    }

    /// What `read` returns, read while no request went back to the router. A
    /// lane that ended keeps no number for the read to find.
    fn settled<F>(&self, mut read: F) -> F::Value
    where
        F: ReadsSettled,
    {
        loop {
            let returned = self.moves.returned.load(Ordering::SeqCst);
            let value = read();
            if self.moves.returned.load(Ordering::SeqCst) == returned {
                return value;
            }
        }
    }

    /// The targets handed over since `before`, which may be in neither place a
    /// read looked at.
    fn handed_since(&self, before: u64) -> Vec<Target> {
        self.lanes
            .iter()
            .filter(|(_, lane)| lane.handed.load(Ordering::SeqCst) > before)
            .map(|(target, _)| target)
            .collect()
    }

    /// What the last tries of `target` left failing. Only its lane knows, so
    /// no move can hide it.
    pub(crate) fn failing(&self, target: Target) -> Failing {
        self.lanes
            .get(&target)
            .map(|lane| lane.owed.failing(target))
            .unwrap_or_default()
    }
}
