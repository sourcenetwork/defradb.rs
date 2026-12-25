//! A worker's loop: rounds of inbox, tasks, hook and timers; idling by
//! spinning, then parking; and stopping, which fails what is left.

use std::future::Future;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::task::Waker;
use std::time::Duration;

use super::local::{Local, Polled};
use super::shared::{self, WorkerShared};
use super::{drop_quietly, micros, on_worker, Tuning, CURRENT};
use crate::clock::Clock;
use crate::completion::Completion;
use crate::hook::Hook;
use crate::poll_watch::Polling;
use crate::Error;

/// A worker's hook and when it must next be polled.
struct HookState {
    hook: Option<Box<dyn Hook>>,
    due: Option<u64>,
    budget: usize,
    /// The hook's last poll left work owed. The next poll runs it and can
    /// block like a task, so the stuck-poll monitor must be watching; a poll
    /// with nothing owed only takes completions in, and marking it would
    /// wake a resting monitor after every turn the pool's own bookkeeping
    /// takes.
    owes: bool,
}

impl HookState {
    /// Marks the worker as polling while the hook owes work, for a hook poll
    /// no watched task poll already covers.
    fn watch(&self, local: &Local) -> Option<Polling> {
        (self.owes && self.hook.is_some())
            .then(|| local.shared.polling.begin(local.shared.id.index))
    }

    /// Polls the hook on its own, under its own heartbeat, and leaves the
    /// worker between polls; the completions it delivered.
    fn poll(&mut self, local: &Local) -> usize {
        if self.hook.is_none() {
            return 0;
        }
        let _owed = self.watch(local);
        local.begin_hook(local.own_now());
        let completed = self.poll_begun(local);
        local.end_beat();
        completed
    }

    /// Polls the hook whose heartbeat a task poll already handed over, so
    /// its time is never charged to that task; the completions it delivered.
    fn poll_begun(&mut self, local: &Local) -> usize {
        let Some(hook) = self.hook.as_mut() else {
            return 0;
        };
        let progress = hook.poll(self.budget);
        self.due = progress
            .wake_in
            .map(|wait| local.now().saturating_add(micros(wait)));
        self.owes = progress.more;
        progress.completed
    }
}

/// A running worker on the calling thread. Dropping it stops the worker:
/// every task it holds is dropped (failing its completion), and every
/// message it has not taken is failed.
pub(crate) struct Worker {
    local: Rc<Local>,
    hook: HookState,
    unpark: Waker,
    woken: Vec<Waker>,
    /// A task was polled since the worker last tried to rest. The idle spin
    /// buys latency for work that follows work; a wake that brought none (a
    /// timer, a peer's completion) parks at once instead.
    polled_since_rest: bool,
}

impl Worker {
    /// Makes the calling thread `shared`'s worker. Errors if it already is
    /// one.
    pub(crate) fn new(
        shared: Arc<WorkerShared>,
        clock: Arc<dyn Clock>,
        tuning: Tuning,
        hook: Option<Box<dyn Hook>>,
    ) -> crate::Result<Worker> {
        if on_worker() {
            return Err(Error::OnWorker);
        }
        shared.bind_thread();
        let unpark = Waker::from(shared.signal.clone());
        let budget = tuning.io_budget;
        let local = Rc::new(Local::new(shared, clock, tuning));
        CURRENT.with(|current| *current.borrow_mut() = Some(local.clone()));
        Ok(Worker {
            local,
            hook: HookState {
                hook,
                due: None,
                budget,
                owes: false,
            },
            unpark,
            woken: Vec::new(),
            polled_since_rest: false,
        })
    }

    pub(crate) fn shared(&self) -> &Arc<WorkerShared> {
        &self.local.shared
    }

