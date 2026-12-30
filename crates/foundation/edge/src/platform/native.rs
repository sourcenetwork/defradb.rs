//! The runtime natively: one nuclei runtime, built, held and dropped by an
//! owner thread of its own, so it is always dropped outside any async
//! context, whoever drops the `EdgeRuntime` and wherever.

use std::any::Any;
use std::future::Future;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::pin::{pin, Pin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::thread;

use futures_lite::FutureExt;
use nuclei::task::{AbortHandle, Join};
use nuclei::{Runtime, RuntimeHandle};
use regolith::sync::{Event, OnceCell};
use workers::topology::CpuSet;

pub(crate) use nuclei::time::{Instant, Sleep};

use crate::config::EdgeConfig;
use crate::contain::contain;
use crate::error::EdgeError;
use crate::gate::{Gate, Permit};
use crate::handle::{drain_gate, Drained};
use crate::shared::Shared;

pub(crate) type ErasedValue = Box<dyn Any + Send>;
pub(crate) type ErasedFuture = Pin<Box<dyn Future<Output = ErasedValue> + Send>>;
pub(crate) type ErasedBlocking = Box<dyn FnOnce() -> ErasedValue + Send>;

/// Where network work runs: the runtime's handle, and the CPUs its threads
/// are pinned to (empty when unpinned).
#[derive(Clone)]
pub(crate) struct Rt {
    handle: RuntimeHandle,
    pub(crate) cpus: CpuSet,
    /// The hold on those CPUs, kept while a handle can still place a thread
    /// on them.
    pub(crate) cores: Arc<workers::EdgeCores>,
    /// Only blocking callbacks that have actually started need stop grace.
    blocking: Arc<Gate>,
}

impl Rt {
    pub(crate) fn spawn(
        &self,
        shared: Arc<Shared>,
        permit: Permit,
        future: ErasedFuture,
    ) -> JoinHandle {
        JoinHandle::new(self.handle.spawn(async move {
            let _permit = permit;
            contain(&shared.stats, AssertUnwindSafe(future).catch_unwind().await)
        }))
    }

    pub(crate) fn blocking(
        &self,
        shared: Arc<Shared>,
        permit: Permit,
        work: ErasedBlocking,
    ) -> JoinHandle {
        let released = Arc::new(AtomicBool::new(false));
        let job = BlockingJob {
            work,
            _permit: permit,
            _release: Release(Arc::clone(&released)),
        };
        let mut handle = JoinHandle::new(self.handle.spawn_blocking(move || job.run(&shared)));
        handle.blocking_released = Some(released);
        handle
    }

    /// Drives `future` on the calling thread. Inside a nuclei task the wait
    /// nests: the thread's shard keeps running its other tasks meanwhile.
    pub(crate) fn drive<F>(&self, future: F) -> F::Output
    where
        F: Future,
    {
        let mut output = None;
        {
            let mut future = pin!(Some(future));
            let mut slot = DriveSlot {
                future: future.as_mut(),
                output: &mut output,
            };
            self.drive_erased(ErasedDrive(&mut slot));
        }
        output.expect("block_on drives its future to completion")
    }

    #[inline(never)]
    fn drive_erased(&self, future: ErasedDrive<'_>) {
        self.handle.block_on(future);
    }

    pub(crate) fn sleep_until(&self, at: Instant) -> Sleep {
        nuclei::time::sleep_until(at)
    }

    /// Polls a timer of this runtime's clock from any thread. A timer polled
    /// off the runtime's shards is fired by the runtime the thread is in, so
    /// the poll enters this one; otherwise nuclei's default runtime would
    /// start to fire it.
    pub(crate) fn poll_sleep(&self, sleep: Pin<&mut Sleep>, cx: &mut Context<'_>) -> Poll<()> {
        let _runtime = self.handle.enter();
        sleep.poll(cx)
    }
}

// Field order matters if a queued job is cancelled before it starts: dispose
// of the closure and permit before publishing completion.
struct BlockingJob {
    work: ErasedBlocking,
    _permit: Permit,
    _release: Release,
}

impl BlockingJob {
    fn run(self, shared: &Shared) -> crate::Result<ErasedValue> {
        let _running = shared.rt.blocking.admit().ok_or(EdgeError::Cancelled)?;
        contain(&shared.stats, catch_unwind(AssertUnwindSafe(self.work)))
    }
}

struct Release(Arc<AtomicBool>);

impl Drop for Release {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// A spawned task's completion. Dropping it leaves the task running: nuclei
/// cancels a task whose handle is dropped, so the handle detaches it first.
pub(crate) struct JoinHandle {
    abort: AbortHandle,
    blocking_released: Option<Arc<AtomicBool>>,
    join: Option<Join<crate::Result<ErasedValue>>>,
}

impl JoinHandle {
    fn new(task: nuclei::Task<crate::Result<ErasedValue>>) -> Self {
        Self {
            abort: task.abort_handle(),
            blocking_released: None,
            join: Some(task.join()),
        }
    }

    pub(crate) fn abort(&self) {
        self.abort.abort();
    }

    pub(crate) fn is_finished(&self) -> bool {
        // A nuclei abort marks the handle closed even if the closure is running.
        self.abort.is_finished()
            && self
                .blocking_released
                .as_ref()
                .is_none_or(|done| done.load(Ordering::Acquire))
    }
}

impl Future for JoinHandle {
    type Output = crate::Result<crate::Result<ErasedValue>>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let Some(join) = self.join.as_mut() else {
            return Poll::Ready(Err(EdgeError::Cancelled));
        };
        Pin::new(join).poll(cx).map(|joined| {
            joined.map_err(|error| {
                if error.is_panic() {
                    EdgeError::Panicked(error.to_string())
                } else {
                    EdgeError::Cancelled
                }
            })
        })
    }
}

impl Drop for JoinHandle {
    fn drop(&mut self) {
        if let Some(join) = self.join.take() {
            join.detach();
        }
    }
}

/// Runs `wait` on the calling thread, which it blocks. A nuclei worker
/// blocked here hands its shard to another thread of its core, so the
/// shard's other tasks go on. A panic inside `wait` comes back as the inner
/// error.
pub(crate) fn wait_here<T, W>(wait: W) -> thread::Result<T>
where
    W: WaitHereCallback<T>,
{
    catch_unwind(AssertUnwindSafe(wait))
}

#[derive(Default)]
struct Control {
    stop: Event,
    finished: Event,
    drained: OnceCell<Drained>,
}

/// The owner thread: it builds the runtime, waits for the stop request,
/// then drains, stops the rest and drops the runtime, in that order.
pub(crate) struct Owner {
    control: Arc<Control>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Owner {
    pub(crate) fn start(
        config: &EdgeConfig,
        gate: &Arc<Gate>,
    ) -> crate::Result<(Arc<Shared>, Self)> {
        let control = Arc::new(Control::default());
        let (started, starting) = std::sync::mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name(format!("{}-owner", config.thread_name))
            .spawn({
                let config = config.clone();
                let gate = Arc::clone(gate);
                let control = Arc::clone(&control);
                move || own(config, gate, control, started)
            })
            .map_err(|error| EdgeError::Start(error.to_string()))?;
        match starting.recv() {
            Ok(Ok(shared)) => Ok((
                shared,
                Self {
                    control,
                    thread: Some(thread),
                },
            )),
            Ok(Err(error)) => {
                let _ = thread.join();
                Err(error)
            }
            Err(_) => {
                let _ = thread.join();
                Err(EdgeError::Start(
                    "the runtime's owner thread exited while starting".to_string(),
                ))
            }
        }
    }

    pub(crate) fn request_stop(&self) {
        self.control.stop.set();
    }

    /// Waits on the calling thread until the owner dropped the runtime.
    pub(crate) fn wait(&mut self) -> crate::Result<Drained> {
        let Some(thread) = self.thread.take() else {
            return self.drained();
        };
        match wait_here(|| thread.join()) {
            Ok(Ok(())) => self.drained(),
            Ok(Err(_)) | Err(_) => Err(EdgeError::Panicked(
                "the network runtime's owner thread panicked while stopping".to_string(),
            )),
        }
    }

    pub(crate) async fn finish(&mut self) -> crate::Result<Drained> {
        self.request_stop();
        self.control.finished.wait().await;
        self.drained()
    }

    fn drained(&self) -> crate::Result<Drained> {
        self.control
            .drained
            .get()
            .copied()
            .ok_or(EdgeError::Cancelled)
    }
}

type Started = std::sync::mpsc::SyncSender<crate::Result<Arc<Shared>>>;

fn own(config: EdgeConfig, gate: Arc<Gate>, control: Arc<Control>, started: Started) {
    let cores = Arc::new(match config.threads {
        Some(threads) => workers::EdgeCores::unpinned(threads),
        None => workers::EdgeCores::reserve(&config.placement),
    });
    #[cfg(feature = "compat")]
    let compat = {
        // Validate the stack size before starting compat threads so a
        // below-minimum setting fails without spawning and tearing down a
        // compat runtime first.
        if let Some(bytes) = config.thread_stack_size {
            if let Err(error) = Runtime::builder()
                .worker_threads(0)
                .thread_stack_size(bytes)
                .build()
            {
                let _ = started.send(Err(EdgeError::Start(error.to_string())));
                return;
            }
        }
        crate::compat::start_timer();
        match crate::compat::runtime(&config, &cores) {
            Ok(compat) => compat,
            Err(error) => {
                let _ = started.send(Err(EdgeError::Start(error.to_string())));
                return;
            }
        }
    };
    #[cfg(feature = "compat")]
    let built = build(&config, &cores, compat.handle());
    #[cfg(not(feature = "compat"))]
    let built = build(&config, &cores);
    let runtime = match built {
        Ok(runtime) => runtime,
        Err(error) => {
            let _ = started.send(Err(EdgeError::Start(error.to_string())));
            return;
        }
    };
    let shared = Shared::new(
        Rt {
            handle: runtime.handle(),
            cpus: cores.cpus().clone(),
            cores: Arc::clone(&cores),
            blocking: Gate::root(),
        },
        config.deadline,
    );
    if started.send(Ok(Arc::clone(&shared))).is_err() {
        return;
    }
    let _finished = Finished(&control);
    tracing::info!(
        threads = cores.threads(),
        cpus = %cores.cpus(),
        name = %config.thread_name,
        "network runtime started"
    );

    shared.rt.drive(control.stop.wait());
    gate.close();
    let drained = shared.rt.drive(drain_gate(&gate, &shared, config.drain));
    let stopping = std::time::Instant::now();
    shared.rt.blocking.close();
    shared.stop();
    let remaining = || config.stop.saturating_sub(stopping.elapsed());
    runtime.shutdown_timeout(remaining());
    #[cfg(feature = "compat")]
    compat.shutdown_timeout(remaining());
    // Nuclei can detach its blocking threads. Wait on the owner thread,
    // independently of the stopped runtime and only for the unused grace.
    if shared.rt.blocking.in_flight() != 0 {
        let _ = workers::block_on_timeout(shared.rt.blocking.drained(), remaining());
    }

    if drained.is_complete() {
        tracing::debug!("network runtime stopped");
    } else {
        tracing::warn!(
            remaining = drained.remaining,
            drain_secs = config.drain.as_secs_f64(),
            "network runtime stopped work that outlived the drain deadline"
        );
    }
    let _ = control.drained.set(drained);
}

/// Sets `finished` however `own` ends, so an awaited shutdown never hangs.
struct Finished<'a>(&'a Control);

impl Drop for Finished<'_> {
    fn drop(&mut self) {
        self.0.finished.set();
    }
}

