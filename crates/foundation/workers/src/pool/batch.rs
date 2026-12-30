//! Several submissions handed to the pool at once: each is admitted as
//! [`Pool::submit`] admits it, and the jobs bound for one worker reach its
//! inbox together with one wake, so a batch crosses to each worker once.

use std::future::Future;
use std::sync::Arc;

use super::{Pool, PoolShared, Target};
use crate::completion::Completion;
use crate::worker::{Admitted, Job};

impl Pool {
    /// Runs the future each `make` of `jobs` builds on the worker its target
    /// names, as [`submit`](Self::submit) would one at a time, and returns
    /// each one's completion in order, or why it was not admitted. The jobs
    /// for one worker reach its inbox together, in order, with one wake.
    /// While a worker is full it waits, having handed over what it admitted
    /// so far, so a batch never holds the room it waits for.
    #[track_caller]
    pub fn submit_batch<I, F, Fut>(
        &self,
        jobs: I,
    ) -> impl Future<Output = Vec<crate::Result<Completion<Fut::Output>>>> + use<'_, I, F, Fut>
    where
        I: IntoIterator<Item = (Target, F)>,
        F: crate::TaskFactory<Future = Fut> + Send + 'static,
        Fut: Future + 'static,
        Fut::Output: Send + 'static,
    {
        let name = std::panic::Location::caller().file();
        async move {
            let shared = &self.handle.shared;
            let bytes = std::mem::size_of::<F>();
            let mut admitted = Vec::new();
            let mut completions = Vec::new();
            for (target, make) in jobs {
                let room = admit_batch_item(shared, target, bytes, &mut admitted).await;
                completions.push(room.map(|room| {
                    let (start, fail, completion) = Job::prepare(make);
                    admitted.push(Self::build_job(target, name, room, start, fail));
                    completion
                }));
            }
            hand_over(&mut admitted);
            completions
        }
    }
}

/// Non-generic admission for one item of [`Pool::submit_batch`]; flushes
/// already-admitted jobs before waiting so a batch never holds room it waits
/// for.
#[inline(never)]
async fn admit_batch_item(
    shared: &PoolShared,
    target: Target,
    bytes: usize,
    admitted: &mut Vec<Job>,
) -> crate::Result<Admitted> {
    match shared.admit_now(target, bytes)? {
        Some(room) => Ok(room),
        None => {
            hand_over(admitted);
            Ok(shared.route(target)?.admit(bytes).await)
        }
    }
}

