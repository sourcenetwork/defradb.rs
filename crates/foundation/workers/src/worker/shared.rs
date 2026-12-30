//! What other threads see of a worker: its two bounded inboxes, the admission
//! that bounds them, its run-queue signal, its heartbeat and its counters.
//!
//! Work bound to this worker (an explicit transaction's requests) and work
//! that may run anywhere (queries, least-loaded work, document-affinity
//! jobs) arrive in separate inboxes, so a stuck worker's movable work can be
//! taken by another thread without ever reordering its bound work.
//!
//! Admission counts items and bytes per worker, held from submission until
//! the task finishes, so a worker's queued plus running work stays within its
//! bounds; a submitter waits for a permit instead of growing a queue.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{fence, AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use regolith::sync::{ArrayQueue, Notify, Semaphore, SemaphorePermit};

use super::heartbeat::Heartbeat;
use super::hook_beat::NO_HOOK;
use super::signal::Signal;
use crate::completion::{self, Completion, Fail};
use crate::os::ContextSwitches;
use crate::poll_watch::PollWatch;
use crate::WorkerId;

/// A task's future, built on the worker that runs it.
pub(crate) type LocalFuture = Pin<Box<dyn Future<Output = ()>>>;

/// Builds a task's future on its worker; crosses threads, the future does not.
pub(crate) type Start = Box<dyn FnOnce() -> LocalFuture + Send>;

/// One submission on its way to a worker.
pub(crate) struct Job {
    pub start: Start,
    pub fail: Arc<dyn Fail + Send + Sync>,
    pub name: &'static str,
    /// Document affinity: one task per key at a time on the worker.
    pub key: Option<u64>,
    /// Bound to this worker (its owner); never moved to another.
    pub bound: bool,
    pub admitted: Admitted,
}

impl Job {
    /// Erases `make` into its worker start closure, failure hook, and caller
    /// completion.
    pub(crate) fn prepare<F, Fut>(
        make: F,
    ) -> (Start, Arc<dyn Fail + Send + Sync>, Completion<Fut::Output>)
    where
        F: crate::TaskFactory<Future = Fut> + Send + 'static,
        Fut: Future + 'static,
        Fut::Output: Send + 'static,
    {
        let (sender, completion) = completion::channel();
        let fail: Arc<dyn Fail + Send + Sync> = sender.shared();
        let start: Start = Box::new(move || {
            Box::pin(async move {
                // Checked at its first poll, when it starts, not when it is
                // taken from the inbox: a worker takes a batch at once, and
                // a waiter that gives up meanwhile is still in time.
                if sender.is_cancelled() {
                    return;
                }
                let slot = sender.into_slot();
                slot.send(make().await)
            })
        });
        (start, fail, completion)
    }

    /// Assembles a job from its already-erased parts.
    pub(crate) fn from_parts(
        start: Start,
        fail: Arc<dyn Fail + Send + Sync>,
        name: &'static str,
        key: Option<u64>,
        bound: bool,
        admitted: Admitted,
    ) -> Job {
        Job {
            start,
            fail,
            name,
            key,
            bound,
            admitted,
        }
    }

    /// A job that builds its future with `make` on the worker and delivers
    /// the output to the returned completion.
    #[cfg(test)]
    pub(crate) fn new<F, Fut>(
        make: F,
        name: &'static str,
        key: Option<u64>,
        bound: bool,
        admitted: Admitted,
    ) -> (Job, Completion<Fut::Output>)
    where
        F: crate::TaskFactory<Future = Fut> + Send + 'static,
        Fut: Future + 'static,
        Fut::Output: Send + 'static,
    {
        let (start, fail, completion) = Self::prepare(make);
        (
            Self::from_parts(start, fail, name, key, bound, admitted),
            completion,
        )
    }
}

pub(crate) enum Message {
    Job(Job),
    /// Finish the admitted work, then stop.
    Shutdown,
}

