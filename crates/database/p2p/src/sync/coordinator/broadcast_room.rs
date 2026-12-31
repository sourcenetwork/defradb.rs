//! The byte budget for saved writes' gossip waiting to be published (#2489):
//! blocks in the coalescing window or waiting for a publish slot. A write
//! waits for room before it is saved, never after (#4804). Work with room
//! runs on one lane task, so however many writes wait, the coordinator
//! retains a fixed number of task handles (#1099).

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use defra_core::thread_bounds::MaybeBoxFuture;
use futures::future::{select, Either};
use futures::stream::{FuturesUnordered, StreamExt};
use futures::FutureExt;
use kovan_queue::seg_queue::SegQueue;
use regolith::sync::{Notify, UnboundedReceiver, UnboundedSender};

use super::SyncShutdownHandle;

/// One saved write's gossip, holding its room until it finishes. A named
/// type, so the channel's `T: 'static` bound holds under the lane's `Send`
/// check, which a bare boxed `dyn Future` does not prove.
struct Work {
    future: MaybeBoxFuture<'static, ()>,
    _room: Held,
}

impl Future for Work {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        self.future.as_mut().poll(cx)
    }
}

/// The bytes the pending gossip holds, and whether any of it gets published.
struct Budget {
    bytes: usize,
    in_use: AtomicUsize,
    /// Publishes that finished, whatever their result.
    finished: AtomicU64,
    /// No publish finished for a whole wait deadline, and none has since.
    stuck: AtomicBool,
    /// Room freed, or publishing found stuck.
    changed: Notify,
    /// Writes waiting for room right now.
    waiting: AtomicUsize,
    /// Writes that had to wait for room.
    waits: AtomicU64,
}

impl Budget {
    fn full(&self) -> bool {
        self.in_use.load(Ordering::SeqCst) >= self.bytes
    }
}

/// A write counted as waiting for room until this drops.
struct Waiting<'room>(&'room Budget);