/// Hands `jobs` to their workers: each worker's in one push, in their order,
/// with one wake.
fn hand_over(jobs: &mut Vec<Job>) {
    // Stable: each worker's jobs keep their order.
    jobs.sort_by_key(|job| job.admitted.worker().id.index);
    let mut jobs = jobs.drain(..).peekable();
    while let Some(first) = jobs.next() {
        let worker = Arc::clone(first.admitted.worker());
        let rest =
            std::iter::from_fn(|| jobs.next_if(|job| Arc::ptr_eq(job.admitted.worker(), &worker)));
        worker.push_all(std::iter::once(first).chain(rest));
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use std::future::Future;
    use std::pin::pin;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::task::{Context, Poll, Wake, Waker};
    use std::time::Duration;

    use crate::{block_on_timeout, current_worker, Config, Driver, Error, Pool, Submit, Target};

    const LIMIT: Duration = Duration::from_secs(10);

    struct Woken(AtomicBool);

    impl Wake for Woken {
        fn wake(self: Arc<Self>) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    fn driven_pool() -> (Pool, Driver, Arc<Woken>) {
        let woken = Arc::new(Woken(AtomicBool::new(false)));
        let config = Config {
            inbox_items: 1,
            inbox_bytes: 1,
            shutdown_deadline: LIMIT,
            ..Config::unplaced(1)
        };
        let (pool, driver) = Pool::driven(config, Waker::from(woken.clone())).unwrap();
        (pool, driver, woken)
    }

    fn park_during_shutdown(pool: &Pool, driver: &mut Driver) {
        let worker = &pool.handle.shared.workers[0];
        assert_eq!(worker.load(), 1);
        assert!(!worker.has_messages());
        pool.shutdown();
        assert!(driver.turn() > 0, "the worker took the shutdown message");
        assert_eq!(driver.turn(), 0);
        assert!(!driver.finished(), "the submitter still holds a job");
    }

    fn ready<F>(future: F) -> F::Output
    where
        F: Future,
    {
        let Poll::Ready(value) = pin!(future).poll(&mut Context::from_waker(Waker::noop())) else {
            panic!("expected the result without waiting");
        };
        value
    }

    #[test]
    #[mantra_macros::req_test("defra.node_options.worker_handoff")]
    fn shutdown_drains_a_batch_job_still_held_by_the_submitter() {
        let (pool, mut driver, woken) = driven_pool();
        let runs = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&runs);
        let job = move || async move {
            count.fetch_add(1, Ordering::SeqCst);
            42
        };
        // The iterator's last call falls between admission and hand_over.
        let jobs = std::iter::once((Target::Worker(0), job)).chain(std::iter::from_fn(|| {
            park_during_shutdown(&pool, &mut driver);
            assert!(!woken.0.load(Ordering::SeqCst));
            None
        }));
        let mut completions = ready(pool.submit_batch(jobs));
        assert!(
            woken.0.load(Ordering::SeqCst),
            "handoff must wake the worker"
        );
        assert!(!driver.finished(), "the job is now in the inbox");
        driver.turn();
        assert!(driver.finished());
        assert_eq!(ready(completions.pop().unwrap().unwrap()), Ok(42));
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        drop(driver);
        pool.shutdown_blocking().unwrap();
    }

    #[test]
    #[mantra_macros::req_test("defra.node_options.worker_handoff")]
    fn cancelling_the_last_handoff_releases_room_and_wakes_shutdown() {
        let (pool, mut driver, woken) = driven_pool();
        let target = Target::Worker(0);
        let first = pool.try_admit(target, 1).unwrap();
        assert!(matches!(pool.try_admit(target, 1), Err(Error::Full)));
        drop(first);
        let last = pool.try_admit(target, 1).expect("both item and byte back");
        park_during_shutdown(&pool, &mut driver);
        assert!(!woken.0.load(Ordering::SeqCst));
        drop(last);
        assert!(
            woken.0.load(Ordering::SeqCst),
            "cancellation must wake the worker"
        );
        assert_eq!(pool.handle.shared.workers[0].load(), 0);
        assert!(matches!(
            pool.try_submit_with(target, Submit::default(), || async {}),
            Err(Error::ShutDown)
        ));
        driver.turn();
        assert!(driver.finished());
        drop(driver);
        pool.shutdown_blocking().unwrap();
    }

    #[test]
    fn each_job_runs_where_its_target_names_and_answers_in_order() {
        let pool = Pool::start(Config::unplaced(2)).unwrap();
        let jobs = [1, 0, 1, 0].into_iter().enumerate().map(|(order, worker)| {
            let job = move || async move { (order, current_worker().map(|id| id.index)) };
            (Target::Worker(worker), job)
        });
        let ran = block_on_timeout(
            async {
                let mut ran = Vec::new();
                for completion in pool.submit_batch(jobs).await {
                    ran.push(completion.unwrap().await.unwrap());
                }
                ran
            },
            LIMIT,
        )
        .unwrap();
        assert_eq!(
            ran,
            vec![(0, Some(1)), (1, Some(0)), (2, Some(1)), (3, Some(0))]
        );
        pool.shutdown_blocking().unwrap();
    }

    #[test]
    fn a_batch_larger_than_a_workers_room_hands_over_before_it_waits() {
        let pool = Pool::start(Config {
            inbox_items: 2,
            ..Config::unplaced(1)
        })
        .unwrap();
        let jobs = (0..16u64).map(|n| (Target::Worker(0), move || async move { n }));
        let total = block_on_timeout(
            async {
                let mut total = 0;
                for completion in pool.submit_batch(jobs).await {
                    total += completion.unwrap().await.unwrap();
                }
                total
            },
            LIMIT,
        )
        .expect("the batch finished");
        assert_eq!(total, (0..16).sum::<u64>());
        pool.shutdown_blocking().unwrap();
    }
}
