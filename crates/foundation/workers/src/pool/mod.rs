//! The pool: its workers' threads, submission and admission, the blocking
//! pool, the stuck-poll monitor, the placement of every thread, and shutdown.
//!
//! [`Pool::start`] reads the topology, plans each worker's place on the
//! cores no other placed pool of the process holds, locks memory if asked,
//! starts one thread per worker (each pins itself, sets its memory policy
//! and priority, then builds its hook so what the hook allocates is
//! node-local), waits for all of them, and logs once what the OS granted.
//! [`Pool::driven`] is the same pool with one worker that the caller's thread
//! drives (wasm, single-core embedded).

mod background;
mod batch;
#[cfg(not(target_family = "wasm"))]
mod blocking;
#[cfg(all(test, not(target_family = "wasm")))]
mod datapath_tests;
mod deadline;
mod default;
mod detached;
mod driven;
mod env;
#[cfg(all(test, not(target_family = "wasm")))]
mod hook_tests;
mod monitor;
mod placer;
mod report;
#[cfg(all(test, not(target_family = "wasm")))]
mod rest_tests;
mod routing;
#[cfg(not(target_family = "wasm"))]
mod start;
#[cfg(all(test, not(target_family = "wasm")))]
mod tests;

use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use regolith::sync::Latch;

pub use background::{spawn_background, Background};
pub use deadline::{delay, delay_on, timeout, timeout_on, Delay};
pub use default::default_pool;
pub use detached::{run_on, spawn, spawn_detached};
pub use driven::Driver;
pub use env::PlacedEnv;
pub use monitor::{Monitor, MonitorDriver};
pub use placer::ThreadPlacement;
pub use report::{Report, TopologySummary, WorkerReport};
pub use routing::Target;

#[cfg(not(target_family = "wasm"))]
use blocking::Blocking;
use placer::Placer;

use crate::poll_watch::PollWatch;

use crate::clock::Clock;
use crate::completion::{Completion, Fail};
use crate::config::{Config, ThreadClass};
use crate::hook::{Hook, HookFactory};
use crate::topology::Topology;
use crate::worker::{Admitted, Job, Parker, Signal, Start, Tuning, WorkerShared, WorkerStats};
use crate::{Error, WorkerId};

/// Options for one submission.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Submit {
    /// The task's name in stuck and panic reports; the caller's source file
    /// when `None`.
    pub name: Option<&'static str>,
    /// The bytes the submission holds, charged against the worker's byte
    /// bound (a request body, say); the closure's own size when `None`.
    pub bytes: Option<usize>,
}

/// The pool's counters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stats {
    /// Each worker's counters and load.
    pub workers: Vec<WorkerStats>,
    /// Jobs sent to `spawn_blocking` so far.
    pub blocking_spawned: u64,
    /// Blocking jobs waiting for a thread now.
    pub blocking_queued: usize,
}

/// What every thread of the pool shares.
pub(crate) struct PoolShared {
    pub(crate) workers: Box<[Arc<WorkerShared>]>,
    /// Worker indices per node, by node id.
    nodes: Vec<(usize, Vec<usize>)>,
    all: Vec<usize>,
    /// The node of each CPU id, for preferring the caller's node.
    cpu_node: Vec<Option<usize>>,
    pub(crate) stuck_after: Duration,
    pub(crate) clock: Arc<dyn Clock>,
    placer: Arc<Placer>,
    closing: AtomicBool,
    stopped: Latch,
    /// Which workers are polling now, for the stuck-poll monitor.
    polling: Arc<PollWatch>,
    blocking_spawned: AtomicU64,
    #[cfg(not(target_family = "wasm"))]
    blocking: Option<Arc<Blocking>>,
}