/// Spawns balance strictly across the shards: an accept loop spawns every
/// connection it takes, and with nuclei's default margin the first 32 would
/// stay on the accepting shard, one core serving them all. On cores of its
/// own, nuclei pins each shard to one CPU of the calling thread's affinity,
/// which [`workers::EdgeCores::reserve`] set to them, and every thread that
/// starts later pins itself there. The hook keeps `cores`, so the hold
/// outlives the last thread placed through it. When the `compat` feature is
/// enabled, each thread also enters the edge's tokio runtime.
fn build(
    config: &EdgeConfig,
    cores: &Arc<workers::EdgeCores>,
    #[cfg(feature = "compat")] compat: &tokio::runtime::Handle,
) -> std::io::Result<Runtime> {
    let mut builder = Runtime::builder()
        .thread_name(config.thread_name.clone())
        .worker_threads(cores.threads())
        .pin_workers(cores.is_pinned())
        .local_spawn_margin(0);
    if let Some(bytes) = config.thread_stack_size {
        builder = builder.thread_stack_size(bytes);
    }
    let hook = config.on_thread_start.clone();
    let cores = Arc::clone(cores);
    #[cfg(feature = "compat")]
    let compat = compat.clone();
    builder
        .on_thread_start(move || {
            cores.pin_current_thread();
            #[cfg(feature = "compat")]
            crate::compat::enter(&compat);
            if let Some(hook) = &hook {
                hook();
            }
        })
        .build()
}

