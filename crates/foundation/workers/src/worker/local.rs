//! A worker's own state: its tasks, timers and per-key queues, and how a task
//! is spawned, polled under `catch_unwind` with a heartbeat, and finished.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::panic::{self, AssertUnwindSafe};
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use super::heartbeat::{task_word, REPORTED};
use super::hook_beat::NO_HOOK;
use super::keyed::Keyed;
use super::shared::{bump, Admitted, Job, LocalFuture, WorkerShared};
use super::signal::TaskWaker;
use super::slab::{Key, Slab};
use super::timers::Timers;
use super::{drop_quietly, micros, panic_message, report_long_poll, Tuning};
use crate::clock::Clock;
use crate::completion::{self, Completion, Fail};
use crate::poll_watch::Polling;
use crate::Error;

/// What a worker attaches to a task.
struct Meta {
    key: Option<u64>,
    /// Held for its drop: gives the worker's admission back when the task ends.
    _admitted: Option<Admitted>,
    /// Shutdown does not wait for it; it is dropped when the worker stops.
    daemon: bool,
    /// Its polls are work the stuck-poll monitor times. The pool's own
    /// bookkeeping (the monitor, the recheck) is not: counting it would let
    /// a watcher wake itself.
    watched: bool,
}

/// What one [`Local::poll`] found.
pub(super) enum Polled {
    /// The task was already gone: a stale wake.
    Stale,
    /// Polled; its work is not the stuck-poll monitor's to time.
    Unwatched,
    /// Polled, with the pool marked as polling until the guard drops.
    Watched(Polling),
}

struct Task {
    future: Option<LocalFuture>,
    waker: Arc<TaskWaker>,
    fail: Option<Arc<dyn Fail>>,
    name: &'static str,
    meta: Meta,
    /// Already reported as stuck: never reported again.
    reported: bool,
}

impl Drop for Task {
    /// A task that ends without its future sending a result (dropped at
    /// shutdown or cancelled) fails its completion; one that sent or
    /// panicked has settled it already, and this changes nothing.
    fn drop(&mut self) {
        if let Some(fail) = &self.fail {
            fail.fail(Error::ShutDown);
        }
    }
}

/// A worker's state, owned by its thread and shared there by `Rc` with the
/// futures (timers) that need it.
pub(crate) struct Local {
    pub(super) shared: Arc<WorkerShared>,
    pub(super) clock: Arc<dyn Clock>,
    pub(super) tuning: Tuning,
    tasks: RefCell<Slab<Task>>,
    pub(super) timers: RefCell<Timers>,
    keyed: RefCell<Keyed<Job>>,
    /// Tasks shutdown waits for (everything but daemons).
    live: Cell<usize>,
    pub(super) draining: Cell<bool>,
    closed: Cell<bool>,
    /// Hook polls begun, numbering their heartbeat words.
    pub(super) hooks: Cell<u64>,
    /// The word of the hook poll the heartbeat still shows, not yet
    /// accounted for, or [`NO_HOOK`].
    pub(super) open_hook: Cell<u64>,
    /// When that hook poll started, kept only when the worker times its own
    /// polls.
    pub(super) hook_start: Cell<u64>,
    /// When the last task poll started, on the pool's clock: the turn ends
    /// its run batch by it without reading the clock again.
    pub(super) poll_start: Cell<u64>,
}

impl Local {
    pub(super) fn new(shared: Arc<WorkerShared>, clock: Arc<dyn Clock>, tuning: Tuning) -> Local {
        Local {
            shared,
            clock,
            tuning,
            tasks: RefCell::new(Slab::new()),
            timers: RefCell::new(Timers::new()),
            keyed: RefCell::new(Keyed::new()),
            live: Cell::new(0),
            draining: Cell::new(false),
            closed: Cell::new(false),
            hooks: Cell::new(0),
            open_hook: Cell::new(NO_HOOK),
            hook_start: Cell::new(0),
            poll_start: Cell::new(0),
        }
    }

    /// Stops taking work and drops every task, waiting job and timer, on this
    /// thread: each task's completion fails and its admission is given back.
    pub(super) fn close(&self) {
        self.closed.set(true);
        let tasks = self.tasks.borrow_mut().drain();
        tasks.into_iter().for_each(drop_quietly);
        self.live.set(0);
        let waiting = self.keyed.borrow_mut().drain();
        waiting.into_iter().for_each(drop_quietly);
        self.timers.borrow_mut().clear();
    }

    pub(crate) fn now(&self) -> u64 {
        self.clock.now_micros()
    }

    pub(super) fn spawn<F>(
        &self,
        name: &'static str,
        future: F,
        daemon: bool,
        watched: bool,
    ) -> crate::Result<Completion<F::Output>>
    where
        F: Future + 'static,
        F::Output: 'static,
    {
        if self.closed.get() {
            return Err(Error::ShutDown);
        }
        let (sender, completion) = completion::channel();
        let fail: Arc<dyn Fail> = sender.shared();
        let slot = sender.into_slot();
        let future: LocalFuture = Box::pin(async move { slot.send(future.await) });
        self.spawn_erased(name, future, fail, daemon, watched);
        Ok(completion)
    }

    #[inline(never)]
    fn spawn_erased(
        &self,
        name: &'static str,
        future: LocalFuture,
        fail: Arc<dyn Fail>,
        daemon: bool,
        watched: bool,
    ) {
        self.insert(
            name,
            future,
            Some(fail),
            Meta {
                key: None,
                _admitted: None,
                daemon,
                watched,
            },
        );
    }

