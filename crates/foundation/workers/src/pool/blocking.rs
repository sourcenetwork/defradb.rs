//! The blocking pool: a small, bounded set of lowest-priority threads for
//! code that has to block (a synchronous library, a C callback), so it never
//! stalls a worker. Bounded twice: the threads, and the jobs queued for them,
//! a full queue making `spawn_blocking` wait. The pool counts every job, so
//! its use is visible and can shrink over time. Once closed, its threads run
//! the jobs already queued and stop, and [`Blocking::stopped`] says when the
//! last of them has: every job queued before the threads stopped has run, or
//! failed unrun, and been dropped by then.

use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{fence, AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use regolith::sync::{ArrayQueue, Latch, LatchWait, Notify, Semaphore, SemaphorePermit};

use super::placer::Placer;
use crate::completion::{self, Completion, Fail};
use crate::config::ThreadClass;
use crate::Error;

type BlockingJob = Box<dyn FnOnce() + Send>;

/// A submitter's admitted window. It ends when this is dropped, so a caller that stops
/// waiting for room ends it too.
struct Admitted<'pool>(&'pool Blocking);

impl Drop for Admitted<'_> {
    fn drop(&mut self) {
        self.0.admit_ended();
    }
}

pub(crate) struct Blocking {
    jobs: ArrayQueue<BlockingJob>,
    /// Free queue slots: a submitter waits on it when the queue is full.
    room: Semaphore,
    /// Queued jobs: an idle thread waits on it.
    ready: Semaphore,
    closing: AtomicBool,
    threads: usize,
    queue: usize,
    /// Threads still serving; the last to stop fails what is left queued.
    live: AtomicUsize,
    /// Submitters inside their admitted window: between the closing check and
    /// the end of the drop of a job no thread took. The last to stop waits for
    /// it, since a job admitted before the stop is still one it must drain.
    admitting: AtomicUsize,
    /// Wakes the last stopping thread when the last submitter's admitted window ends.
    drained: Notify,
    /// Counts each thread out once it stopped, after its last job.
    stopped: Latch,
    handles: ArrayQueue<std::thread::JoinHandle<()>>,
}

impl Blocking {
    /// Starts `threads` threads with `queue` job slots.
    pub(crate) fn start(
        threads: usize,
        queue: usize,
        name: &str,
        placer: Arc<Placer>,
    ) -> crate::Result<Arc<Blocking>> {
        let queue = queue.min(Semaphore::MAX_PERMITS);
        let blocking = Arc::new(Blocking {
            jobs: ArrayQueue::new(queue),
            room: Semaphore::new(queue),
            ready: Semaphore::new(0),
            closing: AtomicBool::new(false),
            threads,
            queue,
            live: AtomicUsize::new(threads),
            admitting: AtomicUsize::new(0),
            drained: Notify::new(),
            stopped: Latch::new(threads),
            handles: ArrayQueue::new(threads),
        });
        for index in 0..threads {
            let pool = blocking.clone();
            let placer = placer.clone();
            let handle = std::thread::Builder::new()
                .name(format!("{name}-blocking-{index}"))
                .spawn(move || {
                    placer.place(ThreadClass::Blocking);
                    // A job, or the drop of what it returned or of an orphan
                    // it drains, can unwind: the latch is counted out either
                    // way, since the pool's stop waits on it and a thread that
                    // skipped the count would keep that stop until its
                    // deadline, every time.
                    let _ = panic::catch_unwind(AssertUnwindSafe(|| pool.serve()));
                    pool.count_out();
                })
                .map_err(|e| Error::Spawn(e.to_string()));
            match handle {
                Ok(handle) => {
                    let _ = blocking.handles.push(handle);
                }
                Err(e) => {
                    blocking.live.fetch_sub(threads - index, Ordering::SeqCst);
                    (index..threads).for_each(|_| blocking.stopped.count_down());
                    blocking.close();
                    return Err(e);
                }
            }
        }
        Ok(blocking)
    }