pub(crate) trait WaitHereCallback<T>: FnOnce() -> T {}

impl<CallbackImplementation, T> WaitHereCallback<T> for CallbackImplementation where
    CallbackImplementation: FnOnce() -> T + ?Sized
{
}

trait DriveTask {
    fn poll_task(&mut self, cx: &mut Context<'_>) -> Poll<()>;
    fn drop_task(&mut self);
}

struct DriveSlot<'future, F>
where
    F: Future,
{
    future: Pin<&'future mut Option<F>>,
    output: &'future mut Option<F::Output>,
}

impl<F> DriveTask for DriveSlot<'_, F>
where
    F: Future,
{
    fn poll_task(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        let Some(future) = self.future.as_mut().as_pin_mut() else {
            return Poll::Ready(());
        };
        match future.poll(cx) {
            Poll::Ready(value) => {
                *self.output = Some(value);
                Poll::Ready(())
            }
            Poll::Pending => Poll::Pending,
        }
    }

    fn drop_task(&mut self) {
        self.future.set(None);
    }
}

struct ErasedDrive<'task>(&'task mut dyn DriveTask);

impl Future for ErasedDrive<'_> {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        self.0.poll_task(cx)
    }
}

impl Drop for ErasedDrive<'_> {
    fn drop(&mut self) {
        self.0.drop_task();
    }
}