impl PoolShared {
    /// The shared state of a pool with one worker per seat of `placer`'s
    /// plan, each woken through its parker.
    fn new(
        config: &Config,
        topology: &Topology,
        placer: Arc<Placer>,
        clock: Arc<dyn Clock>,
        parkers: Vec<Parker>,
    ) -> PoolShared {
        let seats = &placer.plan.seats;
        let polling = PollWatch::new(seats.len());
        let workers: Box<[Arc<WorkerShared>]> = seats
            .iter()
            .zip(parkers)
            .enumerate()
            .map(|(index, (seat, parker))| {
                let signal = Arc::new(Signal::new(parker));
                let id = WorkerId {
                    index,
                    node: seat.node,
                };
                Arc::new(WorkerShared::new(
                    id,
                    signal,
                    config.inbox_items,
                    config.inbox_bytes,
                    Arc::clone(&polling),
                ))
            })
            .collect();
        let mut nodes: Vec<(usize, Vec<usize>)> = Vec::new();
        for (index, seat) in seats.iter().enumerate() {
            match nodes.iter_mut().find(|(node, _)| *node == seat.node) {
                Some((_, list)) => list.push(index),
                None => nodes.push((seat.node, vec![index])),
            }
        }
        nodes.sort_by_key(|(node, _)| *node);
        let mut cpu_node = Vec::new();
        for (node, core) in topology.cores() {
            for cpu in core.cpus.iter() {
                if cpu_node.len() <= cpu {
                    cpu_node.resize(cpu + 1, None);
                }
                cpu_node[cpu] = Some(node.id);
            }
        }
        PoolShared {
            all: (0..workers.len()).collect(),
            stopped: Latch::new(workers.len()),
            workers,
            nodes,
            cpu_node,
            stuck_after: config.stuck_after,
            clock,
            placer,
            closing: AtomicBool::new(false),
            polling,
            blocking_spawned: AtomicU64::new(0),
            #[cfg(not(target_family = "wasm"))]
            blocking: None,
        }
    }

    /// Room for a job of `bytes` on a worker `target` allows, taken now
    /// without waiting; `None` when there is none.
    pub(crate) fn admit_now(
        &self,
        target: Target,
        bytes: usize,
    ) -> crate::Result<Option<crate::worker::Admitted>> {
        if self.closing.load(Ordering::Acquire) {
            return Err(Error::ShutDown);
        }
        let room = self
            .route(target)?
            .try_admit(bytes)
            .or_else(|| self.admit_anywhere(target, bytes));
        self.check_admission()?;
        Ok(room)
    }

    /// Shutdown closes the pool before telling workers to drain. In the
    /// other direction, finish registering a reservation (or interest in
    /// room) before deciding it is safe to hand it out (or go to sleep).
    fn check_admission(&self) -> crate::Result<()> {
        std::sync::atomic::fence(Ordering::Acquire);
        if self.closing.load(Ordering::Acquire) {
            return Err(Error::ShutDown);
        }
        Ok(())
    }

    fn tuning(config: &Config, monitored: bool) -> Tuning {
        Tuning {
            inbox_batch: config.inbox_batch,
            run_batch: config.run_batch,
            io_budget: config.io_budget,
            idle_spin: config.idle_spin,
            stuck_after: config.stuck_after,
            monitored,
        }
    }

    /// Stops accepting work and tells every worker to finish and stop, and
    /// the blocking threads to run the jobs queued and stop.
    fn shutdown(&self) {
        if self.closing.swap(true, Ordering::AcqRel) {
            return;
        }
        self.polling.close();
        self.workers.iter().for_each(|worker| worker.shutdown());
        #[cfg(not(target_family = "wasm"))]
        if let Some(blocking) = &self.blocking {
            blocking.close();
        }
    }

    /// Completes once every worker and every blocking thread has stopped: a
    /// blocking job admitted before the stop has run and dropped what it
    /// held, so nothing it captured outlives the stop.
    async fn all_stopped(&self) {
        self.stopped.wait().await;
        #[cfg(not(target_family = "wasm"))]
        if let Some(blocking) = &self.blocking {
            blocking.stopped().await;
        }
    }