impl<'room> Waiting<'room> {
    fn new(budget: &'room Budget) -> Self {
        budget.waiting.fetch_add(1, Ordering::SeqCst);
        budget.waits.fetch_add(1, Ordering::Relaxed);
        Self(budget)
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.waiting.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Room one write's gossip holds; freed on drop.
pub(crate) struct Held {
    budget: Arc<Budget>,
    bytes: usize,
}

impl Drop for Held {
    fn drop(&mut self) {
        let before = self.budget.in_use.fetch_sub(self.bytes, Ordering::SeqCst);
        if before >= self.budget.bytes && before - self.bytes < self.budget.bytes {
            self.budget.changed.notify_waiters();
        }
    }
}

pub(crate) struct BroadcastRoom {
    budget: Arc<Budget>,
    /// Work with room, for the lane.
    work: UnboundedSender<Work>,
    /// The lane's end of `work` until the lane starts.
    idle: SegQueue<UnboundedReceiver<Work>>,
}

impl BroadcastRoom {
    /// A budget of `bytes`, at least one.
    pub(crate) fn new(bytes: usize) -> Self {
        let (work, lane) = regolith::sync::unbounded();
        let idle = SegQueue::new();
        idle.push(lane);
        Self {
            budget: Arc::new(Budget {
                bytes: bytes.max(1),
                in_use: AtomicUsize::new(0),
                finished: AtomicU64::new(0),
                stuck: AtomicBool::new(false),
                changed: Notify::new(),
                waiting: AtomicUsize::new(0),
                waits: AtomicU64::new(0),
            }),
            work,
            idle,
        }
    }

    /// Returns once the budget has room, once nothing was published for a
    /// whole `deadline` (a write must not wait on a stuck network), or once
    /// `shutdown` begins.
    pub(crate) async fn wait_for_room(&self, shutdown: &SyncShutdownHandle, deadline: Duration) {
        let network = shutdown.network();
        // One future for the whole wait: it registers before it reads the
        // flag, so a shutdown at any point ends the wait.
        let mut stopping = std::pin::pin!(shutdown.cancelled());
        let mut waiting = None;
        loop {
            // Taken before the checks, so a change after them wakes it.
            let changed = self.budget.changed.notified();
            if !self.budget.full() || self.budget.stuck.load(Ordering::SeqCst) {
                return;
            }
            waiting.get_or_insert_with(|| Waiting::new(&self.budget));
            let seen = self.finished();
            let changed = std::pin::pin!(network.timeout(deadline, changed));
            match select(stopping.as_mut(), changed).await {
                Either::Left(_) => return,
                Either::Right((Err(_), _)) => {
                    self.stuck_since(seen);
                }
                Either::Right((Ok(()), _)) => {}
            }
        }
    }

    /// Writes waiting for room right now.
    pub(crate) fn waiting(&self) -> usize {
        self.budget.waiting.load(Ordering::SeqCst)
    }

    /// Writes that had to wait for room.
    pub(crate) fn waits(&self) -> u64 {
        self.budget.waits.load(Ordering::Relaxed)
    }

    /// Room for a saved write's `bytes`, without waiting: the writes that
    /// found room together may pass the budget by what they hold. `None` only
    /// when the budget is full and publishing is stuck.
    pub(crate) fn take(&self, bytes: usize) -> Option<Held> {
        // Full first: a stuck state read before could have ended by the time
        // the budget filled.
        if self.budget.full() && self.budget.stuck.load(Ordering::SeqCst) {
            return None;
        }
        self.budget.in_use.fetch_add(bytes, Ordering::SeqCst);
        Some(Held {
            budget: Arc::clone(&self.budget),
            bytes,
        })
    }

    /// How many publishes finished so far.
    pub(crate) fn finished(&self) -> u64 {
        self.budget.finished.load(Ordering::SeqCst)
    }

    /// A publish finished, so publishing is not stuck.
    pub(crate) fn progressed(&self) {
        self.budget.finished.fetch_add(1, Ordering::SeqCst);
        self.budget.stuck.store(false, Ordering::SeqCst);
    }

    /// Called a whole deadline after `finished` was `seen`: whether no publish
    /// finished since. If so publishing is stuck, and waiting writes go on.
    pub(crate) fn stuck_since(&self, seen: u64) -> bool {
        if self.finished() != seen {
            return false;
        }
        let turned = !self.budget.stuck.swap(true, Ordering::SeqCst);
        // A publish that finished in between may have cleared the flag before
        // it was set.
        if self.finished() != seen {
            self.budget.stuck.store(false, Ordering::SeqCst);
            return false;
        }
        self.budget.changed.notify_waiters();
        if turned {
            tracing::warn!(
                pending_bytes = self.in_use(),
                budget_bytes = self.budget.bytes,
                waiting_writes = self.waiting(),
                "no publish finished for a whole wait deadline: writes stop waiting for room, \
                 and gossip past the budget is dropped until one does"
            );
        }
        true
    }

    /// Starts the lane, once; later calls change nothing.
    pub(crate) fn start(&self, shutdown: &SyncShutdownHandle) {
        if let Some(queued) = self.idle.pop() {
            shutdown.spawn_task(lane(queued, shutdown.clone()));
        }
    }

    /// Runs `work` on the lane while holding `room` until it finishes: one
    /// coordinator task polling every admitted write's gossip at once. A
    /// lane not started yet starts here.
    pub(crate) fn run(
        &self,
        shutdown: &SyncShutdownHandle,
        work: MaybeBoxFuture<'static, ()>,
        room: Held,
    ) {
        self.start(shutdown);
        let _ = self.work.try_send(Work {
            future: work,
            _room: room,
        });
    }

    /// Bytes held right now.
    pub(crate) fn in_use(&self) -> usize {
        self.budget.in_use.load(Ordering::SeqCst)
    }
}

/// Polls the admitted gossip until shutdown, then lets what it holds finish
/// within the shutdown drain's budget.
async fn lane(queued: UnboundedReceiver<Work>, shutdown: SyncShutdownHandle) {
    // Boxed once: its `Send` is proved here, not under the select's borrows.
    let mut stopping = Box::pin(async move { shutdown.cancelled().await }).fuse();
    let mut running = FuturesUnordered::new();
    loop {
        if running.is_empty() {
            // An empty FuturesUnordered yields None immediately; only wait on
            // the queue (or shutdown) until there is work to poll again.
            futures::select! {
                work = queued.recv_async().fuse() => match work {
                    Some(work) => running.push(work),
                    None => break,
                },
                () = &mut stopping => break,
            }
            continue;
        }
        futures::select! {
            work = queued.recv_async().fuse() => match work {
                Some(work) => running.push(work),
                None => break,
            },
            _done = running.next().fuse() => {}
            () = &mut stopping => break,
        }
    }
    while running.next().await.is_some() {}
}
