//! A task's result, delivered once and awaitable from anywhere: a tokio task,
//! another worker, or a plain thread through [`block_on`]. Built on a
//! `regolith::sync::Event`, so waiting needs no runtime and holds no lock.

use std::cell::UnsafeCell;
use std::future::Future;
use std::mem::MaybeUninit;
use std::pin::Pin;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};

use regolith::sync::{Event, EventWait};

use crate::Error;

const EMPTY: u8 = 0;
const WRITING: u8 = 1;
const FULL: u8 = 2;
const TAKEN: u8 = 3;
/// The waiter gave up before a result came: a task that has not started
/// yet never runs, and a result that comes is dropped.
const CANCELLED: u8 = 4;

/// Lock-free state and wakeup event shared between a task and its waiter.
struct SlotHeader {
    event: Event,
    state: AtomicU8,
}

impl SlotHeader {
    fn new() -> Self {
        Self {
            event: Event::new(),
            state: AtomicU8::new(EMPTY),
        }
    }

    fn try_begin_write(&self) -> bool {
        self.state
            .compare_exchange(EMPTY, WRITING, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
    }

    fn finish_write(&self) {
        self.state.store(FULL, Ordering::Release);
        self.event.set();
    }

    /// Gives up on the result unless it is in already.
    fn cancel(&self) {
        let _ = self
            .state
            .compare_exchange(EMPTY, CANCELLED, Ordering::AcqRel, Ordering::Relaxed);
    }

    fn try_begin_take(&self) -> bool {
        self.state
            .compare_exchange(FULL, TAKEN, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
    }

    fn is_finished(&self) -> bool {
        self.state.load(Ordering::Acquire) == FULL
    }

    fn is_cancelled(&self) -> bool {
        self.state.load(Ordering::Acquire) == CANCELLED
    }

    /// Waits until a result is ready to take (`Poll::Ready(true)`) or the slot
    /// was already taken or cancelled (`Poll::Ready(false)`).
    ///
    /// # Safety
    /// `self` must stay at a stable heap address for the lifetime of `wait`
    /// (the caller owns the `Arc<Shared<T>>` and drops `wait` before it).
    #[inline(never)]
    unsafe fn poll_wait(
        &self,
        wait: &mut Option<EventWait<'static>>,
        cx: &mut Context<'_>,
    ) -> Poll<bool> {
        if self.try_begin_take() {
            *wait = None;
            return Poll::Ready(true);
        }
        if matches!(self.state.load(Ordering::Acquire), TAKEN | CANCELLED) {
            *wait = None;
            return Poll::Ready(false);
        }
        let pending = wait.get_or_insert_with(|| {
            // SAFETY: upheld by caller (`self` lives inside `Shared`'s `Arc`
            // allocation, and `wait` is dropped before `shared`).
            let event: &'static Event = unsafe { &*std::ptr::from_ref(&self.event) };
            event.wait()
        });
        match Pin::new(pending).poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(()) => {
                *wait = None;
                Poll::Ready(self.try_begin_take())
            }
        }
    }

    /// Blocks a plain thread until a result is ready to take (`Ok(true)`), the
    /// slot was already consumed (`Ok(false)`), or the deadline passed / called
    /// on a worker. Reuses `wait` when the completion was already polled.
    ///
    /// # Safety
    /// `self` must stay at a stable heap address for as long as `wait` lives
    /// (the caller owns the `Arc<Shared<T>>` and drops `wait` before it).
    #[cfg(not(target_family = "wasm"))]
    #[inline(never)]
    unsafe fn wait_blocking(
        &self,
        wait: &mut Option<EventWait<'static>>,
        deadline: Option<std::time::Instant>,
    ) -> crate::Result<bool> {
        let mut step = HeaderStep {
            header: self,
            wait,
            ready: false,
        };
        park_loop(deadline, &mut step)?;
        Ok(step.ready)
    }
}

/// One poll step driven by [`park_loop`].
#[cfg(not(target_family = "wasm"))]
trait PollStep {
    fn poll_step(&mut self, cx: &mut Context<'_>) -> bool;
}

#[cfg(not(target_family = "wasm"))]
struct HeaderStep<'a> {
    header: &'a SlotHeader,
    wait: &'a mut Option<EventWait<'static>>,
    ready: bool,
}

#[cfg(not(target_family = "wasm"))]
impl PollStep for HeaderStep<'_> {
    fn poll_step(&mut self, cx: &mut Context<'_>) -> bool {
        // SAFETY: upheld by `SlotHeader::wait_blocking`'s caller (`header`
        // lives in `Arc<Shared<T>>`, and `wait` is dropped before `shared`).
        match unsafe { self.header.poll_wait(self.wait, cx) } {
            Poll::Ready(taken) => {
                self.ready = taken;
                true
            }
            Poll::Pending => false,
        }
    }
}