    /// Queues `f` for a blocking thread, waiting while the queue is full.
    pub(crate) async fn spawn<F, T>(&self, name: &'static str, f: F) -> crate::Result<Completion<T>>
    where
        F: crate::ValueFactory<T> + Send + 'static,
        T: Send + 'static,
    {
        // The closing check and the push are one admitted window: a stop that
        // finds no thread left waits for it (`Blocking::count_out`), so a job
        // admitted before the stop is drained before the latch counts down.
        self.admitting.fetch_add(1, Ordering::SeqCst);
        let admitted = Admitted(self);
        // Declared after the window so a caller that stops waiting destroys its job first.
        let factory = f;
        let slot = self.admit_slot().await?;
        let (sender, completion) = completion::channel();
        let fail = sender.shared();
        // Storing the value can destroy it at once, when the caller already
        // dropped its completion and the sender held the last reference. A
        // destructor that panics there must not escape the job: it would take
        // the thread's exit accounting with it, and the pool's stop waits on
        // that (`Blocking::stopped`).
        let job: BlockingJob =
            Box::new(
                move || match panic::catch_unwind(AssertUnwindSafe(factory)) {
                    Ok(value) => {
                        let _ = panic::catch_unwind(AssertUnwindSafe(move || sender.send(value)));
                    }
                    Err(payload) => {
                        let message = crate::worker::panic_message(payload.as_ref());
                        fail.fail(Error::Panicked {
                            task: name,
                            message,
                        });
                    }
                },
            );
        self.push_admitted(slot, job)?;
        drop(admitted);
        Ok(completion)
    }

    /// Non-generic closing check and queue-slot wait for [`Self::spawn`].
    #[inline(never)]
    async fn admit_slot(&self) -> crate::Result<SemaphorePermit<'_>> {
        if self.closing.load(Ordering::Acquire) {
            return Err(Error::ShutDown);
        }
        Ok(self.room.acquire(1).await)
    }

    /// Non-generic queue push, wakeup and orphan check for [`Self::spawn`].
    #[inline(never)]
    fn push_admitted(&self, slot: SemaphorePermit<'_>, job: BlockingJob) -> crate::Result<()> {
        if self.jobs.push(job).is_err() {
            return Err(Error::ShutDown);
        }
        slot.forget();
        self.ready.add_permits(1);
        // Pairs with a stopping thread: either a thread still serves and takes
        // this job, or this sees none left and fails it.
        fence(Ordering::SeqCst);
        if self.live.load(Ordering::Relaxed) == 0 {
            self.drain_orphans();
        }
        Ok(())
    }

    /// Drops every queued job once no thread is left to run it: each
    /// completion fails with `ShutDown`, and each job is dropped inside its
    /// own unwind boundary, so a capture whose destructor panics destroys that
    /// job alone and the jobs behind it are still drained. The thread counts
    /// the latch out only once the queue is empty ([`Blocking::count_out`]).
    fn drain_orphans(&self) {
        if self.live.load(Ordering::SeqCst) != 0 {
            return;
        }
        while let Some(job) = self.jobs.pop() {
            self.room.add_permits(1);
            // The job, and the payload its own unwind is carried in, both get
            // a boundary: a destructor can panic, and so can the drop of what
            // carries it.
            let _ = panic::catch_unwind(AssertUnwindSafe(move || {
                if let Err(payload) = panic::catch_unwind(AssertUnwindSafe(move || drop(job))) {
                    let _ = panic::catch_unwind(AssertUnwindSafe(move || drop(payload)));
                }
            }));
        }
    }

    /// Ends a submitter's admitted window: the last one wakes a stopping
    /// thread waiting for it.
    fn admit_ended(&self) {
        // Pairs with `count_out`: either the stopping thread sees no submitter left, or this
        // sees no thread left and wakes it. A thread still serving needs no wake.
        if self.admitting.fetch_sub(1, Ordering::SeqCst) == 1
            && self.live.load(Ordering::SeqCst) == 0
        {
            self.drained.notify_one();
        }
    }

    /// Counts a stopping thread out, after draining what no thread is left to
    /// run: the latch the pool's stop waits on is counted down only once the
    /// queue is empty and no submitter is still admitting or dropping a job,
    /// whatever a job's own drop did on the way.
    fn count_out(&self) {
        // Only the thread that leaves last drains and waits: the one wake at the last
        // window's end reaches it, and the latch still reaches zero only after that drain.
        if self.live.fetch_sub(1, Ordering::SeqCst) != 1 {
            self.stopped.count_down();
            return;
        }
        loop {
            // Draining first frees the room an admitting submitter may be
            // waiting on, so waiting for it below cannot deadlock.
            if !self.jobs.is_empty() {
                self.drain_orphans();
                continue;
            }
            if self.admitting.load(Ordering::SeqCst) == 0 {
                break;
            }
            // A submitter admitted before the stop is still pushing its job or
            // dropping one no thread took: its captures are let go when that
            // window ends, so the latch waits for it.
            let _ = completion::block_on(self.drained.notified());
        }
        self.stopped.count_down();
    }

    /// A blocking thread's loop: take a job, run it, until closed.
    fn serve(&self) {
        loop {
            match crate::completion::block_on(self.ready.acquire(1)) {
                Ok(permit) => permit.forget(),
                Err(_) => return,
            }
            match self.jobs.pop() {
                Some(job) => {
                    self.room.add_permits(1);
                    job();
                }
                None if self.closing.load(Ordering::Acquire) => return,
                None => {}
            }
        }
    }

