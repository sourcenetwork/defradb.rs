//! Work handed to the pool that its owner stops together: P2P's merges at
//! P2P's shutdown. [`run_on`](crate::run_on) runs a task it started to its
//! end, whoever waits for it; a task that runs through a [`StopGroup`]'s
//! [`Member`] ends at its next poll once the group stops instead, and the
//! group says when the last one ended. A stop never cuts a commit's
//! post-commit work off: from its commit until that work ended, the job
//! holds its member's [`CommitFence`], and the stop waits for it. Model:
//! `proofs/tla/P2PMergeStop.tla`. [`Background`](crate::Background) work's
//! abort waits on the same fence (`proofs/tla/NodeShutdown.tla`).

use std::cell::RefCell;
use std::future::{poll_fn, Future};
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::Poll;

use regolith::sync::{Event, Notify};

thread_local! {
    /// The fence of the stoppable work this thread is polling.
    static POLLING: RefCell<Option<Fence>> = const { RefCell::new(None) };
}

/// What a stop may not cut: the commits of one piece of stoppable work whose
/// post-commit work has not ended.
#[derive(Clone)]
struct Fence {
    commits: Arc<AtomicUsize>,
    work: Fenced,
}

/// The stoppable work a [`CommitFence`] belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fenced {
    /// A [`StopGroup`] member's job.
    Member,
    /// [`Background`](crate::Background) work.
    Background,
}