/// The slot a result is written into once and taken out of once.
pub(crate) struct Shared<T> {
    header: SlotHeader,
    value: UnsafeCell<MaybeUninit<crate::Result<T>>>,
}

// SAFETY: the value moves between threads (written by one, taken by
// another) but is never shared by reference: `header.state` hands it from the
// one writer to the one taker.
unsafe impl<T> Send for Shared<T> where T: Send {}
// SAFETY: as above.
unsafe impl<T> Sync for Shared<T> where T: Send {}

impl<T> Shared<T> {
    /// Stores the result unless one is stored already; `false` then.
    fn put(&self, value: crate::Result<T>) -> bool {
        if !self.header.try_begin_write() {
            return false;
        }
        // SAFETY: winning EMPTY -> WRITING makes this the only writer, and no
        // taker reads before FULL.
        unsafe { (*self.value.get()).write(value) };
        self.header.finish_write();
        true
    }

    /// Reads the stored result after the caller has won `FULL -> TAKEN`.
    ///
    /// # Safety
    /// Caller must have just won `header.try_begin_take()`.
    unsafe fn read_taken(&self) -> crate::Result<T> {
        unsafe { (*self.value.get()).assume_init_read() }
    }
}

impl<T> Drop for Shared<T> {
    fn drop(&mut self) {
        if *self.header.state.get_mut() == FULL {
            // SAFETY: FULL means written and not taken.
            unsafe { self.value.get_mut().assume_init_drop() };
        }
    }
}

/// Fails a completion, whatever its type: how the worker reports a task
/// that panicked.
pub(crate) trait Fail {
    fn fail(&self, error: Error);
}

impl<T> Fail for Shared<T> {
    fn fail(&self, error: Error) {
        self.put(Err(error));
    }
}

/// The sending side, held by the task. Dropping it unsent fails the
/// completion with [`Error::ShutDown`]: the pool dropped the task.
pub(crate) struct Sender<T> {
    shared: Arc<Shared<T>>,
}

impl<T> Sender<T> {
    pub(crate) fn send(self, value: T) {
        self.shared.put(Ok(value));
    }

    pub(crate) fn shared(&self) -> Arc<Shared<T>> {
        self.shared.clone()
    }

    /// Whether the waiter gave up before the task started.
    pub(crate) fn is_cancelled(&self) -> bool {
        self.shared.header.is_cancelled()
    }

    /// The sender's slot, without the sender's drop. A task's future holds
    /// the slot and the task itself settles what the future never sent (its
    /// panic, or `ShutDown` when dropped unfinished), so a panic unwinding
    /// through the future cannot settle the slot before the panic is
    /// reported.
    pub(crate) fn into_slot(self) -> Slot<T> {
        let this = std::mem::ManuallyDrop::new(self);
        // SAFETY: `this` is never dropped, so its one Arc is moved out once.
        Slot(unsafe { std::ptr::read(&this.shared) })
    }
}

/// Where a task's future puts its output ([`Sender::into_slot`]).
pub(crate) struct Slot<T>(Arc<Shared<T>>);

impl<T> Slot<T> {
    pub(crate) fn send(self, value: T) {
        self.0.put(Ok(value));
    }
}

impl<T> Drop for Sender<T> {
    fn drop(&mut self) {
        self.shared.put(Err(Error::ShutDown));
    }
}

