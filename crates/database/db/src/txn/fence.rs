//! Commits whose caller stopped waiting, fenced until they land.
//!
//! A commit handed to its transaction's owner (`owner::Owners::finish`)
//! still lands after its caller stops waiting: dropping the caller's future
//! does not undo it. Whatever begins after that drop must see the commit, so
//! the database counts the commits still landing (`CommitFences`) and every
//! new transaction and read waits in `DB::new_txn` while the count is above
//! zero.
//!
//! Each commit handed to an owner carries a [`Fence`]: one state word, which
//! the caller and the owner each try once to move out of pending. Exactly
//! one wins. A caller that stops waiting raises the count, then swaps to
//! `ABANDONED`; if the owner was done first, it lowers the count back. The
//! owner, finished with the commit however it ended, swaps to `DONE`; if the
//! caller had left, it lowers the count. Whoever lowers the count wakes every
//! waiter. A commit whose caller never stops waiting never touches the count,
//! and a begin with nothing fenced costs one load.
//!
//! Post-commit work. A commit's post-commit work runs once the commit is
//! durable, while its own fence may still be counted, and opens transactions
//! of its own. Those wait only for fences whose commits are not durable yet:
//! two abandoned commits whose post-commit work each waited for the other's
//! fence would never land, and every later begin would wait behind them. So
//! the work marks its own fence durable before anything else
//! ([`CommitToken::landed`]), and a transaction it opens waits until every
//! counted fence is a durable one. The count word holds both numbers, so one
//! load reads them together: the fences still owed in its low half, and how
//! many of those are durable in its high half. The durable mark is a bit the
//! owner sets in the state word, so the caller's swap and the owner's mark
//! are two read-modify-writes of one word: whichever comes second sees both
//! and enters the fence in the durable half, exactly once. The owner's
//! finish takes a fence that has both out of both halves in one step, even
//! if the caller's entry is still on its way: the high half is read as a
//! signed number, so for that moment it counts one durable fence too few,
//! which only makes waiters wait. Entering the durable half wakes every
//! waiter, so post-commit work that slept while its own caller stood between
//! raising the count and swapping is woken by the swap.
//!
//! Orderings. All writes to the count are read-modify-writes, so a load that
//! reads any value at or after a lowering synchronizes with it.
//! * The caller's raise is ordered before the owner's lowering by the swap
//!   pair: the caller's winning swap releases, the owner's failed swap
//!   acquires. The count therefore never dips below the number of fences
//!   still owed, so a begin that happens after the caller's drop reads a
//!   count of at least one until this commit's lowering.
//! * The owner's winning swap releases what the commit published, and the
//!   caller's failed swap acquires it, so a begin after such a drop sees the
//!   commit too.
//! * Each lowering releases and the begin's load acquires: a begin that
//!   reads zero sees every commit whose fence was lowered.
//! * The caller's swap and the owner's durable mark are read-modify-writes
//!   of the state word, so one of them reads the other's bit.
//! * A waiter reads the wake generation before its load, and each change a
//!   waiter waits for moves the generation after it, so a wake is never
//!   lost.
//!
//! Post-commit work that runs long, a view's build, is a task of its own
//! which begins ordinary transactions. The commit waits for it only while its
//! caller does ([`CommitToken::caller_left`]): once the caller has left, the
//! task's next transaction waits for the fence, so the commit must end first.
//!
//! The protocol is `proofs/tla/CommitFence.tla`, with post-commit work in
//! `proofs/tla/PostCommitFence.tla` and long work beside a commit in
//! `proofs/tla/PostCommitBuild.tla`; the swap and durable-entry laws are
//! `proofs/lean/CommitFence/Swap.lean`.

use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;

use regolith::sync::Notify;

/// Neither side has moved the state word.
const PENDING: u8 = 0;
/// The caller stopped waiting first: the owner lowers the count.
const ABANDONED: u8 = 1;
/// The owner was finished first: nothing is owed.
const DONE: u8 = 2;
/// The commit is durable and its post-commit work is running.
const DURABLE: u8 = 4;
/// The owner finished after the caller left, and lowered the count.
const FINISHED: u8 = 8;

/// One durable fence in the count word's high half.
const DURABLE_ONE: u64 = 1 << 32;
/// The count word's low half: the fences still owed.
const OWED: u64 = DURABLE_ONE - 1;

/// A database's count of commits still landing after their caller stopped
/// waiting, how many of those are durable, and the wake for whoever waits
/// for them.
pub(crate) struct CommitFences {
    outstanding: Count,
    cleared: Notify,
}

