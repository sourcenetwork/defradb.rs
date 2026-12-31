//! The builds of each view in this process: at most one runs and at most one
//! waits behind it (`defra.view.refresh.all_scope_follow_up`). A request for
//! a view whose build runs queues the one follow-up, or joins it when it is
//! queued already, so however many requests arrive, the view is rebuilt at
//! most once more, from sources read after every one of them was made.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use rapidhash::fast::RandomState;
use regolith::sync::{Atom, Event, HopscotchMap, OnceCell};

use schema::CollectionVersion;

use crate::error::abandoned_since;
use crate::switch_wait::SwitchWait;

/// What a build registered under. A later activation or patch of its view
/// changes one of them.
#[derive(Clone, Debug)]
pub struct Fence {
    /// The definition it builds.
    pub version_id: String,
    /// The view's refresh generation.
    pub generation: u64,
    /// The storage the view had.
    pub storage: schema::ViewStorage,
}

/// One build's outcome, shared by every request that waits on it.
pub struct Ticket {
    done: Event,
    outcome: OnceCell<Result<(), String>>,
    /// The definition (version ID) and refresh generation the build
    /// registered under, once it has.
    fence: OnceCell<Fence>,
    /// The switch the build started or joined instead, on a view-only peer.
    switch: OnceCell<Arc<SwitchWait>>,
    /// How many requests joined this build after it was queued.
    joins: AtomicUsize,
}

impl Ticket {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            done: Event::new(),
            outcome: OnceCell::new(),
            fence: OnceCell::new(),
            switch: OnceCell::new(),
            joins: AtomicUsize::new(0),
        })
    }

    fn is_done(&self) -> bool {
        self.done.is_set()
    }

    fn finish(&self, outcome: Result<(), String>) {
        let _ = self.outcome.set(outcome);
        self.done.set();
    }

    /// Waits for the build to end: `Ok`, or the error it failed with.
    pub async fn outcome(&self) -> crate::Result<()> {
        self.done.wait().await;
        self.outcome
            .get()
            .cloned()
            .unwrap_or_else(|| Err("the view build ended without an outcome".into()))
            .map_err(crate::Error::BuildFailed)
    }

    /// The switch the build started or joined, known once it has ended.
    pub fn switch(&self) -> Option<Arc<SwitchWait>> {
        self.switch.get().cloned()
    }
}

/// What one view's slot holds: the build that runs and the one queued.
#[derive(Clone, Default)]
struct Slot {
    running: Option<Arc<Ticket>>,
    follow_up: Option<Arc<Ticket>>,
}

/// What a request for a view's build is to do.
pub enum Entry {
    /// Nothing runs: the request runs the build now.
    Run(Turn),
    /// A build runs: the request queued the follow-up, which it runs once
    /// [`Turn::wait`] returns.
    FollowUp(Turn),
    /// A follow-up is queued: the request waits on its outcome.
    Join(Arc<Ticket>),
}

impl Entry {
    /// The ticket every waiter of this request's build waits on.
    pub fn ticket(&self) -> Arc<Ticket> {
        match self {
            Self::Run(turn) | Self::FollowUp(turn) => turn.ticket.clone(),
            Self::Join(ticket) => ticket.clone(),
        }
    }
}

/// What [`BuildQueue::enter`] decided, before it holds a [`Turn`].
enum Decision {
    Run(Arc<Ticket>),
    FollowUp(Arc<Ticket>),
    Join(Arc<Ticket>),
}

/// The builds of every view, keyed by the view's collection ID.
#[derive(Default)]
pub struct BuildQueue {
    slots: HopscotchMap<String, Arc<Atom<Slot>>, RandomState>,
}