    /// Spawns a daemon from outside any task: the pool's own periodic jobs
    /// (the monitor, the recheck), whose polls are not work to time.
    pub(crate) fn spawn_daemon<F>(&self, name: &'static str, future: F)
    where
        F: Future<Output = ()> + 'static,
    {
        let _ = self.local.spawn(name, future, true, false);
    }

    /// Spawns a task from outside any task (the driving thread in driven
    /// mode).
    #[track_caller]
    pub(crate) fn spawn<F>(&self, future: F) -> crate::Result<Completion<F::Output>>
    where
        F: Future + 'static,
        F::Output: 'static,
    {
        self.local
            .spawn(std::panic::Location::caller().file(), future, false, true)
    }

    /// One round: a batch from the inboxes, a batch of ready tasks with the
    /// hook polled between them, then due timers. Returns how much it did;
    /// zero means the worker may idle.
    ///
    /// The task batch ends at `run_batch` polls or at the first poll that
    /// starts `turn_slice` after the batch's first, whichever comes first: a
    /// task that yields often never trips the stuck-poll monitor, so this is
    /// what bounds how long a job queued behind it waits for the inbox.
    pub(crate) fn turn(&mut self) -> usize {
        let local = &self.local;
        let mut done = 0;
        for i in 0..local.tuning.inbox_batch {
            match local.shared.take(i % 2 == 1) {
                Some(shared::Message::Job(job)) => local.start(job),
                Some(shared::Message::Shutdown) => local.draining.set(true),
                None => break,
            }
            done += 1;
        }
        let mut polled = 0;
        let mut batch_start = None;
        let slice = micros(local.tuning.turn_slice);
        while polled < local.tuning.run_batch {
            let Some(key) = local.shared.signal.pop() else {
                break;
            };
            // The hook poll that follows is timed like the task: under the
            // task's mark, or, after a poll of the pool's own bookkeeping,
            // under its own while the hook owes work.
            let held = match local.poll(key, self.hook.hook.is_some()) {
                Polled::Stale => continue,
                Polled::Watched(polling) => Some(polling),
                Polled::Unwatched => self.hook.watch(local),
            };
            polled += 1;
            done += self.hook.poll_begun(local);
            drop(held);
            let started = local.poll_start.get();
            let first = *batch_start.get_or_insert(started);
            if started.saturating_sub(first) >= slice {
                break;
            }
        }
        if polled == 0 {
            done += self.hook.poll(local);
        }
        local.end_beat();
        self.polled_since_rest |= polled > 0;
        done += polled;
        if !local.timers.borrow().is_empty() {
            let now = local.now();
            local.timers.borrow_mut().fire(now, &mut self.woken);
            done += self.woken.len();
            self.woken.drain(..).for_each(Waker::wake);
        }
        done
    }

    /// Whether the worker should stop: told to abandon, or told to shut down
    /// and nothing admitted is left.
    pub(crate) fn finished(&self) -> bool {
        self.local.shared.abandon.load(Ordering::Acquire)
            || (self.local.draining.get() && self.local.drained())
    }

    /// Something is ready to run now.
    pub(crate) fn has_work(&self) -> bool {
        self.local.shared.signal.has_ready()
            || self.local.shared.has_messages()
            || self.local.timers_due()
    }

    /// When the worker must run next with nothing else waking it: its
    /// earliest timer or the hook's deadline, on the pool's clock.
    pub(crate) fn next_due(&self) -> Option<u64> {
        let timer = self.local.timers.borrow_mut().next_due();
        match (timer, self.hook.due) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// How long until [`next_due`](Self::next_due), from now.
    pub(crate) fn wait_for(&self) -> Option<Duration> {
        self.next_due()
            .map(|due| Duration::from_micros(due.saturating_sub(self.local.now())))
    }

    /// Runs until told to stop.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn run(mut self) {
        loop {
            let done = self.turn();
            if self.finished() {
                break;
            }
            if done == 0 {
                self.idle();
            }
        }
    }

    /// The worker is about to rest: marks it parked, so the next push, wake
    /// or hook completion wakes it, and hands the hook its waker. Returns
    /// `false`, leaving it running, when work arrived meanwhile. Either way
    /// the work before it no longer earns a spin.
    pub(crate) fn rest(&mut self) -> bool {
        self.polled_since_rest = false;
        let signal = &self.local.shared.signal;
        signal.parking();
        if self.has_work() || self.finished() {
            signal.running();
            return false;
        }
        if let Some(hook) = self.hook.hook.as_mut() {
            hook.idle(&self.unpark);
        }
        true
    }

    /// How long to spin before parking: the configured spin when a task was
    /// polled since the worker last tried to rest, nothing otherwise.
    pub(super) fn spin_before_rest(&self) -> Duration {
        if self.polled_since_rest {
            self.local.tuning.idle_spin
        } else {
            Duration::ZERO
        }
    }

    /// Nothing to do: spin briefly, then park until a push, a wake, a timer
    /// or the hook needs the worker.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn idle(&mut self) {
        let spin = micros(self.spin_before_rest());
        if spin > 0 {
            let until = self.local.now().saturating_add(spin);
            let mut round = 0u32;
            loop {
                if self.has_work() {
                    return;
                }
                round = round.wrapping_add(1);
                if round.is_multiple_of(64) {
                    if self.hook.poll(&self.local) > 0 {
                        return;
                    }
                    if self.local.now() >= until {
                        break;
                    }
                }
                std::hint::spin_loop();
            }
        }
        if !self.rest() {
            return;
        }
        match self.wait_for() {
            Some(wait) => std::thread::park_timeout(wait),
            None => std::thread::park(),
        }
        self.local.shared.signal.running();
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let local = &self.local;
        local.close();
        local.shared.heartbeat.idle();
        local.shared.exit();
        drop_quietly(self.hook.hook.take());
        CURRENT.with(|current| *current.borrow_mut() = None);
    }
}