/// The count word on a cache line of its own: every begin reads it, while
/// the reference count of the `Arc` holding it changes with every explicit
/// commit.
#[repr(align(128))]
struct Count(AtomicU64);

impl CommitFences {
    pub(crate) fn new() -> Self {
        Self {
            outstanding: Count(AtomicU64::new(0)),
            cleared: Notify::new(),
        }
    }

    /// Whether a commit whose caller stopped waiting may still be landing.
    #[inline]
    pub(crate) fn any(&self) -> bool {
        self.outstanding.0.load(Ordering::Acquire) & OWED != 0
    }

    /// Waits until every counted commit has landed. Post-commit work passes
    /// its commit's `token`: it marks that commit durable, then waits only
    /// until every counted commit is durable, so it waits neither on its own
    /// fence nor on another commit's post-commit work.
    pub(crate) async fn cleared_except(&self, token: Option<&CommitToken>) {
        if let Some(token) = token {
            token.landed();
        }
        loop {
            // Armed before the look, so a change after it wakes us.
            let cleared = self.cleared.notified();
            if self.clear_for(token.is_some()) {
                return;
            }
            cleared.await;
        }
    }

    /// Whether a begin may go ahead: no fence owed, or, for post-commit
    /// work, none owed that is not durable.
    fn clear_for(&self, post_commit: bool) -> bool {
        let word = self.outstanding.0.load(Ordering::Acquire);
        let owed = i64::from((word & OWED) as u32);
        // Signed: a finish may take a fence out before its entry lands.
        let durable = if post_commit {
            i64::from((word >> 32) as u32 as i32)
        } else {
            0
        };
        owed <= durable
    }

    fn raise(&self) {
        // The caller's swap that follows publishes this to the owner.
        self.outstanding.0.fetch_add(1, Ordering::Relaxed);
    }

    fn enter_durable(&self) {
        self.outstanding.0.fetch_add(DURABLE_ONE, Ordering::Release);
        self.cleared.notify_waiters();
    }

    fn lower(&self, by: u64) {
        self.outstanding.0.fetch_sub(by, Ordering::Release);
        self.cleared.notify_waiters();
    }
}

impl Default for CommitFences {
    fn default() -> Self {
        Self::new()
    }
}

/// One commit handed to its owner: the state word its caller and owner race
/// on, and the fences it is counted in.
pub(crate) struct Fence {
    state: AtomicU8,
    fences: Arc<CommitFences>,
}

/// A commit's fence as post-commit work sees it.
#[derive(Clone)]
pub(crate) struct CommitToken(Arc<Fence>);

impl CommitToken {
    /// The commit is durable and its post-commit work is running: called
    /// first by that work, so the transactions it opens and other commits'
    /// post-commit work stop waiting on this fence.
    pub(crate) fn landed(&self) {
        let before = self.0.state.fetch_or(DURABLE, Ordering::AcqRel);
        if before & (ABANDONED | DURABLE | FINISHED) == ABANDONED {
            self.0.fences.enter_durable();
        }
    }

    /// Completes once the commit's caller has stopped waiting for it. The
    /// commit is marked durable first ([`landed`](Self::landed)), so a caller
    /// that leaves later enters the durable half, which wakes this
    /// (`proofs/tla/PostCommitBuild.tla`).
    pub(crate) async fn caller_left(&self) {
        self.landed();
        loop {
            // Armed before the look, so a leave after it wakes us.
            let changed = self.0.fences.cleared.notified();
            if self.0.abandoned() {
                return;
            }
            changed.await;
        }
    }
}

impl Fence {
    pub(crate) fn new(fences: &Arc<CommitFences>) -> Arc<Self> {
        Arc::new(Self {
            state: AtomicU8::new(PENDING),
            fences: Arc::clone(fences),
        })
    }

    /// Whether the caller stopped waiting before the owner began: the owner
    /// abandons the transaction instead of finishing it.
    pub(crate) fn abandoned(&self) -> bool {
        self.state.load(Ordering::Acquire) & ABANDONED != 0
    }

    /// The caller stops waiting. Says whether it left first; if the owner was
    /// already done, the commit is in and nothing stays fenced.
    pub(crate) fn abandon(&self) -> bool {
        self.fences.raise();
        self.leave()
    }