/// A new completion and the sender that fills it.
pub(crate) fn channel<T>() -> (Sender<T>, Completion<T>) {
    let shared = Arc::new(Shared {
        header: SlotHeader::new(),
        value: UnsafeCell::new(MaybeUninit::uninit()),
    });
    (
        Sender {
            shared: shared.clone(),
        },
        Completion { wait: None, shared },
    )
}

/// A task's result: `Ok` with its output, or why it has none (it panicked,
/// or the pool shut down first). Await it from any runtime or thread; a
/// plain thread can [`wait`](Completion::wait). Dropping it lets the task run
/// on, its result discarded.
#[must_use = "a completion does nothing unless awaited; drop it to detach the task"]
pub struct Completion<T> {
    // Declared before `shared`, so it is dropped first: it borrows the event
    // inside `shared`'s allocation.
    wait: Option<EventWait<'static>>,
    shared: Arc<Shared<T>>,
}

impl<T> Completion<T> {
    /// Whether the result is in.
    pub fn is_finished(&self) -> bool {
        self.shared.header.is_finished()
    }

    /// Waits for the result on a plain thread. Errors with
    /// [`Error::OnWorker`] on a worker, which would wait on itself.
    #[cfg(not(target_family = "wasm"))]
    pub fn wait(self) -> crate::Result<T> {
        self.wait_with_deadline(None)
    }

    /// [`wait`](Self::wait) for at most `timeout`; [`Error::TimedOut`] after
    /// it, and the task runs on. A timeout beyond the clock's range acts
    /// like [`wait`](Self::wait).
    #[cfg(not(target_family = "wasm"))]
    pub fn wait_timeout(self, timeout: std::time::Duration) -> crate::Result<T> {
        self.wait_with_deadline(std::time::Instant::now().checked_add(timeout))
    }

    #[cfg(not(target_family = "wasm"))]
    fn wait_with_deadline(mut self, deadline: Option<std::time::Instant>) -> crate::Result<T> {
        // SAFETY: `self.shared` is behind an `Arc` whose allocation does not
        // move and outlives `self.wait` (dropped first by field order).
        let taken = unsafe { self.shared.header.wait_blocking(&mut self.wait, deadline)? };
        if taken {
            // SAFETY: `wait_blocking` returned `Ok(true)` after winning `FULL -> TAKEN`.
            unsafe { self.shared.read_taken() }
        } else {
            Err(Error::Consumed)
        }
    }

    /// This completion awaited by a waiter that may give up: dropped before
    /// the result is in, a task that has not started never runs, and one
    /// already running runs to its end, its result discarded.
    pub fn cancel_on_drop(self) -> CancelOnDrop<T> {
        CancelOnDrop(self)
    }
}

/// A [`Completion`] whose task does not start once its waiter is gone
/// ([`Completion::cancel_on_drop`]).
#[must_use = "dropping it cancels a task that has not started"]
pub struct CancelOnDrop<T>(Completion<T>);

impl<T> Future for CancelOnDrop<T> {
    type Output = crate::Result<T>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.get_mut().0).poll(cx)
    }
}

impl<T> Drop for CancelOnDrop<T> {
    fn drop(&mut self) {
        self.0.shared.header.cancel();
    }
}

impl<T> Future for Completion<T> {
    type Output = crate::Result<T>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        // SAFETY: `this.shared` is behind an `Arc` whose allocation does not
        // move and outlives `this.wait` (dropped first by field order).
        match unsafe { this.shared.header.poll_wait(&mut this.wait, cx) } {
            Poll::Pending => Poll::Pending,
            Poll::Ready(true) => {
                // SAFETY: `poll_wait` won `FULL -> TAKEN` once after the write completed.
                Poll::Ready(unsafe { this.shared.read_taken() })
            }
            Poll::Ready(false) => Poll::Ready(Err(Error::Consumed)),
        }
    }
}

impl<T> std::fmt::Debug for Completion<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Completion")
            .field("finished", &self.is_finished())
            .finish()
    }
}

/// Runs `future` to completion on this plain thread, parking between polls.
/// Errors with [`Error::OnWorker`] on a worker thread, where the wait would
/// stop the very thread that has to make progress.
#[cfg(not(target_family = "wasm"))]
pub fn block_on<F>(future: F) -> crate::Result<F::Output>
where
    F: Future,
{
    park_on(future, None)
}