    /// Jobs queued and not yet taken by a thread.
    pub(crate) fn queued(&self) -> usize {
        self.queue.saturating_sub(self.room.available_permits())
    }

    /// Lets the threads finish the queued jobs and stop.
    pub(crate) fn close(&self) {
        if !self.closing.swap(true, Ordering::AcqRel) {
            self.ready.add_permits(self.threads);
        }
    }

    /// Completes once every thread has stopped, after [`close`](Self::close):
    /// each job admitted before it has run, or failed unrun, and been dropped.
    pub(crate) fn stopped(&self) -> LatchWait<'_> {
        self.stopped.wait()
    }

    /// Joins the threads that have stopped; the rest are left running.
    pub(crate) fn join_finished(&self) {
        let mut running = Vec::new();
        while let Some(handle) = self.handles.pop() {
            if handle.is_finished() {
                let _ = handle.join();
            } else {
                running.push(handle);
            }
        }
        running.into_iter().for_each(|handle| {
            let _ = self.handles.push(handle);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, MemoryPolicy, Priorities};
    use crate::placement::plan;
    use crate::pool::placer::Placer;
    use crate::topology::{CpuSet, Topology};
    use std::future::Future;

    /// A capture whose destructor panics.
    struct PanickingDrop;
    impl Drop for PanickingDrop {
        fn drop(&mut self) {
            panic!("a capture that panics on drop");
        }
    }

    /// A job's own drop can unwind, through a capture's destructor. That
    /// destroys that job alone: the jobs behind it are still dropped, so the
    /// queue is empty and their captures are let go before the thread counts
    /// the latch out.
    #[test]
    #[mantra_macros::req_test("defra.node_options.compiled_queries.cache.reopen")]
    fn a_panicking_orphan_does_not_strand_the_jobs_behind_it() {
        let config = Config::default();
        let placer = Placer::new(
            plan(&Topology::single(1), &config),
            CpuSet::new(),
            Priorities::default(),
            MemoryPolicy::Off,
        );
        let blocking = Blocking::start(1, 8, "orphan-test", Arc::new(placer)).unwrap();
        // No thread is serving, so both jobs below are the drain's to drop:
        // waiting for it to stop, rather than overwriting `live`, leaves its
        // own decrement the only one and its loop well clear of the queue.
        blocking.close();
        completion::block_on(blocking.stopped()).unwrap();
        // The room a queued job holds, as `spawn` takes it.
        for _ in 0..2 {
            crate::completion::block_on(blocking.room.acquire(1))
                .unwrap()
                .forget();
        }
        // A job its run would consume: the capture is what its drop destroys.
        let panicking = PanickingDrop;
        blocking
            .jobs
            .push(Box::new(move || {
                let _held = panicking;
            }))
            .ok()
            .unwrap();
        let held = Arc::new(());
        let captured = Arc::clone(&held);
        blocking
            .jobs
            .push(Box::new(move || {
                drop(captured);
            }))
            .ok()
            .unwrap();
        blocking.drain_orphans();
        assert_eq!(blocking.queued(), 0, "the drain left a job queued");
        assert_eq!(
            Arc::strong_count(&held),
            1,
            "the job behind the panicking one was never dropped"
        );
        assert_eq!(blocking.room.available_permits(), 8, "the room is back");
    }

    /// A stopping thread waits for a submitter admitted before the stop: the
    /// job it pushed, or is dropping, is one the stop must still account for,
    /// so the latch cannot count down under it.
    #[test]
    #[mantra_macros::req_test("defra.node_options.compiled_queries.cache.reopen")]
    fn a_stopping_thread_waits_for_an_admitted_submitter() {
        let config = Config::default();
        let placer = Placer::new(
            plan(&Topology::single(1), &config),
            CpuSet::new(),
            Priorities::default(),
            MemoryPolicy::Off,
        );
        let blocking = Blocking::start(1, 8, "admit-test", Arc::new(placer)).unwrap();
        // A submitter that passed its closing check before the stop, still in
        // its window.
        blocking.admitting.fetch_add(1, Ordering::SeqCst);
        blocking.close();
        assert_eq!(
            completion::block_on_timeout(blocking.stopped(), std::time::Duration::from_millis(200)),
            Err(Error::TimedOut),
            "the last thread counted out while a submitter admitted a job"
        );
        blocking.admit_ended();
        completion::block_on_timeout(blocking.stopped(), std::time::Duration::from_secs(5))
            .unwrap();
    }

    /// The wait for an admitted submitter still holds after earlier jobs ran.
    #[test]
    #[mantra_macros::req_test("defra.node_options.compiled_queries.cache.reopen")]
    fn a_stopping_thread_waits_for_a_submitter_admitted_after_earlier_jobs_ran() {
        let config = Config::default();
        let placer = Placer::new(
            plan(&Topology::single(1), &config),
            CpuSet::new(),
            Priorities::default(),
            MemoryPolicy::Off,
        );
        let blocking = Blocking::start(1, 8, "admit-late-test", Arc::new(placer)).unwrap();
        let first = completion::block_on(blocking.spawn("test", || ())).unwrap();
        assert_eq!(first.unwrap().wait(), Ok(()));
        blocking.admitting.fetch_add(1, Ordering::SeqCst);
        blocking.close();
        assert_eq!(
            completion::block_on_timeout(blocking.stopped(), std::time::Duration::from_millis(200)),
            Err(Error::TimedOut),
            "the last thread counted out while a submitter admitted a job"
        );
        blocking.admit_ended();
        completion::block_on_timeout(blocking.stopped(), std::time::Duration::from_secs(5))
            .unwrap();
    }

    /// Threads that stop together while a submitter is admitted all count out once its window
    /// ends: only the one that leaves last waits, so the one wake reaches it.
    #[test]
    #[mantra_macros::req_test("defra.node_options.compiled_queries.cache.reopen")]
    fn threads_stopping_together_count_out_after_the_admitted_submitter() {
        const THREADS: usize = 2;
        for round in 0..500 {
            let blocking = Arc::new(Blocking {
                jobs: ArrayQueue::new(1),
                room: Semaphore::new(1),
                ready: Semaphore::new(0),
                closing: AtomicBool::new(true),
                threads: THREADS,
                queue: 1,
                live: AtomicUsize::new(THREADS),
                admitting: AtomicUsize::new(1),
                drained: Notify::new(),
                stopped: Latch::new(THREADS),
                handles: ArrayQueue::new(THREADS),
            });
            let lined_up = Arc::new(AtomicUsize::new(0));
            let go = Arc::new(AtomicBool::new(false));
            let stopping: Vec<_> = (0..THREADS)
                .map(|_| {
                    let (blocking, lined_up, go) = (blocking.clone(), lined_up.clone(), go.clone());
                    std::thread::spawn(move || {
                        lined_up.fetch_add(1, Ordering::Release);
                        while !go.load(Ordering::Acquire) {
                            std::hint::spin_loop();
                        }
                        blocking.count_out();
                    })
                })
                .collect();
            while lined_up.load(Ordering::Acquire) < THREADS {
                std::hint::spin_loop();
            }
            go.store(true, Ordering::Release);
            assert_eq!(
                completion::block_on_timeout(
                    blocking.stopped(),
                    std::time::Duration::from_millis(1)
                ),
                Err(Error::TimedOut),
                "round {round}: the threads counted out while a submitter was admitted"
            );
            blocking.admit_ended();
            assert!(
                completion::block_on_timeout(blocking.stopped(), std::time::Duration::from_secs(5))
                    .is_ok(),
                "round {round}: a stopping thread was left asleep"
            );
            stopping
                .into_iter()
                .for_each(|thread| thread.join().unwrap());
        }
    }

    /// A caller that stops waiting for room destroys its job before its window ends, so what
    /// the job holds is gone when the last thread counts out.
    #[test]
    #[mantra_macros::req_test("defra.node_options.compiled_queries.cache.reopen")]
    fn a_submitter_that_stops_waiting_drops_its_job_inside_its_window() {
        struct Held {
            pool: Arc<Blocking>,
            window_at_drop: Arc<AtomicUsize>,
        }
        impl Drop for Held {
            fn drop(&mut self) {
                self.window_at_drop
                    .store(self.pool.admitting.load(Ordering::SeqCst), Ordering::SeqCst);
            }
        }
        let blocking = Arc::new(Blocking {
            jobs: ArrayQueue::new(1),
            room: Semaphore::new(0),
            ready: Semaphore::new(0),
            closing: AtomicBool::new(false),
            threads: 1,
            queue: 1,
            live: AtomicUsize::new(1),
            admitting: AtomicUsize::new(0),
            drained: Notify::new(),
            stopped: Latch::new(1),
            handles: ArrayQueue::new(1),
        });
        let window_at_drop = Arc::new(AtomicUsize::new(usize::MAX));
        let held = Held {
            pool: blocking.clone(),
            window_at_drop: window_at_drop.clone(),
        };
        {
            let mut waiting = std::pin::pin!(blocking.spawn("test", move || drop(held)));
            let mut context = std::task::Context::from_waker(std::task::Waker::noop());
            assert!(waiting.as_mut().poll(&mut context).is_pending());
        }
        assert_eq!(
            window_at_drop.load(Ordering::SeqCst),
            1,
            "the window ended before the job was destroyed"
        );
        assert_eq!(blocking.admitting.load(Ordering::SeqCst), 0);
    }
}
