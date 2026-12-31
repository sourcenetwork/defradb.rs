//! Callbacks a transaction runs when it ends, and the one registry that holds
//! them.
//!
//! A transaction ends once: it commits, or it ends without committing (its
//! commit fails, or it is discarded or dropped). What was registered with
//! [`Txn::on_commit`](super::Txn::on_commit) runs only after a commit, what
//! was registered with [`Txn::on_abort`](super::Txn::on_abort) only after any
//! other end; each callback runs once, and the other end's are dropped unrun.
//!
//! Ending without a commit is the default: a registry, or the abort callbacks
//! taken out of it ([`Aborted`]), that is dropped runs them. So they run on
//! every way out, an early return, a dropped future and a panic included,
//! with no code of its own on that way; only a commit takes them back
//! ([`Aborted::forget`]).
//!
//! After a commit, in this order: the hooks ([`OnCommit::OrderedAsync`]) are
//! awaited and the events ([`OnCommit::Ordered`]) handed to the stream that
//! sends every commit's events out in commit-receipt order; then the async
//! callbacks are awaited and the sync ones run. [`OnCommit::OrderedAndWait`]
//! adds its publication completion to those awaited callbacks. After any other
//! end each kind keeps its registration order. A failed commit awaits the async
//! callbacks and then runs the sync ones. A discard or a drop, whose caller
//! cannot await, only spawns the async ones first, so a sync one may run before
//! they finish.
//!
//! [`Txn::before_commit`](super::Txn::before_commit) registers work that runs
//! just before the commit is attempted, in registration order; an error from
//! one fails the commit and its abort callbacks run. A transaction that
//! registers none pays nothing for it: no allocation and no pass.
//!
//! Every callback type is one shape of [`CallOnce`], declared once for every
//! target: `Send` on native targets, not required to be in the
//! single-threaded browser ([`MaybeSend`]).

use std::collections::VecDeque;
use std::future::Future;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::sync::Arc;
use std::task::{Context, Poll};

use defra_core::thread_bounds::MaybeBoxFuture;
use regolith::sync::{Event, OnceCell, SegQueue};

use super::errors::{Error, Result};
use super::traits::MaybeSend;

/// A callback that runs once and returns `T`.
pub trait CallOnce<T>: FnOnce() -> T + MaybeSend + 'static {}

impl<F, T> CallOnce<T> for F where F: FnOnce() -> T + MaybeSend + 'static {}

/// A callback run once, synchronously.
pub type TxnCallback = Box<dyn CallOnce<()>>;

/// A callback awaited once.
pub type AsyncTxnCallback = Box<dyn CallOnce<MaybeBoxFuture<'static, ()>>>;

/// A hook awaited once its commit is durable, before that commit's events go
/// out. Its error is reported, never returned: the commit stands.
pub type CommitHook = Box<dyn CallOnce<MaybeBoxFuture<'static, std::result::Result<(), String>>>>;

/// Work run once just before the commit is attempted; an error fails the
/// commit.
pub type BeforeCommit = Box<dyn CallOnce<Result<()>>>;

/// What runs after a commit, and how.
pub enum OnCommit {
    /// Run once the commit is durable.
    Sync(TxnCallback),
    /// Awaited once the commit is durable.
    Async(AsyncTxnCallback),
    /// An event: sent out with every commit's events, in commit-receipt
    /// order.
    Ordered(TxnCallback),
    /// An ordered publication that must finish before commit returns, such as
    /// a schema cache needed by the caller's next request. Other commits do
    /// not wait for this callback unless they request the same guarantee.
    OrderedAndWait(TxnCallback),
    /// A hook: awaited before this commit's events go out, which holds back
    /// the events of every later commit until it finishes.
    OrderedAsync(CommitHook),
}

impl OnCommit {
    /// Whether it is ordered by the commit's receipt.
    fn is_ordered(&self) -> bool {
        matches!(
            self,
            Self::Ordered(_) | Self::OrderedAndWait(_) | Self::OrderedAsync(_)
        )
    }