/// [`block_on`] for at most `timeout`; [`Error::TimedOut`] after it.
/// A timeout beyond the clock's range acts like [`block_on`].
#[cfg(not(target_family = "wasm"))]
pub fn block_on_timeout<F>(future: F, timeout: std::time::Duration) -> crate::Result<F::Output>
where
    F: Future,
{
    park_on(future, std::time::Instant::now().checked_add(timeout))
}

#[cfg(not(target_family = "wasm"))]
struct FutureStep<'fut, F>
where
    F: Future,
{
    future: Pin<&'fut mut F>,
    output: Option<F::Output>,
}

#[cfg(not(target_family = "wasm"))]
impl<F> PollStep for FutureStep<'_, F>
where
    F: Future,
{
    fn poll_step(&mut self, cx: &mut Context<'_>) -> bool {
        match self.future.as_mut().poll(cx) {
            Poll::Ready(value) => {
                self.output = Some(value);
                true
            }
            Poll::Pending => false,
        }
    }
}

#[cfg(not(target_family = "wasm"))]
fn park_on<F>(future: F, deadline: Option<std::time::Instant>) -> crate::Result<F::Output>
where
    F: Future,
{
    let mut step = FutureStep {
        future: std::pin::pin!(future),
        output: None,
    };
    park_loop(deadline, &mut step)?;
    Ok(step.output.expect("park_loop returns Ok only once ready"))
}

/// Non-generic thread-parking poll loop backing [`block_on`],
/// [`block_on_timeout`] and [`Completion::wait`].
///
/// A wake is remembered in the waker's own flag, not in the thread's park
/// token. Code run inside a poll may park this same thread for its own
/// reasons (regolith's commit path does, waiting on another thread's sync
/// round), and every `park` takes the token: a wake that landed during the
/// poll and was taken there would leave this loop parked for good after the
/// poll returned `Pending`.
#[cfg(not(target_family = "wasm"))]
#[inline(never)]
fn park_loop(deadline: Option<std::time::Instant>, step: &mut dyn PollStep) -> crate::Result<()> {
    if crate::worker::on_worker() {
        return Err(Error::OnWorker);
    }
    let wake = Arc::new(Unpark {
        thread: std::thread::current(),
        woken: std::sync::atomic::AtomicBool::new(false),
    });
    let waker = std::task::Waker::from(Arc::clone(&wake));
    let mut cx = Context::from_waker(&waker);
    loop {
        if step.poll_step(&mut cx) {
            return Ok(());
        }
        // After every pending poll, so a future that wakes itself and stays
        // pending still ends at its deadline. The instant read here is carried
        // into the first sleep as well, so a pending poll reads the clock once.
        let mut now = None;
        if let Some(deadline) = deadline {
            let at = std::time::Instant::now();
            if at >= deadline {
                return Err(Error::TimedOut);
            }
            now = Some(at);
        }
        // The swap takes the wake it reads, and a wake that came during the
        // poll is still set here, so the loop polls once more instead of
        // parking. A park can return with no wake (a token left over from a
        // nested park, a spurious return), so the flag decides, not the park.
        while !wake.woken.swap(false, Ordering::AcqRel) {
            #[cfg(test)]
            before_park();
            match deadline {
                None => std::thread::park(),
                Some(deadline) => {
                    let at = now.take().unwrap_or_else(std::time::Instant::now);
                    if at >= deadline {
                        return Err(Error::TimedOut);
                    }
                    std::thread::park_timeout(deadline - at);
                }
            }
        }
    }
}

/// Callback a test installs to run after the wake flag is read empty and
/// before the thread parks, so it can place a wake in that window.
#[cfg(all(test, not(target_family = "wasm")))]
trait BeforeParkHook: FnMut() {}

#[cfg(all(test, not(target_family = "wasm")))]
impl<Callback> BeforeParkHook for Callback where Callback: FnMut() {}

// Test hook run after the wake flag is read empty and before the thread parks,
// so a test can place a wake in that window deterministically.
#[cfg(all(test, not(target_family = "wasm")))]
thread_local! {
    static BEFORE_PARK: std::cell::RefCell<Option<Box<dyn BeforeParkHook>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(all(test, not(target_family = "wasm")))]