    fn insert(
        &self,
        name: &'static str,
        future: LocalFuture,
        fail: Option<Arc<dyn Fail>>,
        meta: Meta,
    ) {
        let mut tasks = self.tasks.borrow_mut();
        let key = tasks.next_key();
        if !meta.daemon {
            self.live.set(self.live.get() + 1);
        }
        let waker = TaskWaker::new(self.shared.signal.clone(), key);
        tasks.insert(Task {
            future: Some(future),
            waker,
            fail,
            name,
            meta,
            reported: false,
        });
        drop(tasks);
        bump(&self.shared.counters.tasks);
        self.shared.signal.schedule(key);
    }

    /// Starts a submitted job, or queues it behind its key's running task.
    pub(super) fn start(&self, job: Job) {
        if self.closed.get() {
            return drop_quietly(job);
        }
        let job = match job.key {
            Some(key) => match self.keyed.borrow_mut().admit(key, job) {
                Some(job) => job,
                None => return,
            },
            None => job,
        };
        self.launch(job);
    }

    fn launch(&self, job: Job) {
        let Job {
            start,
            fail,
            name,
            key,
            admitted,
            ..
        } = job;
        let fail: Arc<dyn Fail> = fail;
        self.insert(
            name,
            start(),
            Some(fail),
            Meta {
                key,
                _admitted: Some(admitted),
                daemon: false,
                watched: true,
            },
        );
    }

    /// Polls the task `key`. With `then_hook` the heartbeat moves straight on
    /// to the hook poll the caller makes next; otherwise it goes idle.
    pub(super) fn poll(&self, key: Key, then_hook: bool) -> Polled {
        let taken = self.tasks.borrow_mut().get_mut(key).and_then(|task| {
            task.waker.clear();
            let future = task.future.take()?;
            Some((
                future,
                Waker::from(task.waker.clone()),
                task.name,
                task.reported,
                task.meta.watched,
            ))
        });
        let Some((mut future, waker, name, reported, watched)) = taken else {
            return Polled::Stale;
        };
        let start = self.now();
        self.poll_start.set(start);
        let flag = if reported { REPORTED } else { 0 };
        self.shared
            .heartbeat
            .begin(start, key.to_bits() | flag, name);
        self.close_hook(|| start);
        bump(&self.shared.counters.polls);
        let mut cx = Context::from_waker(&waker);
        // A poll is what the stuck-poll monitor times: it scans only while
        // one runs, so an idle pool wakes nothing. The guard outlives the
        // hook poll that follows, which is the same work.
        let polling = watched.then(|| self.shared.polling.begin(self.shared.id.index));
        let result = panic::catch_unwind(AssertUnwindSafe(|| future.as_mut().poll(&mut cx)));
        let end = self.own_now();
        if then_hook {
            self.begin_hook(end);
        } else {
            self.shared.heartbeat.idle();
        }
        let long = self.after_poll(name, start, end, reported);
        match result {
            Ok(Poll::Pending) => match self.tasks.borrow_mut().get_mut(key) {
                Some(task) => {
                    task.future = Some(future);
                    task.reported |= long;
                }
                None => drop_quietly(future),
            },
            Ok(Poll::Ready(())) => self.finish(key, future, None),
            Err(payload) => self.finish(key, future, Some(panic_message(payload.as_ref()))),
        }
        match polling {
            Some(polling) => Polled::Watched(polling),
            None => Polled::Unwatched,
        }
    }

    /// Whether the poll that started at `start` and ended at `end` ran past
    /// the limit: marked by the monitor while it ran, or measured here when
    /// nothing watches. The heartbeat has already left it, so a mark the
    /// monitor raises from now on is not for it and is swept.
    fn after_poll(&self, name: &'static str, start: u64, end: u64, reported: bool) -> bool {
        let shared = &self.shared;
        if shared.unmark(task_word(start)) {
            return true;
        }
        if self.tuning.monitored {
            return false;
        }
        let elapsed = end.saturating_sub(start);
        if elapsed <= micros(self.tuning.stuck_after) {
            return false;
        }
        bump(&shared.counters.long_polls);
        if !reported {
            report_long_poll(shared.id.index, name, elapsed, self.tuning.stuck_after);
        }
        true
    }

    fn finish(&self, key: Key, future: LocalFuture, panic: Option<String>) {
        let task = self.tasks.borrow_mut().remove(key);
        if let (Some(message), Some(task)) = (panic, &task) {
            bump(&self.shared.counters.panics);
            tracing::warn!(
                task = task.name,
                worker = self.shared.id.index,
                message = message.as_str(),
                "a task panicked; its caller gets the error and the worker goes on"
            );
            if let Some(fail) = &task.fail {
                fail.fail(Error::Panicked {
                    task: task.name,
                    message,
                });
            }
        }
        drop_quietly(future);
        let Some(task) = task else { return };
        if !task.meta.daemon {
            self.live.set(self.live.get().saturating_sub(1));
        }
        let next = task
            .meta
            .key
            .and_then(|key| self.keyed.borrow_mut().finished(key));
        drop_quietly(task);
        if let Some(job) = next {
            self.launch(job);
        }
    }

    /// Nothing admitted is left to run.
    pub(super) fn drained(&self) -> bool {
        self.live.get() == 0 && self.keyed.borrow().is_empty() && !self.shared.has_messages()
    }

    pub(super) fn timers_due(&self) -> bool {
        self.timers
            .borrow_mut()
            .next_due()
            .is_some_and(|due| due <= self.now())
    }
}