/// A worker's admission permits for one job, given back when dropped.
pub(crate) struct Admitted {
    worker: Arc<WorkerShared>,
    bytes: usize,
}

impl Drop for Admitted {
    fn drop(&mut self) {
        // A caller's waker may immediately re-enter admission.
        self.release();
        self.worker.room.notify_waiters();
    }
}

impl Admitted {
    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }

    /// The worker the permits belong to, where the job goes.
    pub(crate) fn worker(&self) -> &Arc<WorkerShared> {
        &self.worker
    }

    fn release(&self) {
        self.worker.items.add_permits(1);
        self.worker.bytes.add_permits(self.bytes);
    }
}

/// Monotonic counters a worker keeps of itself.
#[derive(Default)]
pub(crate) struct Counters {
    pub polls: AtomicU64,
    pub tasks: AtomicU64,
    pub panics: AtomicU64,
    pub long_polls: AtomicU64,
    pub long_hook_polls: AtomicU64,
    pub moved_out: AtomicU64,
    pub repins: AtomicU64,
    pub priority_resets: AtomicU64,
}

/// Adds one to a counter only its owner writes: a plain load and store, no
/// locked instruction.
pub(crate) fn bump(counter: &AtomicU64) {
    counter.store(counter.load(Ordering::Relaxed) + 1, Ordering::Relaxed);
}

/// One worker's counters and load, read from any thread.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorkerStats {
    /// Task polls run.
    pub polls: u64,
    /// Tasks started.
    pub tasks: u64,
    /// Tasks that panicked.
    pub panics: u64,
    /// Task polls that ran past the stuck limit.
    pub long_polls: u64,
    /// I/O hook polls that ran past the stuck limit.
    pub long_hook_polls: u64,
    /// Queued jobs moved off this worker while it was stuck.
    pub moved_out: u64,
    /// Times this worker found itself off its CPUs and pinned itself again.
    pub repins: u64,
    /// Times this worker's priority was found changed from outside.
    pub priority_resets: u64,
    /// Submissions admitted and not finished (queued plus running).
    pub load: usize,
    /// Whether a poll (a task's or the I/O hook's) is running past the stuck
    /// limit now.
    pub stuck: bool,
    /// How often the worker's thread was switched out so far; `None` where
    /// the platform does not say (only Linux does, per thread).
    pub switches: Option<ContextSwitches>,
}

/// [`WorkerShared`]'s stuck mark when no poll is marked.
const NOT_STUCK: u64 = u64::MAX;

/// How many low bits of a sighting hold the hook poll's number.
const SIGHTED_BITS: u32 = 24;
const SIGHTED_NUMBER: u64 = (1 << SIGHTED_BITS) - 1;
/// The resolution of a sighting's time, in microseconds.
const SIGHTING_UNIT: u64 = 1024;

/// A sighting of the hook poll numbered `number` at `now`, in one word so
/// two monitors agree on it with one compare-and-swap: the time first seen
/// above, rounded up so a sighting never overstates, the number's low bits
/// below.
fn sighting(number: u64, now: u64) -> u64 {
    (now.div_ceil(SIGHTING_UNIT) << SIGHTED_BITS) | (number & SIGHTED_NUMBER)
}