impl BuildQueue {
    /// An empty queue.
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            slots: HopscotchMap::with_hasher(RandomState::new()),
        })
    }

    fn slot(&self, view: &str) -> Arc<Atom<Slot>> {
        match self.slots.get(view) {
            Some(slot) => slot,
            None => self
                .slots
                .get_or_insert(view.to_owned(), Arc::new(Atom::new(Slot::default()))),
        }
    }

    /// Asks for a build of the view whose collection ID is `view`.
    pub fn enter(self: &Arc<Self>, view: &str) -> Entry {
        let slot = self.slot(view);
        // `rcu` reruns its closure when another writer swapped the slot first,
        // so the closure records only the decision: a `Turn` built inside it
        // would be dropped on a rerun, and its `end` would swap the same slot
        // again, failing this attempt's swap forever.
        let mut decision = None;
        slot.rcu(|current| {
            if let Some(follow_up) = &current.follow_up {
                decision = Some(Decision::Join(follow_up.clone()));
                return current.clone();
            }
            let ticket = Ticket::new();
            if current.running.is_none() {
                decision = Some(Decision::Run(ticket.clone()));
                Slot {
                    running: Some(ticket),
                    follow_up: None,
                }
            } else {
                decision = Some(Decision::FollowUp(ticket.clone()));
                Slot {
                    running: current.running.clone(),
                    follow_up: Some(ticket),
                }
            }
        });
        let turn = |ticket| Turn {
            queue: self.clone(),
            view: view.to_owned(),
            ticket,
        };
        match decision.expect("rcu ran its update at least once") {
            Decision::Join(ticket) => {
                ticket.joins.fetch_add(1, Ordering::SeqCst);
                Entry::Join(ticket)
            }
            Decision::Run(ticket) => Entry::Run(turn(ticket)),
            Decision::FollowUp(ticket) => Entry::FollowUp(turn(ticket)),
        }
    }

    /// Ends the running build of the view whose active version is `active` at
    /// once, with why, when it registered under another definition or refresh
    /// generation than that version and `generation`: an activation or a
    /// patch fenced it, so the build asked for next need not wait for it
    /// (`defra.view.generation.latest_wins`). The fenced build goes on until
    /// it notices; its own end changes nothing here.
    pub fn abandon_fenced(&self, active: &CollectionVersion, generation: u64) {
        let Some(slot) = self.slots.get(&active.collection_id) else {
            return;
        };
        let mut abandoned = None;
        slot.rcu(|current| {
            abandoned = current.running.clone().filter(|running| {
                running.fence.get().is_some_and(|fence| {
                    fence.version_id != active.version_id || fence.generation != generation
                })
            });
            if abandoned.is_none() {
                return current.clone();
            }
            Slot {
                running: None,
                follow_up: current.follow_up.clone(),
            }
        });
        if let Some(ticket) = abandoned {
            if let Some(fence) = ticket.fence.get() {
                let why = abandoned_since(active, &fence.version_id, fence.storage);
                ticket.finish(Err(why.to_string()));
            }
        }
    }

    /// Whether a follow-up build of the view `view` is queued in this process.
    pub fn has_follow_up(&self, view: &str) -> bool {
        self.follow_up_joins(view).is_some()
    }

    /// How many requests joined the follow-up build of the view `view`
    /// queued in this process, or `None` when none is queued.
    pub fn follow_up_joins(&self, view: &str) -> Option<usize> {
        self.slots.get(view).and_then(|slot| {
            slot.peek(|current| {
                current
                    .follow_up
                    .as_ref()
                    .map(|queued| queued.joins.load(Ordering::SeqCst))
            })
        })
    }

    /// Whether a build of the view `view` runs or waits in this process.
    pub fn is_busy(&self, view: &str) -> bool {
        self.slots.get(view).is_some_and(|slot| {
            slot.peek(|current| current.running.is_some() || current.follow_up.is_some())
        })
    }
}

/// A request's own build: it ends the build's ticket, with the outcome it is
/// given or, if dropped before, with an error, so no waiter waits forever.
pub struct Turn {
    queue: Arc<BuildQueue>,
    view: String,
    ticket: Arc<Ticket>,
}

impl Turn {
    /// Waits until no other build of the view runs, then marks this one as
    /// running. A follow-up waits for the build ahead of it; a build that has
    /// just run waits for nothing.
    pub async fn wait(&self) {
        let slot = self.queue.slot(&self.view);
        loop {
            let mut ahead = None;
            slot.rcu(|current| {
                ahead = current
                    .running
                    .clone()
                    .filter(|running| !Arc::ptr_eq(running, &self.ticket) && !running.is_done());
                if ahead.is_some() {
                    return current.clone();
                }
                let follow_up = current
                    .follow_up
                    .clone()
                    .filter(|queued| !Arc::ptr_eq(queued, &self.ticket));
                Slot {
                    running: Some(self.ticket.clone()),
                    follow_up,
                }
            });
            match ahead {
                Some(running) => {
                    let _ = running.outcome().await;
                }
                None => return,
            }
        }
    }

    /// Records what the build registered under, which [`BuildQueue::abandon_fenced`] compares.
    pub fn fence(&self, fence: Fence) {
        let _ = self.ticket.fence.set(fence);
    }

    /// Records the switch the build started or joined, which every request
    /// that waits on the build then waits on.
    pub fn switched(&self, switch: Arc<SwitchWait>) {
        let _ = self.ticket.switch.set(switch);
    }

    /// The build's ticket.
    pub fn ticket(&self) -> &Arc<Ticket> {
        &self.ticket
    }

    /// Ends the build with `outcome`, which every waiter on it receives.
    pub fn finish(self, outcome: Result<(), String>) {
        self.end(outcome);
    }

    fn end(&self, outcome: Result<(), String>) {
        if self.ticket.is_done() {
            return;
        }
        let slot = self.queue.slot(&self.view);
        slot.rcu(|current| {
            let mut next = current.clone();
            if next
                .running
                .as_ref()
                .is_some_and(|running| Arc::ptr_eq(running, &self.ticket))
            {
                next.running = None;
            }
            if next
                .follow_up
                .as_ref()
                .is_some_and(|queued| Arc::ptr_eq(queued, &self.ticket))
            {
                next.follow_up = None;
            }
            next
        });
        self.ticket.finish(outcome);
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.end(Err("the view build stopped before it ended".into()));
    }
}