    /// Whether a transaction that is `read_only` takes it: one never gets a
    /// commit receipt to order work by, so it refuses ordered work.
    pub fn admitted_by(&self, read_only: bool) -> Result<()> {
        if read_only && self.is_ordered() {
            return Err(Error::ReadOnlyTxn);
        }
        Ok(())
    }
}

/// What runs after a transaction ends without committing.
pub enum OnAbort {
    /// Run once the transaction has ended.
    Sync(TxnCallback),
    /// Awaited once a failed commit returns, or spawned after a discard or a
    /// drop.
    Async(AsyncTxnCallback),
}

/// The callbacks one transaction registered, in registration order. Dropped
/// before [`into_ends`](Self::into_ends) took them, it runs its abort
/// callbacks: its transaction ended without a commit.
///
/// The queue is what makes the registry `Sync` without a lock (an attempt
/// view holding it is shared by reference across awaits), and it is built on
/// the first registration, so a transaction that registers nothing allocates
/// nothing.
#[derive(Default)]
pub struct TxnCallbacks {
    read_only: bool,
    entries: Option<Box<SegQueue<Entry>>>,
    /// Whether any before-commit work was registered, so a commit with none
    /// skips that pass entirely.
    before: bool,
}

enum Entry {
    Before(BeforeCommit),
    Commit(OnCommit),
    Abort(OnAbort),
}

/// How many callbacks a registry held when a savepoint was set.
#[derive(Clone, Copy, Debug, Default)]
pub struct CallbackMark(usize);

impl TxnCallbacks {
    /// A registry for a transaction that is `read_only` or not. A read-only
    /// one refuses ordered work: it never gets a commit receipt to order it
    /// by.
    pub fn new(read_only: bool) -> Self {
        Self {
            read_only,
            entries: None,
            before: false,
        }
    }

    /// Register `callback` to run once just before the commit is attempted.
    pub fn before_commit(&mut self, callback: BeforeCommit) {
        self.before = true;
        self.push(Entry::Before(callback));
    }

    /// Run the before-commit work, in registration order, and keep every
    /// other callback in its place. The first error stops the pass and is
    /// returned; the commit must then fail. With nothing registered this
    /// returns at once.
    pub fn run_before_commit(&mut self) -> Result<()> {
        if !std::mem::take(&mut self.before) {
            return Ok(());
        }
        let Some(entries) = &self.entries else {
            return Ok(());
        };
        let mut rest = Vec::with_capacity(entries.len());
        let mut before = Vec::new();
        while let Some(entry) = entries.pop() {
            match entry {
                Entry::Before(callback) => before.push(callback),
                other => rest.push(other),
            }
        }
        for entry in rest {
            entries.push(entry);
        }
        before.into_iter().try_for_each(|callback| callback())
    }

    /// Register `callback` to run once if the transaction commits.
    pub fn on_commit(&mut self, callback: OnCommit) -> Result<()> {
        callback.admitted_by(self.read_only)?;
        self.push(Entry::Commit(callback));
        Ok(())
    }

    /// Register `callback` to run once if the transaction ends without
    /// committing.
    pub fn on_abort(&mut self, callback: OnAbort) {
        self.push(Entry::Abort(callback));
    }

    fn push(&mut self, entry: Entry) {
        self.entries.get_or_insert_with(Box::default).push(entry);
    }