    fn abandon(&self) {
        self.workers.iter().for_each(|worker| worker.abandon());
    }
}

/// Builds a worker's hook on the calling thread; a factory that panics is
/// an error, not a dead thread.
fn build_hook(factory: Option<&HookFactory>, id: WorkerId) -> crate::Result<Option<Box<dyn Hook>>> {
    let Some(factory) = factory else {
        return Ok(None);
    };
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| factory(id)))
        .map(Some)
        .map_err(|payload| {
            let message = crate::worker::panic_message(payload.as_ref());
            Error::Spawn(format!("the hook factory panicked: {message}"))
        })
}

/// A handle to the pool, cheap to clone. When the last handle is dropped
/// without a shutdown, the workers are told to stop at once and what they
/// had not finished fails with [`Error::ShutDown`].
#[derive(Clone)]
pub struct Pool {
    handle: Arc<Handle>,
}

struct Handle {
    shared: Arc<PoolShared>,
    report: Report,
    shutdown_deadline: Duration,
    #[cfg(not(target_family = "wasm"))]
    threads: regolith::sync::ArrayQueue<std::thread::JoinHandle<()>>,
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.shared.shutdown();
        self.shared.abandon();
    }
}

impl Pool {
    fn from_parts(
        shared: Arc<PoolShared>,
        report: Report,
        config: &Config,
        #[cfg(not(target_family = "wasm"))] threads: Vec<std::thread::JoinHandle<()>>,
    ) -> Pool {
        report.log();
        #[cfg(not(target_family = "wasm"))]
        let threads = {
            let queue = regolith::sync::ArrayQueue::new(threads.len().max(1));
            threads.into_iter().for_each(|thread| {
                let _ = queue.push(thread);
            });
            queue
        };
        Pool {
            handle: Arc::new(Handle {
                shared,
                report,
                shutdown_deadline: config.shutdown_deadline,
                #[cfg(not(target_family = "wasm"))]
                threads,
            }),
        }
    }

    /// Whether the pool has begun to shut down: it takes no new work.
    pub fn is_closing(&self) -> bool {
        self.handle.shared.closing.load(Ordering::Acquire)
    }

    /// How many workers the pool runs.
    pub fn workers(&self) -> usize {
        self.handle.shared.workers.len()
    }

    /// The NUMA nodes that hold a worker, by id.
    pub fn nodes(&self) -> Vec<usize> {
        self.handle
            .shared
            .nodes
            .iter()
            .map(|(node, _)| *node)
            .collect()
    }

    /// What the pool asked the OS for at start and what it was granted.
    pub fn report(&self) -> &Report {
        &self.handle.report
    }

    /// The pool's counters now.
    pub fn stats(&self) -> Stats {
        let shared = &self.handle.shared;
        #[cfg(not(target_family = "wasm"))]
        let blocking_queued = shared
            .blocking
            .as_ref()
            .map_or(0, |blocking| blocking.queued());
        #[cfg(target_family = "wasm")]
        let blocking_queued = 0;
        Stats {
            workers: shared.workers.iter().map(|worker| worker.stats()).collect(),
            blocking_spawned: shared.blocking_spawned.load(Ordering::Relaxed),
            blocking_queued,
        }
    }

    /// Non-generic admission: take room now, or wait on the eligible workers.
    #[inline(never)]
    pub(crate) async fn admit(&self, target: Target, bytes: usize) -> crate::Result<Admitted> {
        let shared = &self.handle.shared;
        match shared.admit_now(target, bytes)? {
            Some(admitted) => Ok(admitted),
            None => shared.wait_for_room(target, bytes).await,
        }
    }

    /// Non-generic non-waiting admission.
    #[inline(never)]
    pub(crate) fn try_admit(&self, target: Target, bytes: usize) -> crate::Result<Admitted> {
        self.handle
            .shared
            .admit_now(target, bytes)?
            .ok_or(Error::Full)
    }