fn before_park() {
    BEFORE_PARK.with(|hook| {
        if let Some(hook) = hook.borrow_mut().as_mut() {
            hook();
        }
    });
}

/// Wakes a thread parked in [`block_on`], and records that it was woken.
#[cfg(not(target_family = "wasm"))]
struct Unpark {
    thread: std::thread::Thread,
    /// Set by every wake, taken by the loop after each pending poll.
    woken: std::sync::atomic::AtomicBool,
}

#[cfg(not(target_family = "wasm"))]
impl std::task::Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.woken.store(true, Ordering::Release);
        self.thread.unpark();
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_result_sent_from_another_thread_reaches_a_blocked_waiter() {
        let (sender, completion) = channel();
        let sender_thread = std::thread::spawn(move || sender.send(7));
        assert_eq!(completion.wait(), Ok(7));
        sender_thread.join().unwrap();
    }

    #[test]
    fn a_dropped_sender_fails_with_shut_down_and_a_failure_wins_over_it() {
        let (sender, completion) = channel::<u8>();
        drop(sender);
        assert_eq!(completion.wait(), Err(Error::ShutDown));

        let (sender, completion) = channel::<u8>();
        sender.shared().fail(Error::Panicked {
            task: "t",
            message: "boom".into(),
        });
        drop(sender);
        assert!(matches!(completion.wait(), Err(Error::Panicked { .. })));
    }

    #[test]
    #[mantra_macros::req_test("defra.node_options.native_wait")]
    fn a_ready_future_returns_its_value_with_an_unrepresentable_deadline() {
        assert_eq!(
            block_on_timeout(std::future::ready(17), Duration::MAX),
            Ok(17)
        );
    }

    #[test]
    #[mantra_macros::req_test("defra.node_options.native_wait")]
    fn a_sent_completion_returns_its_value_with_an_unrepresentable_deadline() {
        let (sender, completion) = channel();
        sender.send(23);
        assert_eq!(completion.wait_timeout(Duration::MAX), Ok(23));
    }

    #[test]
    #[mantra_macros::req_test("defra.node_options.native_wait")]
    fn a_timed_wait_gives_up_and_a_second_poll_says_consumed() {
        let (sender, completion) = channel::<u8>();
        assert_eq!(
            completion.wait_timeout(Duration::from_millis(1)),
            Err(Error::TimedOut)
        );
        drop(sender);

        let (sender, mut completion) = channel::<u8>();
        sender.send(1);
        assert!(completion.is_finished());
        assert_eq!(block_on(&mut completion), Ok(Ok(1)));
        assert_eq!(block_on(&mut completion), Ok(Err(Error::Consumed)));
    }

    #[test]
    fn a_cancelled_completion_takes_no_result_and_a_taken_one_stays_taken() {
        let (sender, completion) = channel::<u8>();
        drop(completion.cancel_on_drop());
        assert!(sender.is_cancelled());
        sender.send(1);

        let (sender, completion) = channel::<u8>();
        sender.send(2);
        let shared = Arc::clone(&completion.shared);
        let mut waiting = completion.cancel_on_drop();
        assert_eq!(block_on(&mut waiting), Ok(Ok(2)));
        drop(waiting);
        assert_eq!(shared.header.state.load(Ordering::Acquire), TAKEN);
    }

    #[test]
    fn an_unsent_value_is_dropped_with_the_slot() {
        let marker = Arc::new(());
        let (sender, completion) = channel();
        sender.send(marker.clone());
        drop(completion);
        assert_eq!(Arc::strong_count(&marker), 1);
    }

    #[test]
    fn waiting_after_a_pending_poll_reuses_the_existing_waiter() {
        let (sender, mut completion) = channel::<u8>();
        let mut cx = Context::from_waker(std::task::Waker::noop());
        assert_eq!(Pin::new(&mut completion).poll(&mut cx), Poll::Pending);
        assert!(completion.wait.is_some());
        let sender_thread = std::thread::spawn(move || sender.send(9));
        assert_eq!(completion.wait(), Ok(9));
        sender_thread.join().unwrap();
    }

    /// Code inside a poll can park the polling thread for its own reasons
    /// (a commit waiting on another thread's sync round does). That park
    /// takes the thread's token, and the wake that came meanwhile with it:
    /// the loop must still poll again at once rather than wait for a second
    /// wake that never comes (and that only its deadline ends).
    #[test]
    fn a_wake_taken_by_a_park_inside_the_poll_still_repolls() {
        let mut polls = 0;
        let future = std::future::poll_fn(|cx| {
            polls += 1;
            if polls > 1 {
                return Poll::Ready(polls);
            }
            // The wake lands while this poll runs, from another thread.
            let waker = cx.waker().clone();
            std::thread::scope(|scope| {
                scope.spawn(move || waker.wake());
            });
            // The poll's own park takes the token that wake left.
            std::thread::park_timeout(Duration::from_millis(50));
            Poll::Pending
        });
        let started = std::time::Instant::now();
        assert_eq!(block_on_timeout(future, Duration::from_secs(4)), Ok(2));
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "the loop waited for its deadline: the wake was lost"
        );
    }

    /// Guards a hook installed with `before_park`.
    struct BeforePark;

    impl BeforePark {
        fn set<Callback>(hook: Callback) -> Self
        where
            Callback: BeforeParkHook + 'static,
        {
            BEFORE_PARK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
            Self
        }
    }

    impl Drop for BeforePark {
        fn drop(&mut self) {
            BEFORE_PARK.with(|slot| *slot.borrow_mut() = None);
        }
    }

    /// A park token left on the thread (for example by a nested park whose
    /// wake was already spent) is not a wake: the loop must still wait and
    /// must not poll again until the wake flag says so.
    #[test]
    fn a_stray_park_token_does_not_make_the_loop_poll_again() {
        // Clear any token, then leave one with no wake behind it.
        std::thread::park_timeout(Duration::ZERO);
        std::thread::current().unpark();
        let mut polls = 0;
        let future = std::future::poll_fn(|_| {
            polls += 1;
            Poll::<()>::Pending
        });
        assert_eq!(
            block_on_timeout(future, Duration::from_millis(50)),
            Err(Error::TimedOut)
        );
        assert_eq!(polls, 1, "the stray token was taken for a wake");
    }

    /// A wake that lands after the loop takes the flag empty and before the
    /// thread parks is kept by the waker's own flag, so the park returns at
    /// once and the loop polls again instead of sleeping to its deadline.
    #[test]
    fn a_wake_between_the_flag_swap_and_parking_is_not_lost() {
        std::thread::park_timeout(Duration::ZERO);
        let stored = std::rc::Rc::new(std::cell::RefCell::new(None::<std::task::Waker>));
        let hook_waker = std::rc::Rc::clone(&stored);
        let _hook = BeforePark::set(move || {
            if let Some(waker) = hook_waker.borrow_mut().take() {
                waker.wake_by_ref();
            }
        });
        let mut polls = 0;
        let future = std::future::poll_fn(|cx| {
            polls += 1;
            if polls > 1 {
                return Poll::Ready(polls);
            }
            *stored.borrow_mut() = Some(cx.waker().clone());
            Poll::Pending
        });
        let started = std::time::Instant::now();
        assert_eq!(
            block_on_timeout(future, Duration::from_secs(2)),
            Ok(2),
            "the wake in the swap-to-park window was lost"
        );
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "the loop waited for its deadline"
        );
    }

    /// A future that wakes itself and stays pending never sleeps, so the
    /// deadline is checked after the poll, not only before a sleep.
    #[test]
    #[mantra_macros::req_test("defra.node_options.native_wait")]
    fn a_future_that_wakes_itself_still_times_out() {
        let future = std::future::poll_fn(|cx| {
            cx.waker().wake_by_ref();
            Poll::<()>::Pending
        });
        assert_eq!(
            block_on_timeout(future, Duration::from_millis(100)),
            Err(Error::TimedOut)
        );
    }

    #[test]
    fn completions_cross_threads() {
        fn send_sync<T>()
        where
            T: Send + Sync,
        {
        }
        send_sync::<Completion<Vec<u8>>>();
    }
}