    /// The caller's swap, once the count is raised: abandoned, unless the
    /// owner was done first.
    fn leave(&self) -> bool {
        let mut seen = self.state.load(Ordering::Acquire);
        loop {
            if seen & DONE != 0 {
                self.fences.lower(1);
                return false;
            }
            match self.state.compare_exchange_weak(
                seen,
                seen | ABANDONED,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(now) => seen = now,
            }
        }
        if seen & DURABLE != 0 {
            self.fences.enter_durable();
        }
        true
    }

    /// The owner is finished with the commit: it landed, it failed, or it
    /// was dropped unrun.
    fn finish(&self) {
        let mut seen = self.state.load(Ordering::Acquire);
        while seen & ABANDONED == 0 {
            match self.state.compare_exchange_weak(
                seen,
                seen | DONE,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return,
                Err(now) => seen = now,
            }
        }
        let before = self.state.fetch_or(FINISHED, Ordering::AcqRel);
        self.fences.lower(if before & DURABLE != 0 {
            DURABLE_ONE + 1
        } else {
            1
        });
    }
}

/// The owner's hold on a [`Fence`], carried in the request: dropping it
/// finishes the fence, however the request ends (run to the end, abandoned,
/// dropped unrun, or dropped mid-commit when the worker stops).
pub(crate) struct Landing(Arc<Fence>);

impl Landing {
    pub(crate) fn new(fence: Arc<Fence>) -> Self {
        Self(fence)
    }

    /// Whether the caller stopped waiting before the owner began.
    pub(crate) fn abandoned(&self) -> bool {
        self.0.abandoned()
    }

    /// The fence for work the transaction registered to run after its durable
    /// commit.
    pub(crate) fn token(&self) -> CommitToken {
        CommitToken(Arc::clone(&self.0))
    }
}