pub(crate) struct WorkerShared {
    pub id: WorkerId,
    pub signal: Arc<Signal>,
    bound: ArrayQueue<Message>,
    free: ArrayQueue<Message>,
    items: Semaphore,
    bytes: Semaphore,
    pub(crate) room: Notify,
    items_cap: usize,
    bytes_cap: usize,
    pub heartbeat: Heartbeat,
    /// The word of the poll the monitor found past the limit, or
    /// [`NOT_STUCK`]; routing goes around this worker while one is marked.
    /// Holding the poll's word, not a flag, lets the worker clear only the
    /// mark for its own poll: a mark the monitor raised for a poll that has
    /// already ended is never charged to the poll after it, and the
    /// monitor's next scan sweeps it.
    stuck: AtomicU64,
    /// The latest task poll claimed for a stuck report, stored as its word
    /// plus one so the zero word still has a smaller unclaimed sentinel.
    reported: AtomicU64,
    /// The word of the latest hook poll reported stuck, or [`NO_HOOK`];
    /// see [`claim_hook_report`](Self::claim_hook_report).
    hook_reported: AtomicU64,
    /// The hook poll the monitors last saw and when they first saw it, as
    /// [`sighting`]: the hook reads no clock, so it is timed from here.
    hook_seen: AtomicU64,
    /// Stop now, dropping what is left.
    pub abandon: AtomicBool,
    /// The worker has stopped: whoever finds a message after this fails it.
    exited: AtomicBool,
    pub counters: Counters,
    /// The OS id of the thread running the worker, 0 until it starts.
    thread: AtomicU64,
    /// Whether this worker is polling, shared with the stuck-poll monitor.
    pub polling: Arc<PollWatch>,
}

impl WorkerShared {
    pub(crate) fn new(
        id: WorkerId,
        signal: Arc<Signal>,
        items: usize,
        bytes: usize,
        polling: Arc<PollWatch>,
    ) -> WorkerShared {
        // A semaphore holds at most `MAX_PERMITS`, which is far smaller on a
        // 32-bit target (wasm32): a budget past it is the same as no budget.
        let items = items.min(Semaphore::MAX_PERMITS);
        let bytes = bytes.min(Semaphore::MAX_PERMITS);
        WorkerShared {
            id,
            signal,
            // One slot more than admission allows, for the shutdown message.
            bound: ArrayQueue::new(items + 1),
            free: ArrayQueue::new(items),
            items: Semaphore::new(items),
            bytes: Semaphore::new(bytes),
            room: Notify::new(),
            items_cap: items,
            bytes_cap: bytes,
            heartbeat: Heartbeat::new(),
            stuck: AtomicU64::new(NOT_STUCK),
            reported: AtomicU64::new(0),
            hook_reported: AtomicU64::new(NO_HOOK),
            hook_seen: AtomicU64::new(u64::MAX),
            abandon: AtomicBool::new(false),
            exited: AtomicBool::new(false),
            counters: Counters::default(),
            thread: AtomicU64::new(0),
            polling,
        }
    }

    /// Marks the poll whose word is `word` as running past the limit,
    /// unless the mark already names the poll shown now: with two monitors,
    /// one held up since it read an older poll must not replace a newer
    /// poll's mark, or its recheck would take that mark down while the
    /// newer poll is still stuck.
    pub(crate) fn mark_stuck(&self, word: u64) {
        let mut mark = self.stuck.load(Ordering::SeqCst);
        loop {
            // A mark whose poll is no longer shown is never shown again, so
            // it stays replaceable until the compare-and-swap; one that
            // moved meanwhile fails it and is looked at again.
            if mark == word || (mark != NOT_STUCK && self.heartbeat.word() == Some(mark)) {
                return;
            }
            match self
                .stuck
                .compare_exchange_weak(mark, word, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => return,
                Err(now) => mark = now,
            }
        }
    }

    /// Clears the mark of the poll whose word is `word`; whether that poll
    /// was the one marked. The worker calls it once per poll, so the common
    /// case is one plain load; a mark it misses is swept by the monitor.
    pub(crate) fn unmark(&self, word: u64) -> bool {
        let cleared = self.stuck.load(Ordering::Relaxed) == word
            && self
                .stuck
                .compare_exchange(word, NOT_STUCK, Ordering::SeqCst, Ordering::Relaxed)
                .is_ok();
        if cleared {
            // This worker can become eligible without a job finishing.
            self.room.notify_waiters();
        }
        cleared
    }