    /// Non-generic blocking admission for callers off any worker that cannot
    /// await.
    #[inline(never)]
    pub(crate) fn admit_blocking(&self, target: Target, bytes: usize) -> crate::Result<Admitted> {
        if let Some(admitted) = self.handle.shared.admit_now(target, bytes)? {
            return Ok(admitted);
        }
        #[cfg(not(target_family = "wasm"))]
        {
            crate::completion::block_on(self.admit(target, bytes))?
        }
        #[cfg(target_family = "wasm")]
        {
            Err(Error::Full)
        }
    }

    /// Assembles a [`Job`] from its already-erased parts without handing it
    /// to the worker yet.
    #[inline(never)]
    pub(crate) fn build_job(
        target: Target,
        name: &'static str,
        admitted: Admitted,
        start: Start,
        fail: Arc<dyn Fail + Send + Sync>,
    ) -> Job {
        let key = match target {
            Target::Key(key) => Some(key),
            _ => None,
        };
        Job::from_parts(
            start,
            fail,
            name,
            key,
            matches!(target, Target::Worker(_)),
            admitted,
        )
    }

    /// Hands an already-erased job to the worker its admission belongs to.
    #[inline(never)]
    pub(crate) fn push_job(
        target: Target,
        name: &'static str,
        admitted: Admitted,
        start: Start,
        fail: Arc<dyn Fail + Send + Sync>,
    ) {
        let worker = admitted.worker().clone();
        let job = Self::build_job(target, name, admitted, start, fail);
        worker.push(job);
    }

    /// Runs the future `make` builds on the worker `target` names, and
    /// returns its completion once the worker admitted it. `make` crosses to
    /// the worker; the future it builds there never moves, so it need not be
    /// `Send`. Waits while the worker is full; never queues past its bounds.
    ///
    /// ```no_run
    /// # async fn demo(pool: workers::Pool) -> Result<(), workers::Error> {
    /// let doc_hash = 42;
    /// let done = pool
    ///     .submit(workers::Target::Key(doc_hash), move || async move { doc_hash * 2 })
    ///     .await?;
    /// assert_eq!(done.await?, 84);
    /// # Ok(())
    /// # }
    /// ```
    #[track_caller]
    pub fn submit<F, Fut>(
        &self,
        target: Target,
        make: F,
    ) -> impl Future<Output = crate::Result<Completion<Fut::Output>>> + Send + '_
    where
        F: crate::TaskFactory<Future = Fut> + Send + 'static,
        Fut: Future + 'static,
        Fut::Output: Send + 'static,
    {
        let caller = std::panic::Location::caller().file();
        self.submit_with(
            target,
            Submit {
                name: Some(caller),
                bytes: None,
            },
            make,
        )
    }

    /// [`submit`](Self::submit) with a name and a byte count.
    #[track_caller]
    pub fn submit_with<F, Fut>(
        &self,
        target: Target,
        options: Submit,
        make: F,
    ) -> impl Future<Output = crate::Result<Completion<Fut::Output>>> + Send + '_
    where
        F: crate::TaskFactory<Future = Fut> + Send + 'static,
        Fut: Future + 'static,
        Fut::Output: Send + 'static,
    {
        let caller = std::panic::Location::caller().file();
        let name = options.name.unwrap_or(caller);
        async move {
            let bytes = options.bytes.unwrap_or(std::mem::size_of::<F>());
            let admitted = self.admit(target, bytes).await?;
            let (start, fail, completion) = Job::prepare(make);
            Self::push_job(target, name, admitted, start, fail);
            Ok(completion)
        }
    }