/// Runs `job` until it ends, or until `stop` completes: `None` then, and
/// `job` is dropped at that poll. The stop is checked before `job` on every
/// poll, so a job stopped before it started never runs. While the job holds
/// its [`CommitFence`] the stop waits, and it ends the job at the first poll
/// after the fence is let go.
pub(crate) async fn fenced<S, Fut>(work: Fenced, stop: S, job: Fut) -> Option<Fut::Output>
where
    S: Future,
    Fut: Future,
{
    let fence = Fence {
        commits: Arc::default(),
        work,
    };
    let mut job = pin!(job);
    let mut stop = pin!(stop);
    let mut stopped = false;
    let committing = || fence.commits.load(Ordering::Acquire) > 0;
    poll_fn(|cx| {
        stopped = stopped || stop.as_mut().poll(cx).is_ready();
        if stopped && !committing() {
            return Poll::Ready(None);
        }
        let polled = {
            let _polling = Polling::enter(&fence);
            job.as_mut().poll(cx)
        };
        match polled {
            Poll::Ready(output) => Poll::Ready(Some(output)),
            Poll::Pending if stopped && !committing() => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    })
    .await
}

/// Tasks that end together when [`stop`](StopGroup::stop) is called.
/// Clones share the group.
#[derive(Clone, Default)]
pub struct StopGroup {
    shared: Arc<Shared>,
}

#[derive(Default)]
struct Shared {
    stop: Event,
    live: AtomicUsize,
    idle: Notify,
}

impl StopGroup {
    /// A group nothing has joined yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// A member of the group, live from now until it is dropped. Take it
    /// before the task is submitted, so a task still queued counts as live.
    pub fn member(&self) -> Member {
        self.shared.live.fetch_add(1, Ordering::AcqRel);
        Member {
            shared: Arc::clone(&self.shared),
        }
    }

    /// Stops every member's task at its next poll; a member's task that
    /// starts later runs nothing.
    pub fn stop(&self) {
        self.shared.stop.set();
    }

    /// Whether [`stop`](Self::stop) was called.
    pub fn is_stopped(&self) -> bool {
        self.shared.stop.is_set()
    }

    /// Completes once no member is live.
    pub async fn stopped(&self) {
        loop {
            let idle = self.shared.idle.notified();
            if self.shared.live.load(Ordering::Acquire) == 0 {
                return;
            }
            idle.await;
        }
    }
}

/// One task's place in a [`StopGroup`]; it leaves the group when dropped,
/// run or not.
pub struct Member {
    shared: Arc<Shared>,
}

impl Member {
    /// Runs `job` until it ends, or until the group stops: `None` then, and
    /// `job` is dropped at that poll. The stop is checked before `job` on
    /// every poll, so a job the group stopped before it started never runs.
    /// While the job holds a [`CommitFence`] the stop waits, and it ends
    /// the job at the first poll after the fence is let go.
    pub async fn run<Fut>(self, job: Fut) -> Option<Fut::Output>
    where
        Fut: Future,
    {
        fenced(Fenced::Member, self.shared.stop.wait(), job).await
    }
}

/// Marks this thread as polling stoppable work, until dropped.
struct Polling(Option<Fence>);

impl Polling {
    fn enter(fence: &Fence) -> Self {
        Self(POLLING.with(|slot| slot.replace(Some(fence.clone()))))
    }
}

impl Drop for Polling {
    fn drop(&mut self) {
        let outer = self.0.take();
        POLLING.with(|slot| *slot.borrow_mut() = outer);
    }
}

/// The stoppable work running here (a [`Member`]'s job or
/// [`Background`](crate::Background) work), as its storage commits see it.
/// Taken inside the work ([`current`](Self::current)); outside any it fences
/// nothing.
#[derive(Clone, Default)]
pub struct CommitFence(Option<Fence>);

impl CommitFence {
    /// The fence of the stoppable work this thread is polling, if any.
    pub fn current() -> Self {
        Self(POLLING.with(|slot| slot.borrow().clone()))
    }

    /// Which stoppable work runs here, if any: a hold delays its stop.
    pub fn fenced(&self) -> Option<Fenced> {
        self.0.as_ref().map(|fence| fence.work)
    }

    /// Held from just before a commit until its post-commit work ended: the
    /// work's stop does not end it meanwhile.
    pub fn hold(&self) -> CommitHold {
        let commits = self.0.as_ref().map(|fence| Arc::clone(&fence.commits));
        if let Some(commits) = &commits {
            commits.fetch_add(1, Ordering::AcqRel);
        }
        CommitHold(commits)
    }
}

/// One commit's hold on its member's [`CommitFence`]; let go when dropped.
pub struct CommitHold(Option<Arc<AtomicUsize>>);

impl Drop for CommitHold {
    fn drop(&mut self) {
        if let Some(commits) = &self.0 {
            commits.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

impl Drop for Member {
    fn drop(&mut self) {
        if self.shared.live.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.shared.idle.notify_waiters();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::task::{Context, Waker};

    fn poll<F>(future: std::pin::Pin<&mut F>) -> Poll<F::Output>
    where
        F: Future,
    {
        future.poll(&mut Context::from_waker(Waker::noop()))
    }

    #[test]
    fn a_stopped_member_ends_its_job_and_the_group_empties() {
        let group = StopGroup::new();
        let held = group.member();
        let queued = group.member();
        let dropped = Arc::new(());
        let witness = Arc::clone(&dropped);
        let mut running = pin!(held.run(async move {
            let _witness = witness;
            std::future::pending::<()>().await
        }));
        assert!(
            poll(running.as_mut()).is_pending(),
            "the job runs until stopped"
        );
        let mut emptied = pin!(group.stopped());
        assert!(poll(emptied.as_mut()).is_pending(), "two members are live");

        group.stop();
        assert_eq!(
            poll(running.as_mut()),
            Poll::Ready(None),
            "stopped at its next poll"
        );
        assert_eq!(Arc::strong_count(&dropped), 1, "the job was dropped there");
        let mut late = pin!(queued.run(async { 7 }));
        assert_eq!(
            poll(late.as_mut()),
            Poll::Ready(None),
            "a job that starts after the stop runs nothing"
        );
        assert!(
            poll(emptied.as_mut()).is_ready(),
            "each member left the group with its job"
        );
    }

    #[test]
    fn a_stop_waits_for_a_held_commit_fence_and_ends_the_job_once_it_is_let_go() {
        let group = StopGroup::new();
        let (release, finish) = (Event::new(), Event::new());
        let mut running = pin!(group.member().run(async {
            let held = CommitFence::current().hold();
            release.wait().await;
            drop(held);
            finish.wait().await;
        }));
        assert!(
            poll(running.as_mut()).is_pending(),
            "the job holds the fence"
        );

        group.stop();
        assert!(
            poll(running.as_mut()).is_pending(),
            "the stop waits while the fence is held"
        );
        release.set();
        assert_eq!(
            poll(running.as_mut()),
            Poll::Ready(None),
            "the poll that lets the fence go ends the job"
        );
        assert_eq!(
            CommitFence::current().fenced(),
            None,
            "outside a member's job nothing is fenced"
        );
    }
}