    /// Clears a mark for a poll the heartbeat no longer shows: one raised
    /// as that poll ended, or one the worker's plain load missed.
    pub(crate) fn sweep_mark(&self) {
        let mark = self.stuck.load(Ordering::SeqCst);
        if mark != NOT_STUCK && self.heartbeat.word() != Some(mark) {
            self.unmark(mark);
        }
    }

    /// Claims the report of the hook poll whose word is `word`: true at most
    /// once per hook poll, and never for a poll older than one already
    /// claimed, so a monitor held up since it read an older hook poll does
    /// not report it again after the other monitor reported a newer one.
    /// Hook words grow with the poll's number (wrapping only after 2^62
    /// polls) and none is [`NO_HOOK`].
    pub(crate) fn claim_hook_report(&self, word: u64) -> bool {
        self.hook_reported.fetch_max(word, Ordering::AcqRel) < word
    }

    /// Claims the report of the task poll whose word is `word`: true at most
    /// once per task poll, and never for a poll older than one already
    /// claimed. Task words grow with the poll's start time, so a monitor held
    /// up since it read an older poll does not report it after a newer one.
    pub(crate) fn claim_task_report(&self, word: u64) -> bool {
        let claim = word.saturating_add(1);
        self.reported.fetch_max(claim, Ordering::AcqRel) < claim
    }

    /// How long the monitors have seen the hook poll numbered `number`,
    /// at `now`: 0 the first time, then the time since, to a resolution of
    /// [`SIGHTING_UNIT`] microseconds, never more than it really ran.
    pub(crate) fn hook_elapsed(&self, number: u64, now: u64) -> u64 {
        let seen = self.hook_seen.load(Ordering::Acquire);
        if seen & SIGHTED_NUMBER == number & SIGHTED_NUMBER {
            let first = seen >> SIGHTED_BITS;
            return (now / SIGHTING_UNIT).saturating_sub(first) * SIGHTING_UNIT;
        }
        let _ = self.hook_seen.compare_exchange(
            seen,
            sighting(number, now),
            Ordering::AcqRel,
            Ordering::Relaxed,
        );
        0
    }

    /// Whether a poll is marked as running past the limit.
    pub(crate) fn is_stuck(&self) -> bool {
        self.stuck.load(Ordering::Relaxed) != NOT_STUCK
    }

    /// Records the calling thread as the one running this worker.
    pub(crate) fn bind_thread(&self) {
        if let Some(id) = crate::os::system().thread_id() {
            self.thread.store(id, Ordering::Relaxed);
        }
    }

    /// The context switches of the worker's thread so far, read from the OS.
    fn switches(&self) -> Option<ContextSwitches> {
        match self.thread.load(Ordering::Relaxed) {
            0 => None,
            id => crate::os::system().context_switches(id).ok(),
        }
    }

    /// Take both permits or neither. A failed racing byte acquisition
    /// returns the item and wakes any smaller job that could now fit.
    fn try_permits(&self, bytes: usize) -> Option<(SemaphorePermit<'_>, SemaphorePermit<'_>)> {
        // Do not take and return an item on every retry while bytes are full:
        // that would wake this same waiter without any change in capacity.
        if self.bytes.available_permits() < bytes {
            return None;
        }
        let item = self.items.try_acquire(1)?;
        let Some(room) = self.bytes.try_acquire(bytes) else {
            drop(item);
            self.room.notify_waiters();
            return None;
        };
        Some((item, room))
    }

    /// Waits for room for one job of `bytes` (capped at the worker's byte
    /// bound, so a large job still fits alone). Cancel-safe: dropped before
    /// it completes, it holds nothing.
    pub(crate) async fn admit(self: &Arc<Self>, bytes: usize) -> Admitted {
        let bytes = bytes.clamp(1, self.bytes_cap);
        let (item, room) = loop {
            let changed = self.room.notified();
            if let Some(permits) = self.try_permits(bytes) {
                break permits;
            }
            changed.await;
        };
        item.forget();
        room.forget();
        Admitted {
            worker: self.clone(),
            bytes,
        }
    }