    /// The callbacks registered so far, of every kind.
    pub fn len(&self) -> usize {
        self.entries.as_ref().map_or(0, |entries| entries.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Where the registry stands, for a savepoint to return to.
    pub fn mark(&self) -> CallbackMark {
        CallbackMark(self.len())
    }

    /// Drop the callbacks registered after `mark`.
    pub fn truncate(&mut self, mark: CallbackMark) {
        let Some(entries) = &self.entries else {
            return;
        };
        let mut kept = Vec::with_capacity(mark.0.min(entries.len()));
        while kept.len() < mark.0 {
            match entries.pop() {
                Some(entry) => kept.push(entry),
                None => break,
            }
        }
        while entries.pop().is_some() {}
        for entry in kept {
            entries.push(entry);
        }
    }

    /// Register what `other` holds after what this registry holds.
    pub fn append(&mut self, mut other: Self) {
        self.before |= other.before;
        let Some(other) = other.entries.take() else {
            return;
        };
        while let Some(entry) = other.pop() {
            self.push(entry);
        }
    }

    /// What runs after a commit, and what runs after any other end.
    ///
    /// The second half runs when it drops; a caller whose transaction
    /// committed says so with [`Aborted::forget`].
    pub fn into_ends(mut self) -> (Committed, Aborted) {
        let mut committed = Committed::default();
        let mut aborted = Aborted::default();
        let Some(entries) = self.entries.take() else {
            return (committed, aborted);
        };
        while let Some(entry) = entries.pop() {
            match entry {
                // Run by `run_before_commit` before any commit; one that is
                // still here belongs to a transaction that never committed.
                Entry::Before(_) => {}
                Entry::Commit(OnCommit::Sync(callback)) => committed.then.sync.push(callback),
                Entry::Commit(OnCommit::Async(callback)) => {
                    committed.then.asynchronous.push(callback)
                }
                Entry::Commit(OnCommit::Ordered(event)) => committed.events.push(event),
                Entry::Commit(OnCommit::OrderedAndWait(event)) => {
                    let signal = Arc::new(Event::new());
                    let done = PublicationDone(Arc::clone(&signal));
                    committed.events.push(Box::new(move || {
                        let _done = done;
                        event();
                    }));
                    committed.then.asynchronous.push(Box::new(move || {
                        Box::pin(async move { signal.wait().await })
                    }));
                }
                Entry::Commit(OnCommit::OrderedAsync(hook)) => committed.hooks.push(hook),
                Entry::Abort(OnAbort::Sync(callback)) => aborted.sync.push_back(callback),
                Entry::Abort(OnAbort::Async(callback)) => aborted.asynchronous.push_back(callback),
            }
        }
        (committed, aborted)
    }
}

impl Drop for TxnCallbacks {
    /// Nobody took the ends, so no commit was attempted: the transaction's
    /// work failed, its future was dropped, or handing it on was refused.
    fn drop(&mut self) {
        if self.entries.is_some() {
            let (_, aborted) = std::mem::take(self).into_ends();
            aborted.run_now();
        }
    }
}

/// A callback registered through a shared handle of a transaction, waiting
/// for the transaction's own registry.
pub enum Registration {
    BeforeCommit(BeforeCommit),
    Commit(OnCommit),
    Abort(OnAbort),
}

/// Where queued registrations land: a transaction's registry, or the
/// transaction itself.
pub trait CallbackSink {
    fn register(&mut self, registration: Registration) -> Result<()>;
}

/// A sink is anything with the three registrations a transaction has.
macro_rules! callback_sink {
    ($($sink:ty),+) => {$(
        impl CallbackSink for $sink {
            fn register(&mut self, registration: Registration) -> Result<()> {
                match registration {
                    Registration::BeforeCommit(callback) => self.before_commit(callback),
                    Registration::Commit(callback) => self.on_commit(callback)?,
                    Registration::Abort(callback) => self.on_abort(callback),
                }
                Ok(())
            }
        }
    )+};
}

callback_sink!(TxnCallbacks, Box<dyn super::Txn>);

/// Callbacks registered through `&self`, by the handles that share one
/// transaction (its namespace views, the request components it is lent
/// to), queued in registration order until the transaction's own registry
/// takes them. Registering never waits and takes no lock; the transaction
/// settles the queue before anything that depends on what is registered (a
/// savepoint, a registration of its own, its commit or its discard), so the
/// registration order holds across every handle.
#[derive(Default)]
pub struct QueuedCallbacks {
    read_only: bool,
    queue: OnceCell<Box<SegQueue<Registration>>>,
}

impl QueuedCallbacks {
    /// A queue for a transaction that is `read_only` or not; a read-only one
    /// refuses ordered work at once, as its registry would.
    pub fn new(read_only: bool) -> Self {
        Self {
            read_only,
            queue: OnceCell::new(),
        }
    }

    /// Register `callback` to run once if the transaction commits.
    pub fn on_commit(&self, callback: OnCommit) -> Result<()> {
        callback.admitted_by(self.read_only)?;
        self.push(Registration::Commit(callback));
        Ok(())
    }

    /// Register `callback` to run once if the transaction ends without
    /// committing.
    pub fn on_abort(&self, callback: OnAbort) {
        self.push(Registration::Abort(callback));
    }

    /// Register `callback` to run once just before the commit is attempted.
    pub fn before_commit(&self, callback: BeforeCommit) {
        self.push(Registration::BeforeCommit(callback));
    }

    fn push(&self, registration: Registration) {
        self.queue.get_or_init_racy(Box::default).push(registration);
    }

    /// Hands every queued registration to `sink`, in order.
    pub fn settle_into(&self, sink: &mut impl CallbackSink) -> Result<()> {
        let Some(queue) = self.queue.get() else {
            return Ok(());
        };
        while let Some(registration) = queue.pop() {
            sink.register(registration)?;
        }
        Ok(())
    }

    /// The registrations waiting.
    pub fn len(&self) -> usize {
        self.queue.get().map_or(0, |queue| queue.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// What runs after a commit, each kind in registration order.
#[derive(Default)]
pub struct Committed {
    /// Sent out in commit-receipt order.
    pub events: Vec<TxnCallback>,
    /// Awaited before the events go out.
    pub hooks: Vec<CommitHook>,
    /// Run once the hooks finished.
    pub then: Ended,
}

/// The commit callbacks that nothing orders: the async ones run before the
/// sync ones, each kind in registration order.
#[derive(Default)]
pub struct Ended {
    asynchronous: Vec<AsyncTxnCallback>,
    sync: Vec<TxnCallback>,
}

impl Ended {
    /// Await the async callbacks, then run the sync ones. A panic in one
    /// unwinds to the caller, and the callbacks after it do not run.
    pub async fn run(self) {
        for callback in self.asynchronous {
            callback().await;
        }
        for callback in self.sync {
            callback();
        }
    }
}

/// The abort callbacks of a transaction that has not committed, each kind in
/// registration order. A [`run`](Self::run) awaited to its end runs the async
/// ones before the sync ones. A drop or a discard only spawns the async ones
/// first, so a sync one may run before they finish.
///
/// Dropping it runs whatever has not run yet, each callback once; only
/// [`forget`](Self::forget), for a transaction that committed, does not.
#[derive(Default)]
#[must_use = "dropping it runs the abort callbacks; a commit forgets them"]
pub struct Aborted {
    /// The async callback [`run`](Self::run) is awaiting. A drop while it is
    /// pending spawns the rest of it.
    running: Option<MaybeBoxFuture<'static, ()>>,
    asynchronous: VecDeque<AsyncTxnCallback>,
    sync: VecDeque<TxnCallback>,
}

impl Aborted {
    pub fn is_empty(&self) -> bool {
        self.running.is_none() && self.asynchronous.is_empty() && self.sync.is_empty()
    }

    /// Await the async callbacks, then run the sync ones. Dropped on the
    /// way, it leaves what is left to run as [`run_now`](Self::run_now) does.
    /// A panic in one unwinds to the caller once the others ran or were
    /// spawned.
    pub async fn run(mut self) {
        while let Some(callback) = self.asynchronous.pop_front() {
            self.running = Some(callback());
            std::future::poll_fn(|context| self.poll_running(context)).await;
        }
        self.run_now();
    }

    /// Polls the async callback being awaited, held outside `self` meanwhile:
    /// one that panics is gone, never polled again.
    fn poll_running(&mut self, context: &mut Context<'_>) -> Poll<()> {
        let Some(mut running) = self.running.take() else {
            return Poll::Ready(());
        };
        let polled = running.as_mut().poll(context);
        if polled.is_pending() {
            self.running = Some(running);
        }
        polled
    }

    /// For an end whose caller cannot await, a discard or a drop: the async
    /// callbacks are spawned, one task running them in order, then the sync
    /// ones run, possibly before the spawned ones finish.
    pub fn run_now(self) {
        drop(self);
    }

    /// The transaction committed: none of them runs.
    pub fn forget(mut self) {
        self.running = None;
        self.asynchronous.clear();
        self.sync.clear();
    }

    /// Registers them with `txn` instead, after what it holds: the
    /// transaction that learns the outcome runs them.
    pub fn hand_to(mut self, txn: &mut dyn super::Txn) {
        for callback in std::mem::take(&mut self.asynchronous) {
            txn.on_abort(OnAbort::Async(callback));
        }
        for callback in std::mem::take(&mut self.sync) {
            txn.on_abort(OnAbort::Sync(callback));
        }
    }
}

impl Drop for Aborted {
    /// A thread may be unwinding here, where a panic that left this would
    /// abort the process: each callback's panic is caught, so every callback
    /// runs, and the first sync one goes on to the caller only when nothing
    /// else is unwinding. An async one's is only logged: its task has no
    /// caller.
    fn drop(&mut self) {
        let running = self.running.take();
        let waiting = std::mem::take(&mut self.asynchronous);
        if running.is_some() || !waiting.is_empty() {
            spawn_detached(async move {
                if let Some(running) = running {
                    run_caught(running).await;
                }
                for callback in waiting {
                    run_caught(async move { callback().await }).await;
                }
            });
        }
        let mut panicked = None;
        while let Some(callback) = self.sync.pop_front() {
            if let Err(panic) = catch_unwind(AssertUnwindSafe(callback)) {
                tracing::error!("an abort callback panicked");
                panicked.get_or_insert(panic);
            }
        }
        if let Some(panic) = panicked.filter(|_| !std::thread::panicking()) {
            resume_unwind(panic);
        }
    }
}

/// Awaits one abort callback of the detached task, logging a panic in it so
/// the callbacks behind it still run.
async fn run_caught<F>(callback: F)
where
    F: Future<Output = ()>,
{
    #[cfg(not(target_arch = "wasm32"))]
    {
        let caught = futures::FutureExt::catch_unwind(AssertUnwindSafe(callback)).await;
        if caught.is_err() {
            tracing::error!("an abort callback panicked");
        }
    }
    // A browser build aborts on a panic, so there is nothing to catch.
    #[cfg(target_arch = "wasm32")]
    callback.await;
}

/// Runs `work` as one detached task: on the worker that ended the
/// transaction, or, off the pool, on the process's default pool.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn spawn_detached<F>(work: F)
where
    F: Future<Output = ()> + Send + 'static,
{
    if let Err(error) = workers::spawn_detached(None, "storage::abort_callbacks", move || work) {
        tracing::error!(
            %error,
            "async abort callbacks did not run: no worker pool could take them"
        );
    }
}

/// Runs `work`, which need not be `Send`, as one detached task on the page's
/// thread: on its worker, or, while no client has started one, on the
/// browser's event loop.
#[cfg(target_arch = "wasm32")]
pub(crate) fn spawn_detached<F>(work: F)
where
    F: Future<Output = ()> + 'static,
{
    if !workers::on_worker() {
        drop(n0_future::task::spawn(work));
    } else if let Err(error) = workers::spawn_local(work) {
        tracing::error!(%error, "async abort callbacks did not run: the worker refused them");
    }
}

/// Helper function to create a simple sync callback from a closure.
///
/// # Example
///
/// ```ignore
/// txn.on_commit(OnCommit::Sync(make_callback(|| println!("Success!"))))?;
/// ```
pub fn make_callback<F>(f: F) -> TxnCallback
where
    F: CallOnce<()>,
{
    Box::new(f)
}

/// Helper function to create an async callback from a closure.
///
/// # Example
///
/// ```ignore
/// txn.on_commit(OnCommit::Async(make_async_callback(|| async {
///     println!("Async success!");
/// })))?;
/// ```
pub fn make_async_callback<F, Fut>(f: F) -> AsyncTxnCallback
where
    F: CallOnce<Fut>,
    Fut: Future<Output = ()> + MaybeSend + 'static,
{
    Box::new(move || Box::pin(f()))
}

/// An event panic must release its caller too; the dispatcher reports it.
struct PublicationDone(Arc<Event>);

impl Drop for PublicationDone {
    fn drop(&mut self) {
        self.0.set();
    }
}

#[cfg(test)]
mod tests;
