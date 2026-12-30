//! Deadlines a `Send` future can carry: a delay is a timer task on a
//! worker's deadline queue, awaited through its [`Completion`], so the
//! awaiting future holds nothing tied to one thread.
//!
//! On a worker the timer is a task of that worker, so it fires on the core
//! that waits for it. Off-worker, [`delay_on`] uses its supplied pool or the
//! process default ([`default_pool`](crate::default_pool)). A timer whose
//! waiter is gone ends at once, so a deadline that was met holds no task
//! until it would have fired.
//!
//! Off a worker a timer takes a place like any job. [`timeout_on`] takes that
//! place before it first polls its future, so work the future submits can never
//! leave its own deadline without one, and sets the timer there only once the
//! future has to wait. Modelled by `proofs/tla/DeadlineRoom.tla`.

use std::future::{poll_fn, Future};
use std::pin::{pin, Pin};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use regolith::sync::Event;

use super::{default_pool, Pool, Target};
use crate::worker::{micros, Admitted, Job};
use crate::{Completion, Error};

/// Completes once `duration` has passed on the default pool's clock. The
/// [`Delay`] is `Send`, so a future that must be `Send` can await it.
pub fn delay(duration: Duration) -> crate::Result<Delay> {
    delay_on(None, duration)
}

/// A delay whose off-worker timer runs on `pool`; without one it uses the
/// process default. On a worker, the timer always stays on that worker.
/// `duration` counts from this call.
#[must_use = "a delay does nothing unless awaited"]
pub fn delay_on(pool: Option<&Pool>, duration: Duration) -> crate::Result<Delay> {
    Place::reserve(pool, duration)?.timer()
}

/// The name a timer's task carries in reports.
const NAME: &str = "workers::delay";

/// What a timer takes of a worker's byte budget.
const BYTES: usize = 64;

/// A timer that can be set without waiting. Dropped unset, it gives back what it
/// holds and has woken nobody.
struct Place {
    /// When the timer fires, on the clock of the worker that runs it.
    due: u64,
    /// The place it holds on a pool's worker; `None` for the calling worker's own.
    room: Option<Admitted>,
}

impl Place {
    /// A place for a timer that fires `duration` from now. Off a worker it waits
    /// for one, holding up the calling thread, while every worker is full.
    fn reserve(pool: Option<&Pool>, duration: Duration) -> crate::Result<Self> {
        let after = |now: u64| now.saturating_add(micros(duration));
        if crate::worker::on_worker() {
            let due = after(crate::worker::now()?);
            return Ok(Self { due, room: None });
        }
        let default;
        let pool = match pool {
            Some(pool) => pool,
            None => {
                default = default_pool()?;
                &default
            }
        };
        let due = after(pool.handle.shared.clock.now_micros());
        let room = pool.admit_blocking(Target::LeastLoaded, BYTES)?;
        Ok(Self {
            due,
            room: Some(room),
        })
    }

    /// Sets the timer.
    fn timer(self) -> crate::Result<Delay> {
        let Self { due, room } = self;
        let dropped = Arc::new(Event::new());
        let waiter_gone = Arc::clone(&dropped);
        let tick = move || async move {
            let Ok(sleep) = crate::worker::sleep_until(due) else {
                return;
            };
            let mut sleep = pin!(sleep);
            let mut gone = pin!(waiter_gone.wait());
            poll_fn(|cx| {
                if sleep.as_mut().poll(cx).is_ready() || gone.as_mut().poll(cx).is_ready() {
                    Poll::Ready(())
                } else {
                    Poll::Pending
                }
            })
            .await;
        };
        let fired = match room {
            // A timer has no work to finish: shutdown does not wait for one whose
            // waiter already moved on.
            None => crate::worker::spawn_daemon_named(NAME, tick())?,
            Some(admitted) => {
                let (start, fail, completion) = Job::prepare(tick);
                Pool::push_job(Target::LeastLoaded, NAME, admitted, start, fail);
                completion
            }
        };
        Ok(Delay { fired, dropped })
    }
}

/// The timer [`delay`] sets: completes when it fires, and ends it when
/// dropped first.
#[must_use = "a delay does nothing unless awaited"]
pub struct Delay {
    fired: Completion<()>,
    dropped: Arc<Event>,
}

impl Future for Delay {
    type Output = crate::Result<()>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.get_mut().fired).poll(cx)
    }
}

impl Drop for Delay {
    fn drop(&mut self) {
        self.dropped.set();
    }
}

/// `future`'s output, or [`Error::TimedOut`] once `limit` passes first; the
/// future is dropped then.
///
/// ```no_run
/// # async fn demo() -> Result<(), workers::Error> {
/// let answer = workers::timeout(std::time::Duration::from_secs(1), async { 42 }).await?;
/// assert_eq!(answer, 42);
/// # Ok(())
/// # }
/// ```
pub async fn timeout<F>(limit: Duration, future: F) -> crate::Result<F::Output>
where
    F: Future,
{
    timeout_on(None, limit, future).await
}

/// `future`'s output, or why its deadline ended it first. The off-worker
/// timer runs on `pool`; without one it uses the process default. `limit`
/// counts from the first poll, the future's own first poll included. A future
/// that is ready at that poll sets no timer, and is answered even when no pool
/// could run one. Off a worker the timer's place is taken before that poll,
/// which holds up the calling thread while every worker is full.
pub async fn timeout_on<F>(
    pool: Option<&Pool>,
    limit: Duration,
    future: F,
) -> crate::Result<F::Output>
where
    F: Future,
{
    let mut future = pin!(future);
    let mut place = Some(Place::reserve(pool, limit));
    let mut deadline = None;
    poll_fn(|cx| {
        if let Poll::Ready(output) = future.as_mut().poll(cx) {
            return Poll::Ready(Ok(output));
        }
        // Set once the future has to wait: off a worker the timer is a job that
        // wakes a worker, which a request that never waits should not pay for.
        if let Some(place) = place.take() {
            deadline = Some(place?.timer()?);
        }
        let Some(deadline) = &mut deadline else {
            return Poll::Pending;
        };
        match Pin::new(deadline).poll(cx) {
            Poll::Ready(Ok(())) => Poll::Ready(Err(Error::TimedOut)),
            // The timer's pool stopped before it fired: no deadline is left
            // to keep, and waiting on would hang, so the wait ends here.
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Pending => Poll::Pending,
        }
    })
    .await
}
