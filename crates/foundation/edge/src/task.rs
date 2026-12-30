//! Completions: the result of one piece of network work, with a deadline.

use std::future::Future;
use std::marker::PhantomData;
#[cfg(not(target_arch = "wasm32"))]
use std::panic::{RefUnwindSafe, UnwindSafe};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use crate::error::EdgeError;
use crate::platform::{ErasedValue, Instant, JoinHandle};
use crate::shared::Shared;
use crate::timer::Timer;

type OutputDowncast<T> = fn(ErasedValue) -> T;

fn downcast<T>(value: ErasedValue) -> T
where
    T: 'static,
{
    *value
        .downcast::<T>()
        .expect("erased task output matches its Task<T>")
}

/// Keeps `Task<T>` covariant in `T` and `Send` iff `T: Send` on native targets
/// without holding a `T` value.
#[cfg(not(target_arch = "wasm32"))]
struct OutputMarker<T>(PhantomData<T>);

// SAFETY: `OutputMarker<T>` is zero-sized and never stores or exposes a `T`;
// `&Task<T>` only touches atomic cancellation and completion state.
#[cfg(not(target_arch = "wasm32"))]
unsafe impl<T> Sync for OutputMarker<T> {}
#[cfg(not(target_arch = "wasm32"))]
impl<T> Unpin for OutputMarker<T> {}
#[cfg(not(target_arch = "wasm32"))]
impl<T> UnwindSafe for OutputMarker<T> {}
#[cfg(not(target_arch = "wasm32"))]
impl<T> RefUnwindSafe for OutputMarker<T> {}

#[cfg(target_arch = "wasm32")]
struct OutputMarker<T>(PhantomData<fn() -> T>);

/// The completion of one piece of network work.
///
/// Awaiting it gives the work's value, or why there is none: the work
/// panicked, was stopped, the runtime was shutting down when it was
/// submitted, or its deadline passed. The deadline runs from the moment the
/// work was submitted, [`EdgeConfig::deadline`](crate::EdgeConfig::deadline)
/// unless [`within`](Self::within) sets another; when it passes, the waiter
/// gets [`EdgeError::Deadline`] and async work is stopped. Blocking work
/// cannot be stopped once it started: it runs to its end and its value is
/// dropped.
///
/// It can be awaited from any thread and any executor. Dropping it leaves
/// the work running, as a detached task, until it ends or the runtime
/// stops.
pub struct Task<T> {
    running: Option<TypedRunning<T>>,
    _output: OutputMarker<T>,
}

struct TypedRunning<T> {
    inner: Running,
    take: OutputDowncast<T>,
}

struct Running {
    join: JoinHandle,
    shared: Arc<Shared>,
    /// Armed on the first poll: detached work never pays for a timer.
    timer: Option<Timer>,
    submitted: Instant,
    limit: Duration,
    aborted: AtomicBool,
}

impl Running {
    fn new(shared: &Arc<Shared>, join: JoinHandle) -> Self {
        Self {
            join,
            shared: Arc::clone(shared),
            timer: None,
            submitted: Instant::now(),
            limit: shared.deadline,
            aborted: AtomicBool::new(false),
        }
    }

    fn within(&mut self, limit: Duration) {
        self.limit = limit;
        self.timer = None;
    }

    fn abort(&self) {
        self.aborted.store(true, Ordering::Relaxed);
        self.join.abort();
    }

    fn is_finished(&self) -> bool {
        self.join.is_finished()
    }

    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<crate::Result<ErasedValue>> {
        if let Poll::Ready(joined) = Pin::new(&mut self.join).poll(cx) {
            let cut_off = matches!(joined, Err(EdgeError::Cancelled))
                && self.shared.is_stopped()
                && !self.aborted.load(Ordering::Relaxed);
            return Poll::Ready(if cut_off {
                Err(EdgeError::Closed)
            } else {
                joined.and_then(|outcome| outcome)
            });
        }
        if self.limit == Duration::MAX && !self.shared.is_stopped() {
            return Poll::Pending;
        }
        let (shared, submitted, limit) = (&self.shared, self.submitted, self.limit);
        let timer = self
            .timer
            .get_or_insert_with(|| Timer::after(shared, submitted, limit));
        timer.poll_limit(cx, limit).map(|error| {
            self.join.abort();
            Err(error)
        })
    }
}

impl<T> Task<T> {
    pub(crate) fn refused() -> Self {
        Self {
            running: None,
            _output: OutputMarker(PhantomData),
        }
    }

    pub(crate) fn running(shared: &Arc<Shared>, join: JoinHandle) -> Self
    where
        T: 'static,
    {
        Self {
            running: Some(TypedRunning {
                inner: Running::new(shared, join),
                take: downcast::<T>,
            }),
            _output: OutputMarker(PhantomData),
        }
    }

    /// Sets the deadline to `limit` after the work was submitted;
    /// `Duration::MAX` is none.
    pub fn within(mut self, limit: Duration) -> Self {
        if let Some(running) = &mut self.running {
            running.inner.within(limit);
        }
        self
    }

    /// Stops the work if it has not finished. Its waiter gets
    /// [`EdgeError::Cancelled`](crate::EdgeError::Cancelled).
    pub fn abort(&self) {
        if let Some(running) = &self.running {
            running.inner.abort();
        }
    }

    /// Whether the work has ended, however it ended.
    pub fn is_finished(&self) -> bool {
        self.running
            .as_ref()
            .is_none_or(|running| running.inner.is_finished())
    }
}

impl<T> Future for Task<T> {
    type Output = crate::Result<T>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let Some(running) = self.get_mut().running.as_mut() else {
            return Poll::Ready(Err(EdgeError::Closed));
        };
        running
            .inner
            .poll(cx)
            .map(|outcome| outcome.map(running.take))
    }
}

/// A long-running piece of network work: an accept loop, a subscription,
/// an event stream. It stops when the runtime or its scope stops
/// accepting, when [`stop`](Self::stop) is called, or when the handle is
/// dropped, unless it was [`detach`](Self::detach)ed.
pub struct Service {
    task: Option<Task<()>>,
}

impl Service {
    /// A service has no deadline: it runs until it is stopped.
    pub(crate) fn new(task: Task<()>) -> Self {
        Self {
            task: Some(task.within(Duration::MAX)),
        }
    }

    /// Stops the service.
    pub fn stop(&self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }

    /// Stops the service and completes once it has ended, so whatever it
    /// held has been let go of.
    pub async fn stopped(mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
            // Runtime shutdown closes task timers before an in-progress poll
            // necessarily returns. Only the native join confirms disposal.
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(running) = task.running {
                let _ = running.inner.join.await;
            }
            #[cfg(target_arch = "wasm32")]
            let _ = task.await;
        }
    }

    /// Whether the service is still running. A service the runtime refused
    /// because it was shutting down never runs.
    pub fn is_running(&self) -> bool {
        self.task.as_ref().is_some_and(|task| !task.is_finished())
    }

    /// Lets the service run until it ends or its runtime or scope stops
    /// accepting.
    pub fn detach(mut self) {
        self.task = None;
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(target_arch = "wasm32")]
const _: () = {
    const fn assert_wasm_task_traits<T>()
    where
        T: Send + Sync + Unpin,
    {
    }
    assert_wasm_task_traits::<Task<std::rc::Rc<()>>>();
};