    /// [`submit_with`](Self::submit_with) that never waits, for a caller that
    /// cannot (a destructor, a synchronous API): [`Error::Full`] when no worker
    /// `target` allows has room now.
    #[track_caller]
    pub fn try_submit_with<F, Fut>(
        &self,
        target: Target,
        options: Submit,
        make: F,
    ) -> crate::Result<Completion<Fut::Output>>
    where
        F: crate::TaskFactory<Future = Fut> + Send + 'static,
        Fut: Future + 'static,
        Fut::Output: Send + 'static,
    {
        let caller = std::panic::Location::caller().file();
        let name = options.name.unwrap_or(caller);
        let bytes = options.bytes.unwrap_or(std::mem::size_of::<F>());
        let admitted = self.try_admit(target, bytes)?;
        let (start, fail, completion) = Job::prepare(make);
        Self::push_job(target, name, admitted, start, fail);
        Ok(completion)
    }

    /// Submits from a plain thread and waits for the result: for the C FFI, a
    /// CLI's main, a test. Errors with [`Error::OnWorker`] on a worker.
    #[cfg(not(target_family = "wasm"))]
    #[track_caller]
    pub fn submit_and_wait<F, Fut>(&self, target: Target, make: F) -> crate::Result<Fut::Output>
    where
        F: crate::TaskFactory<Future = Fut> + Send + 'static,
        Fut: Future + 'static,
        Fut::Output: Send + 'static,
    {
        if crate::worker::on_worker() {
            return Err(Error::OnWorker);
        }
        let name = std::panic::Location::caller().file();
        let admitted = self.admit_blocking(target, std::mem::size_of::<F>())?;
        let (start, fail, completion) = Job::prepare(make);
        Self::push_job(target, name, admitted, start, fail);
        completion.wait()
    }

    /// Runs code that has to block on one of the blocking pool's
    /// lowest-priority threads, off the workers. Waits while its queue is
    /// full. A pool with no threads (wasm) runs it on its worker. Counted in
    /// [`Stats::blocking_spawned`].
    #[track_caller]
    pub fn spawn_blocking<F, T>(
        &self,
        f: F,
    ) -> impl Future<Output = crate::Result<Completion<T>>> + Send + '_
    where
        F: crate::ValueFactory<T> + Send + 'static,
        T: Send + 'static,
    {
        let name = std::panic::Location::caller().file();
        async move {
            let shared = &self.handle.shared;
            shared.blocking_spawned.fetch_add(1, Ordering::Relaxed);
            #[cfg(not(target_family = "wasm"))]
            if let Some(blocking) = &shared.blocking {
                return blocking.spawn(name, f).await;
            }
            self.submit_with(
                Target::Worker(0),
                Submit {
                    name: Some(name),
                    bytes: None,
                },
                move || async move { f() },
            )
            .await
        }
    }

    /// Places the calling thread, one the pool did not start (a network
    /// thread, a periodic-job thread), as a thread of `class`: on one node's
    /// spare CPUs, in turn, at the class's priority.
    pub fn place_current_thread(&self, class: ThreadClass) -> ThreadPlacement {
        self.handle.shared.placer.place(class)
    }

    /// `inner`, with the threads regolith starts through it (compaction, log
    /// writeback) placed as [`ThreadClass::Compaction`] threads.
    pub fn env(&self, inner: Arc<dyn regolith::Env>) -> Arc<dyn regolith::Env> {
        Arc::new(PlacedEnv::new(inner, self.handle.shared.placer.clone()))
    }

    /// Stops accepting work and tells every worker to finish what it admitted
    /// and stop, and the blocking threads to run the jobs queued and stop.
    /// Returns at once: await [`stopped`](Self::stopped) with a deadline, or
    /// call [`shutdown_blocking`](Self::shutdown_blocking).
    pub fn shutdown(&self) {
        self.handle.shared.shutdown();
    }