    /// Room for one job of `bytes` if there is some now.
    pub(crate) fn try_admit(self: &Arc<Self>, bytes: usize) -> Option<Admitted> {
        let bytes = bytes.clamp(1, self.bytes_cap);
        let (item, room) = self.try_permits(bytes)?;
        item.forget();
        room.forget();
        Some(Admitted {
            worker: self.clone(),
            bytes,
        })
    }

    /// Submissions admitted and not finished.
    pub(crate) fn load(&self) -> usize {
        self.items_cap
            .saturating_sub(self.items.available_permits())
    }

    /// Queues an admitted job and wakes the worker if it parks. The job's
    /// admission reserved its room, so the push finds space.
    pub(crate) fn push(&self, job: Job) {
        self.push_all(std::iter::once(job));
    }

    /// Queues admitted jobs, then wakes the worker if it parks: once for all
    /// of them, which it finds together.
    pub(crate) fn push_all(&self, jobs: impl IntoIterator<Item = Job>) {
        for job in jobs {
            let inbox = if job.bound { &self.bound } else { &self.free };
            if let Err(Message::Job(job)) = inbox.push(Message::Job(job)) {
                // Unreachable while admission holds; failing the job beats losing it.
                job.fail.fail(crate::Error::ShutDown);
            }
        }
        self.signal.notify();
        // Pairs with `exit`: either the worker's last drain sees this job, or
        // this sees the worker gone and fails what is left.
        fence(Ordering::SeqCst);
        if self.exited.load(Ordering::Relaxed) {
            self.drain_orphans();
        }
    }

    /// The next message, alternating which inbox goes first by `free_first`.
    pub(crate) fn take(&self, free_first: bool) -> Option<Message> {
        if free_first {
            self.free.pop().or_else(|| self.bound.pop())
        } else {
            self.bound.pop().or_else(|| self.free.pop())
        }
    }

    /// The next movable job, for a monitor rerouting a stuck worker's work.
    pub(crate) fn take_free(&self) -> Option<Job> {
        match self.free.pop()? {
            Message::Job(job) => Some(job),
            Message::Shutdown => None,
        }
    }

    pub(crate) fn has_messages(&self) -> bool {
        !self.bound.is_empty() || !self.free.is_empty()
    }

    /// Tells the worker to finish its admitted work and stop.
    pub(crate) fn shutdown(&self) {
        let _ = self.bound.push(Message::Shutdown);
        self.room.notify_waiters();
        self.signal.notify();
    }

    /// Tells the worker to stop now, failing what it has not finished.
    pub(crate) fn abandon(&self) {
        self.abandon.store(true, Ordering::Release);
        self.signal.notify();
    }

    /// The worker has stopped: what reaches its inboxes from now on is failed.
    pub(crate) fn exit(&self) {
        self.exited.store(true, Ordering::Relaxed);
        fence(Ordering::SeqCst);
        self.drain_orphans();
    }

    /// Drops every queued message; each job's completion fails with
    /// [`Error::ShutDown`](crate::Error::ShutDown) and its admission is given
    /// back.
    pub(crate) fn drain_orphans(&self) {
        while let Some(message) = self.take(false) {
            drop(message);
        }
    }

    pub(crate) fn stats(&self) -> WorkerStats {
        let read = |counter: &AtomicU64| counter.load(Ordering::Relaxed);
        WorkerStats {
            polls: read(&self.counters.polls),
            tasks: read(&self.counters.tasks),
            panics: read(&self.counters.panics),
            long_polls: read(&self.counters.long_polls),
            long_hook_polls: read(&self.counters.long_hook_polls),
            moved_out: read(&self.counters.moved_out),
            repins: read(&self.counters.repins),
            priority_resets: read(&self.counters.priority_resets),
            load: self.load(),
            stuck: self.is_stuck(),
            switches: self.switches(),
        }
    }
}