impl Drop for Landing {
    fn drop(&mut self) {
        self.0.finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::pin::pin;
    use std::sync::atomic::AtomicUsize;
    use std::task::{Context, Poll, Wake, Waker};

    fn handed_over(fences: &Arc<CommitFences>) -> (Arc<Fence>, Landing) {
        let fence = Fence::new(fences);
        let landing = Landing::new(Arc::clone(&fence));
        (fence, landing)
    }

    /// Counts its wakes.
    #[derive(Default)]
    struct Wakes(AtomicUsize);

    impl Wake for Wakes {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn a_commit_nobody_cancels_never_touches_the_count() {
        let fences = Arc::new(CommitFences::new());
        let (fence, landing) = handed_over(&fences);
        assert!(!fences.any());
        landing.token().landed();
        drop(landing);
        assert!(!fences.any());
        assert!(!fence.abandoned());
        assert_eq!(fences.outstanding.0.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_caller_that_leaves_before_the_reply_fences_until_the_owner_finishes() {
        let fences = Arc::new(CommitFences::new());
        let (fence, landing) = handed_over(&fences);
        assert!(
            fence.abandon(),
            "the owner was not done: the caller left first"
        );
        assert!(fences.any(), "the commit may still land");
        assert!(landing.abandoned());
        let mut cx = Context::from_waker(Waker::noop());
        let mut waiting = pin!(fences.cleared_except(None));
        assert!(waiting.as_mut().poll(&mut cx).is_pending());
        landing.token().landed();
        assert!(
            waiting.as_mut().poll(&mut cx).is_pending(),
            "a begin outside post-commit work waits for the whole landing"
        );
        drop(landing);
        assert!(!fences.any());
        assert_eq!(waiting.as_mut().poll(&mut cx), Poll::Ready(()));
        assert_eq!(fences.outstanding.0.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_caller_that_leaves_after_the_owner_finished_takes_its_raise_back() {
        let fences = Arc::new(CommitFences::new());
        let (fence, landing) = handed_over(&fences);
        landing.token().landed();
        drop(landing);
        assert!(!fence.abandon(), "the owner was done first");
        assert!(!fences.any());
        assert_eq!(fences.outstanding.0.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_failed_or_dropped_commit_clears_its_fence() {
        let fences = Arc::new(CommitFences::new());
        let (fence, landing) = handed_over(&fences);
        assert!(fence.abandon());
        // The owner never ran the commit (it failed, or its worker stopped):
        // dropping its request is all that clears the fence.
        drop(landing);
        assert!(!fences.any());
        assert_eq!(fences.outstanding.0.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn waiters_wake_once_the_last_fence_clears() {
        let fences = Arc::new(CommitFences::new());
        let (first, first_landing) = handed_over(&fences);
        let (second, second_landing) = handed_over(&fences);
        assert!(first.abandon());
        assert!(second.abandon());
        let mut cx = Context::from_waker(Waker::noop());
        let mut waiting = pin!(fences.cleared_except(None));
        assert!(waiting.as_mut().poll(&mut cx).is_pending());
        drop(first_landing);
        assert!(fences.any());
        assert!(waiting.as_mut().poll(&mut cx).is_pending());
        drop(second_landing);
        assert_eq!(waiting.as_mut().poll(&mut cx), Poll::Ready(()));
    }

    #[test]
    fn post_commit_work_waits_for_other_fences_but_not_its_own() {
        let fences = Arc::new(CommitFences::new());
        let (own, own_landing) = handed_over(&fences);
        let own_token = own_landing.token();
        assert!(own.abandon());

        let mut cx = Context::from_waker(Waker::noop());
        let mut waiting = pin!(fences.cleared_except(Some(&own_token)));
        assert_eq!(
            waiting.as_mut().poll(&mut cx),
            Poll::Ready(()),
            "the commit whose post-commit work is running is durable"
        );

        let (other, other_landing) = handed_over(&fences);
        assert!(other.abandon());
        let mut waiting = pin!(fences.cleared_except(Some(&own_token)));
        assert!(waiting.as_mut().poll(&mut cx).is_pending());
        drop(other_landing);
        assert_eq!(waiting.as_mut().poll(&mut cx), Poll::Ready(()));
        drop(own_landing);
        assert_eq!(fences.outstanding.0.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn two_abandoned_commits_post_commit_work_does_not_wait_for_each_other() {
        let fences = Arc::new(CommitFences::new());
        let (first, first_landing) = handed_over(&fences);
        let (second, second_landing) = handed_over(&fences);
        assert!(first.abandon());
        assert!(second.abandon());
        let (first_token, second_token) = (first_landing.token(), second_landing.token());

        let mut cx = Context::from_waker(Waker::noop());
        let mut first_waits = pin!(fences.cleared_except(Some(&first_token)));
        assert!(
            first_waits.as_mut().poll(&mut cx).is_pending(),
            "the second commit is not durable yet"
        );
        let mut second_waits = pin!(fences.cleared_except(Some(&second_token)));
        assert_eq!(
            second_waits.as_mut().poll(&mut cx),
            Poll::Ready(()),
            "the first commit's post-commit work is running: it is durable"
        );
        assert_eq!(first_waits.as_mut().poll(&mut cx), Poll::Ready(()));

        let mut begin = pin!(fences.cleared_except(None));
        assert!(begin.as_mut().poll(&mut cx).is_pending());
        drop(first_landing);
        drop(second_landing);
        assert_eq!(begin.as_mut().poll(&mut cx), Poll::Ready(()));
        assert_eq!(fences.outstanding.0.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_caller_leaving_after_post_commit_work_slept_wakes_it() {
        let fences = Arc::new(CommitFences::new());
        let (own, own_landing) = handed_over(&fences);
        let own_token = own_landing.token();
        // The caller has raised the count but not swapped yet.
        fences.raise();

        let wakes = Arc::new(Wakes::default());
        let waker = Waker::from(Arc::clone(&wakes));
        let mut cx = Context::from_waker(&waker);
        let mut waiting = pin!(fences.cleared_except(Some(&own_token)));
        assert!(waiting.as_mut().poll(&mut cx).is_pending());

        assert!(own.leave());
        assert_eq!(
            wakes.0.load(Ordering::Relaxed),
            1,
            "the swap entered the fence in the durable half and woke the waiter"
        );
        assert_eq!(waiting.as_mut().poll(&mut cx), Poll::Ready(()));
        drop(own_landing);
        assert_eq!(fences.outstanding.0.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn the_caller_and_the_owner_racing_leave_the_count_exact() {
        for _ in 0..1_000 {
            let fences = Arc::new(CommitFences::new());
            let (fence, landing) = handed_over(&fences);
            let owner = std::thread::spawn(move || drop(landing));
            fence.abandon();
            owner.join().unwrap();
            assert_eq!(fences.outstanding.0.load(Ordering::Relaxed), 0);
        }
    }

    #[test]
    fn the_caller_racing_post_commit_work_counts_it_durable_once() {
        for _ in 0..1_000 {
            let fences = Arc::new(CommitFences::new());
            let (fence, landing) = handed_over(&fences);
            let owner = std::thread::spawn(move || {
                landing.token().landed();
                drop(landing);
            });
            fence.abandon();
            owner.join().unwrap();
            assert_eq!(fences.outstanding.0.load(Ordering::Relaxed), 0);
        }
    }
}
