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
    use std::time::Duration;

    use crate::{block_on_timeout, current_worker, Config, Pool, Target};

    const LIMIT: Duration = Duration::from_secs(10);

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