    /// Completes once every worker and every blocking thread has stopped.
    pub fn stopped(&self) -> impl Future<Output = ()> + '_ {
        self.handle.shared.all_stopped()
    }

    /// Tells every worker to stop now: what it has not finished fails with
    /// [`Error::ShutDown`]. A worker inside a poll stops when the poll returns.
    pub fn abandon(&self) {
        self.handle.shared.abandon();
    }

    /// [`shutdown`](Self::shutdown), then completes once every worker and
    /// every blocking thread has stopped or the configured deadline passed,
    /// from any executor. Past the deadline it abandons what is left on the
    /// workers and returns [`Error::TimedOut`]; a blocking job still running
    /// keeps its thread until it returns. Called on a worker it returns
    /// [`Error::OnWorker`] at once: a worker cannot wait for itself to stop.
    /// Called from a blocking job it waits out the whole deadline, since that
    /// job's own thread cannot stop until it returns.
    pub async fn stop(&self) -> crate::Result<()> {
        if crate::worker::on_worker() {
            return Err(Error::OnWorker);
        }
        self.shutdown();
        match self.wait_for_stop().await {
            Ok(()) => Ok(()),
            Err(error) => {
                self.abandon();
                Err(error)
            }
        }
    }

    /// Waits for `stopped` from a plain thread: a pool must never start
    /// another pool merely to bound its own shutdown.
    ///
    /// A caller that cannot start the waiting thread is no worker (checked
    /// before the stop ran), so it waits under the same deadline itself: a
    /// stop that gave up because no thread could be started would let a
    /// blocking job outlive the shutdown without the deadline passing.
    #[cfg(not(target_family = "wasm"))]
    async fn wait_for_stop(&self) -> Result<(), Error> {
        let (sender, completion) = crate::completion::channel();
        let shared = Arc::clone(&self.handle.shared);
        let deadline = self.handle.shutdown_deadline;
        let spawned = std::thread::Builder::new()
            .name("workers::stop-deadline".to_owned())
            .spawn(move || {
                sender.send(crate::completion::block_on_timeout(
                    shared.all_stopped(),
                    deadline,
                ));
            });
        if spawned.is_err() {
            return crate::completion::block_on_timeout(self.stopped(), deadline);
        }
        completion.await?
    }

    /// A browser has no thread to run the timer on, so it asks the default
    /// pool for one and returns `NotOnWorker` when none can answer.
    #[cfg(target_family = "wasm")]
    async fn wait_for_stop(&self) -> Result<(), Error> {
        crate::timeout(self.handle.shutdown_deadline, self.stopped()).await
    }

    /// [`shutdown`](Self::shutdown), then waits on a plain thread up to the
    /// configured deadline for every worker and every blocking thread to
    /// stop. Past it, abandons what is left and returns [`Error::TimedOut`];
    /// workers still inside a poll are left to stop when it returns, and a
    /// blocking job still running keeps its thread until it returns.
    #[cfg(not(target_family = "wasm"))]
    pub fn shutdown_blocking(&self) -> crate::Result<()> {
        self.shutdown();
        let result = match crate::completion::block_on_timeout(
            self.stopped(),
            self.handle.shutdown_deadline,
        ) {
            Ok(()) => Ok(()),
            Err(Error::TimedOut) => {
                self.abandon();
                Err(Error::TimedOut)
            }
            Err(other) => return Err(other),
        };
        self.join_finished();
        result
    }

    /// Joins every pool thread that has stopped.
    #[cfg(not(target_family = "wasm"))]
    fn join_finished(&self) {
        let threads = &self.handle.threads;
        let mut running = Vec::new();
        while let Some(thread) = threads.pop() {
            if thread.is_finished() {
                let _ = thread.join();
            } else {
                running.push(thread);
            }
        }
        running.into_iter().for_each(|thread| {
            let _ = threads.push(thread);
        });
        if let Some(blocking) = &self.handle.shared.blocking {
            blocking.join_finished();
        }
    }
}

impl std::fmt::Debug for Pool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pool")
            .field("workers", &self.workers())
            .finish_non_exhaustive()
    }
}
