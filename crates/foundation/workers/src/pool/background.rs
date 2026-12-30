//! Background work that runs until stopped: a periodic pass, a sweep, a
//! watcher.
//!
//! It is a daemon task of one worker, started from anywhere
//! ([`spawn_background`]): pool shutdown does not wait for it, and it is
//! dropped when its worker stops. [`Background::abort`] ends it at its next
//! poll, but never between a storage commit and that commit's post-commit
//! work: the work's [`CommitFence`](crate::CommitFence) holds the abort off
//! until that work ended. Awaiting the [`Background`] says when it ended.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Weak};
use std::task::{Context, Poll};

use regolith::sync::Event;

use super::detached::spawn;
use super::Pool;
use crate::{Completion, Error};

/// Running background work. Dropping the handle leaves it running;
/// [`abort`](Background::abort) stops it.
#[must_use = "background work runs until aborted; keep the handle to stop it"]
pub struct Background {
    // Only the launcher, then the daemon, keeps the abort signal alive.
    // A handle need not poll the launch result to observe the daemon's exit.
    stop: Weak<Event>,
    state: State,
}

enum State {
    /// The handle has not taken the launch result yet.
    Starting(Completion<crate::Result<Completion<()>>>),
    Running(Completion<()>),
    /// It never started, for this reason.
    Refused(Error),
    Ended,
}

/// Runs the future `make` builds in the background: on the calling worker
/// when called on one, else on `pool` (the process's default pool when
/// `None`), until
/// it ends, [`Background::abort`] is called, or its worker stops. When no
/// pool can take it (it shut down, or none can start on this target) that
/// is logged as an error, and awaiting the handle gives the reason.
///
/// ```no_run
/// # fn demo(pool: &workers::Pool) -> Result<(), workers::Error> {
/// let sweep = workers::spawn_background(Some(pool), "sweep", || async {
///     let _ = workers::every(std::time::Duration::from_secs(60), || async {
///         // one pass
///     })
///     .await;
/// });
/// sweep.abort();
/// # Ok(())
/// # }
/// ```
pub fn spawn_background<F, Fut>(pool: Option<&Pool>, name: &'static str, make: F) -> Background
where
    F: crate::TaskFactory<Future = Fut> + Send + 'static,
    Fut: Future<Output = ()> + 'static,
{
    let stopped = Arc::new(Event::new());
    let stop = Arc::downgrade(&stopped);
    let started = spawn(pool, name, move || async move {
        crate::worker::spawn_daemon_named(name, until(stopped, make()))
    });
    build_background(name, stop, started)
}

#[inline(never)]
fn build_background(
    name: &'static str,
    stop: Weak<Event>,
    started: crate::Result<Completion<crate::Result<Completion<()>>>>,
) -> Background {
    let state = match started {
        Ok(started) => State::Starting(started),
        Err(error) => {
            tracing::error!(task = name, %error, "background work did not start");
            State::Refused(error)
        }
    };
    Background { stop, state }
}

/// `job`, ended early once `stop` is set, though not while it holds its
/// commit fence.
async fn until<Fut>(stop: Arc<Event>, job: Fut)
where
    Fut: Future<Output = ()>,
{
    crate::stop_group::fenced(crate::Fenced::Background, stop.wait(), job).await;
}

impl Background {
    /// Stops the work at its next poll.
    pub fn abort(&self) {
        if let Some(stop) = self.stop.upgrade() {
            stop.set();
        }
    }

    /// Whether the work has ended, however it ended.
    /// Checking status does not poll the handle or consume its result.
    pub fn is_finished(&self) -> bool {
        match &self.state {
            State::Starting(started) => started.is_finished() && self.stop.strong_count() == 0,
            // The daemon can release its signal just before the worker sends
            // the result. Taking the launch result must not undo an observed exit.
            State::Running(done) => done.is_finished() || self.stop.strong_count() == 0,
            State::Refused(_) | State::Ended => true,
        }
    }
}

impl Future for Background {
    /// `Ok` once the work ended or was aborted; [`Error::ShutDown`] when its
    /// worker stopped first, or why it never started.
    type Output = crate::Result<()>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        loop {
            match &mut this.state {
                State::Starting(started) => match Pin::new(started).poll(cx) {
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready(Ok(Ok(running))) => this.state = State::Running(running),
                    Poll::Ready(Ok(Err(error)) | Err(error)) => {
                        this.state = State::Ended;
                        return Poll::Ready(Err(error));
                    }
                },
                State::Running(done) => {
                    let outcome = std::task::ready!(Pin::new(done).poll(cx));
                    this.state = State::Ended;
                    return Poll::Ready(outcome);
                }
                State::Refused(error) => {
                    let error = error.clone();
                    this.state = State::Ended;
                    return Poll::Ready(Err(error));
                }
                State::Ended => return Poll::Ready(Err(Error::Consumed)),
            }
        }
    }
}

impl std::fmt::Debug for Background {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Background")
            .field("finished", &self.is_finished())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[mantra_macros::req_test("defra.node_options.background_status")]
    fn taking_the_launch_result_does_not_hide_an_observed_exit() {
        let signal = Arc::new(Event::new());
        let (launch, started) = crate::completion::channel();
        let (send, done) = crate::completion::channel();
        let mut handle = build_background("exit", Arc::downgrade(&signal), Ok(started));
        launch.send(Ok(done));
        assert!(!handle.is_finished());

        // The worker sends the outcome after the daemon future returns.
        drop(signal);
        assert!(handle.is_finished());
        let mut cx = Context::from_waker(std::task::Waker::noop());
        assert_eq!(Pin::new(&mut handle).poll(&mut cx), Poll::Pending);
        assert!(handle.is_finished());
        send.send(());
        assert_eq!(Pin::new(&mut handle).poll(&mut cx), Poll::Ready(Ok(())));
    }
}
