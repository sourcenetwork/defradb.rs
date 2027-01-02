//! Routing and the stuck-poll monitor against a pool with no threads and a
//! manual clock; then real pools: targets, admission, containment, self-wait
//! detection, the blocking pool, one-worker modes, shutdown and pinning.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::time::Duration;

use regolith::sync::Event;

use super::*;
use crate::clock::ManualClock;
use crate::config::{MemoryPolicy, Placement, Workers};
use crate::hook::{Hook, HookProgress};
use crate::topology::CpuSet;
use crate::worker::REPORTED;
use crate::{block_on, current_worker, placement};

/// Shared state of `workers` unpinned workers on one node, no threads.
pub(super) fn bare(workers: usize, clock: Arc<ManualClock>) -> Arc<PoolShared> {
    let config = Config {
        workers: Workers::Count(workers),
        placement: Placement::Unpinned,
        inbox_items: 4,
        ..Config::default()
    };
    let topology = Topology::single(workers);
    let plan = placement::plan(&topology, &config);
    let placer = Arc::new(Placer::new(
        plan,
        CpuSet::new(),
        config.priorities.clone(),
        MemoryPolicy::Off,
    ));
    let parkers = (0..workers)
        .map(|_| Parker::Waker(Waker::noop().clone()))
        .collect();
    Arc::new(PoolShared::new(&config, &topology, placer, clock, parkers))
}

/// Queues a do-nothing job on `worker` as if `target` had routed it there.
fn queue(shared: &PoolShared, worker: usize, target: Target) -> Completion<()> {
    let worker = &shared.workers[worker];
    let admitted = worker.try_admit(1).expect("room");
    let key = match target {
        Target::Key(key) => Some(key),
        _ => None,
    };
    let (job, completion) = Job::new(
        || async {},
        "queued",
        key,
        matches!(target, Target::Worker(_)),
        admitted,
    );
    worker.push(job);
    completion
}

/// A small real pool: `workers` workers, a short idle spin, one blocking
/// thread.
fn small(workers: usize) -> Config {
    Config {
        workers: Workers::Count(workers),
        idle_spin: Duration::from_micros(10),
        blocking_threads: 1,
        ..Config::default()
    }
}

fn poll_once<F>(future: Pin<&mut F>) -> Poll<F::Output>
where
    F: Future + ?Sized,
{
    future.poll(&mut Context::from_waker(Waker::noop()))
}

/// A key whose home worker is `worker` among `shared`'s workers.
fn key_on(shared: &PoolShared, worker: usize) -> u64 {
    (1..)
        .map(|k: u64| k.wrapping_mul(0x9e37_79b9_7f4a_7c15))
        .find(|key| shared.key_worker(*key).id.index == worker)
        .unwrap_or(0)
}

#[test]
fn the_monitor_reports_a_stuck_poll_once_and_routes_around_it() {
    let clock = Arc::new(ManualClock::default());
    let shared = bare(2, clock.clone());
    let stuck = &shared.workers[0];
    stuck.heartbeat.begin(0, 5, "blocker");
    clock.advance(9_000);
    assert_eq!(
        monitor::scan(&shared, clock.now_micros(), None),
        0,
        "within the 10 ms limit"
    );
    clock.advance(2_000);
    assert_eq!(monitor::scan(&shared, clock.now_micros(), None), 1);
    assert!(stuck.is_stuck());
    assert_eq!(stuck.stats().long_polls, 1);
    monitor::scan(&shared, clock.now_micros(), None);
    assert_eq!(stuck.stats().long_polls, 1, "reported once per task");
    for _ in 0..50 {
        assert_eq!(shared.route(Target::LeastLoaded).unwrap().id.index, 1);
    }
    assert_eq!(
        shared.route(Target::Worker(0)).unwrap().id.index,
        0,
        "the owner still gets its work"
    );
}

#[test]
fn an_idle_worker_is_never_marked_stuck() {
    let clock = Arc::new(ManualClock::default());
    let shared = bare(2, clock.clone());
    shared.workers[0].heartbeat.begin(0, 5, "short");
    shared.workers[0].heartbeat.idle();
    clock.advance(20_000);
    assert_eq!(monitor::scan(&shared, clock.now_micros(), None), 0);
    assert!(!shared.workers[0].is_stuck());
}

#[test]
fn a_task_reported_before_is_not_reported_again() {
    let clock = Arc::new(ManualClock::default());
    let shared = bare(2, clock.clone());
    shared.workers[1].heartbeat.begin(0, 7 | REPORTED, "again");
    clock.advance(50_000);
    assert_eq!(monitor::scan(&shared, clock.now_micros(), None), 1);
    assert_eq!(shared.workers[1].stats().long_polls, 0);
    assert!(shared.workers[1].is_stuck(), "still routed around");
}

#[test]
fn a_stuck_workers_movable_work_moves_and_its_bound_work_stays() {
    let clock = Arc::new(ManualClock::default());
    let shared = bare(2, clock.clone());
    let key = key_on(&shared, 0);
    let free = queue(&shared, 0, Target::LeastLoaded);
    let keyed = queue(&shared, 0, Target::Key(key));
    let bound = queue(&shared, 0, Target::Worker(0));
    shared.workers[0].heartbeat.begin(0, 1, "blocker");
    clock.advance(20_000);
    monitor::scan(&shared, clock.now_micros(), None);
    assert_eq!(shared.workers[0].stats().moved_out, 2);
    assert_eq!(shared.workers[0].load(), 1, "the bound job keeps its place");
    assert_eq!(shared.workers[1].load(), 2);
    drop((free, keyed, bound));
}

#[test]
fn moved_work_stays_put_when_no_peer_has_room() {
    let clock = Arc::new(ManualClock::default());
    let shared = bare(2, clock.clone());
    let full: Vec<_> = (0..4)
        .map(|_| queue(&shared, 1, Target::LeastLoaded))
        .collect();
    let waiting = queue(&shared, 0, Target::LeastLoaded);
    shared.workers[0].heartbeat.begin(0, 1, "blocker");
    clock.advance(20_000);
    monitor::scan(&shared, clock.now_micros(), None);
    assert_eq!(shared.workers[0].load(), 1);
    assert_eq!(shared.workers[0].stats().moved_out, 0);
    drop((full, waiting));
}

#[test]
fn a_key_keeps_its_worker_and_falls_back_to_one_peer_while_it_is_stuck() {
    let shared = bare(4, Arc::new(ManualClock::default()));
    let key = key_on(&shared, 0);
    assert_eq!(shared.route(Target::Key(key)).unwrap().id.index, 0);
    let mut used = [false; 4];
    for k in 0..400u64 {
        used[shared
            .key_worker(k.wrapping_mul(0x9e37_79b9_7f4a_7c15))
            .id
            .index] = true;
    }
    assert!(used.iter().all(|u| *u), "keys spread over every worker");
    shared.workers[0].mark_stuck(0);
    let fallback = shared.route(Target::Key(key)).unwrap().id.index;
    assert_ne!(fallback, 0);
    for _ in 0..20 {
        assert_eq!(
            shared.route(Target::Key(key)).unwrap().id.index,
            fallback,
            "the same fallback each time"
        );
    }
}

#[test]
fn unknown_workers_and_nodes_are_errors() {
    let shared = bare(2, Arc::new(ManualClock::default()));
    assert_eq!(
        shared.route(Target::Worker(2)).err(),
        Some(Error::NoSuchWorker {
            index: 2,
            workers: 2
        })
    );
    assert_eq!(
        shared.route(Target::Node(3)).err(),
        Some(Error::NoSuchNode(3))
    );
    assert!(shared.route(Target::Node(0)).is_ok());
}

#[test]
fn the_least_loaded_of_two_choices_takes_the_lighter_worker() {
    let shared = bare(2, Arc::new(ManualClock::default()));
    let held: Vec<_> = (0..3)
        .map(|_| queue(&shared, 0, Target::LeastLoaded))
        .collect();
    let picks = (0..200)
        .filter(|_| shared.route(Target::LeastLoaded).unwrap().id.index == 1)
        .count();
    assert!(
        picks > 120,
        "every draw that sees both picks the lighter: {picks}"
    );
    drop(held);
}

#[test]
fn work_runs_on_the_worker_its_target_names() {
    let pool = Pool::start(small(3)).unwrap();
    for index in 0..3 {
        let ran_on = pool.submit_and_wait(Target::Worker(index), || async {
            current_worker().map(|w| w.index)
        });
        assert_eq!(ran_on, Ok(Some(index)));
    }
    let first = pool.submit_and_wait(Target::Key(77), || async {
        current_worker().map(|w| w.index)
    });
    let second = pool.submit_and_wait(Target::Key(77), || async {
        current_worker().map(|w| w.index)
    });
    assert_eq!(first, second);
    assert!(pool
        .submit_and_wait(Target::LeastLoaded, || async { 1 })
        .is_ok());
    assert!(pool
        .submit_and_wait(Target::Node(pool.nodes()[0]), || async { 1 })
        .is_ok());
    pool.shutdown_blocking().unwrap();
}

#[test]
fn a_worker_waiting_on_itself_gets_an_error_not_a_deadlock() {
    let pool = Pool::start(small(1)).unwrap();
    let inner = pool.clone();
    let result = pool.submit_and_wait(Target::Worker(0), move || async move {
        (
            block_on(async {}),
            inner.submit_and_wait(Target::Worker(0), || async {}),
        )
    });
    assert_eq!(result, Ok((Err(Error::OnWorker), Err(Error::OnWorker))));
    assert_eq!(
        pool.submit_and_wait(Target::Worker(0), || async { Pool::start(small(1)).err() }),
        Ok(Some(Error::OnWorker))
    );
    pool.shutdown_blocking().unwrap();
}

#[test]
fn a_panic_fails_its_own_task_and_the_worker_goes_on() {
    let pool = Pool::start(small(1)).unwrap();
    let failed = pool.submit_and_wait(Target::Worker(0), || async { panic!("boom") });
    assert!(
        matches!(
            failed,
            Err(Error::Panicked { task, ref message })
                if message == "boom" && task.ends_with("pool/tests.rs")
        ),
        "{failed:?}"
    );
    assert_eq!(
        pool.submit_and_wait(Target::Worker(0), || async { 2 }),
        Ok(2)
    );
    assert_eq!(pool.stats().workers[0].panics, 1);
    pool.shutdown_blocking().unwrap();
}

#[test]
fn admission_waits_for_room_and_never_overfills_a_worker() {
    let pool = Pool::start(Config {
        inbox_items: 2,
        ..small(1)
    })
    .unwrap();
    let gate = Arc::new(Event::new());
    let held: Vec<_> = (0..2)
        .map(|_| {
            let gate = gate.clone();
            block_on(pool.submit(Target::Worker(0), move || async move { gate.wait().await }))
                .unwrap()
                .unwrap()
        })
        .collect();
    let mut third = Box::pin(pool.submit(Target::Worker(0), || async { 3 }));
    assert!(poll_once(third.as_mut()).is_pending(), "the worker is full");
    assert_eq!(pool.stats().workers[0].load, 2);
    gate.set();
    held.into_iter().for_each(|done| done.wait().unwrap());
    let third = block_on(third).unwrap().unwrap();
    assert_eq!(third.wait(), Ok(3));
    pool.shutdown_blocking().unwrap();
}

#[test]
fn a_submissions_bytes_count_against_the_byte_bound() {
    let pool = Pool::start(Config {
        inbox_bytes: 100,
        ..small(1)
    })
    .unwrap();
    let gate = Arc::new(Event::new());
    let big = Submit {
        name: Some("big"),
        bytes: Some(60),
    };
    let first = {
        let gate = gate.clone();
        block_on(pool.submit_with(
            Target::Worker(0),
            big,
            move || async move { gate.wait().await },
        ))
        .unwrap()
        .unwrap()
    };
    let mut second = Box::pin(pool.submit_with(Target::Worker(0), big, || async {}));
    assert!(
        poll_once(second.as_mut()).is_pending(),
        "60 + 60 bytes exceed 100"
    );
    gate.set();
    first.wait().unwrap();
    block_on(second).unwrap().unwrap().wait().unwrap();
    let huge = Submit {
        name: None,
        bytes: Some(10_000),
    };
    let alone = block_on(pool.submit_with(Target::Worker(0), huge, || async { 2 }))
        .unwrap()
        .unwrap();
    assert_eq!(
        alone.wait(),
        Ok(2),
        "a submission larger than the bound still runs alone"
    );
    pool.shutdown_blocking().unwrap();
}

#[test]
fn blocking_code_runs_on_the_blocking_pool_and_is_counted() {
    let pool = Pool::start(small(1)).unwrap();
    let inner = pool.clone();
    let name = pool
        .submit_and_wait(Target::Worker(0), move || async move {
            let done = inner
                .spawn_blocking(|| std::thread::current().name().map(str::to_owned))
                .await?;
            done.await
        })
        .unwrap()
        .unwrap();
    assert!(name.unwrap().contains("blocking"));
    let panicked = block_on(pool.spawn_blocking(|| panic!("sync boom")))
        .unwrap()
        .unwrap()
        .wait();
    assert!(matches!(panicked, Err::<(), _>(Error::Panicked { .. })));
    assert_eq!(pool.stats().blocking_spawned, 2);
    pool.shutdown_blocking().unwrap();
}

#[test]
fn shutdown_finishes_admitted_work_then_refuses_more() {
    let pool = Pool::start(small(2)).unwrap();
    let done = block_on(pool.submit(Target::Worker(1), || async {
        crate::sleep(Duration::from_millis(5)).unwrap().await;
        9
    }))
    .unwrap()
    .unwrap();
    pool.shutdown_blocking().unwrap();
    assert_eq!(done.wait(), Ok(9));
    assert_eq!(
        block_on(pool.submit(Target::Worker(0), || async {}))
            .unwrap()
            .err(),
        Some(Error::ShutDown)
    );
}

#[test]
fn shutdown_past_its_deadline_abandons_what_is_left() {
    let pool = Pool::start(Config {
        shutdown_deadline: Duration::from_millis(20),
        ..small(1)
    })
    .unwrap();
    let never = block_on(pool.submit(Target::Worker(0), std::future::pending::<()>))
        .unwrap()
        .unwrap();
    assert_eq!(pool.shutdown_blocking(), Err(Error::TimedOut));
    assert_eq!(never.wait(), Err(Error::ShutDown));
}

#[test]
fn async_stop_past_its_deadline_abandons_what_is_left() {
    let pool = Pool::start(Config {
        shutdown_deadline: Duration::from_millis(20),
        ..small(1)
    })
    .unwrap();
    let never = block_on(pool.submit(Target::Worker(0), std::future::pending::<()>))
        .unwrap()
        .unwrap();
    assert_eq!(block_on(pool.stop()).unwrap(), Err(Error::TimedOut));
    assert_eq!(never.wait(), Err(Error::ShutDown));
}

#[test]
#[mantra_macros::req_test("defra.node_options.compiled_queries.cache.reopen")]
fn stop_waits_for_a_running_blocking_job_to_drop_what_it_holds() {
    let pool = Pool::start(Config {
        shutdown_deadline: Duration::from_millis(20),
        ..small(1)
    })
    .unwrap();
    let held = Arc::new(());
    let running = Arc::new(Event::new());
    let release = Arc::new(Event::new());
    let job = (
        Arc::clone(&held),
        Arc::clone(&running),
        Arc::clone(&release),
    );
    let done = block_on(pool.spawn_blocking(move || {
        let (held, running, release) = job;
        running.set();
        block_on(release.wait()).unwrap();
        drop(held);
    }))
    .unwrap()
    .unwrap();
    block_on(running.wait()).unwrap();
    assert_eq!(
        block_on(pool.stop()).unwrap(),
        Err(Error::TimedOut),
        "the stop returned while a blocking job still held what it captured"
    );
    release.set();
    block_on(pool.stopped()).unwrap();
    assert_eq!(
        Arc::strong_count(&held),
        1,
        "once stopped, no blocking job holds what it captured"
    );
    assert_eq!(done.wait(), Ok(()));
}

/// A value whose destructor panics. Storing a finished job's value can drop
/// it on the blocking thread itself, when the caller already let its
/// completion go.
struct PanickingDrop;

impl Drop for PanickingDrop {
    fn drop(&mut self) {
        panic!("a destructor that panics");
    }
}

/// A detached blocking job's value is destroyed on the blocking thread. A
/// panic in its destructor stays in the job: the thread still counts itself
/// out, so the pool's stop completes instead of waiting out its deadline.
#[test]
#[mantra_macros::req_test("defra.node_options.compiled_queries.cache.reopen")]
fn a_blocking_jobs_panicking_destructor_does_not_hold_the_stop() {
    // Five seconds, not the default 30: the job waits for one event the test
    // sets at once, so a stop that has to wait it out is the failure this test
    // is for, and no plausible load makes five seconds look like one.
    let pool = Pool::start(Config {
        shutdown_deadline: Duration::from_secs(5),
        ..small(1)
    })
    .unwrap();
    // The job returns only once the completion is gone, so its `send` holds
    // the last reference and the value is destroyed on the blocking thread on
    // every schedule.
    let release = Arc::new(Event::new());
    let waiting = {
        let release = Arc::clone(&release);
        block_on(pool.spawn_blocking(move || {
            block_on(release.wait()).unwrap();
            PanickingDrop
        }))
        .unwrap()
        .unwrap()
    };
    drop(waiting);
    release.set();
    assert_eq!(
        block_on(pool.stop()).unwrap(),
        Ok(()),
        "the blocking thread's exit was lost to a panicking destructor"
    );
}

/// A caller that stops waiting for room in the blocking queue (its task was
/// stopped, its timeout passed) handed the pool no job, so the pool's stop
/// waits for nothing of its: it completes as soon as the queued jobs ran.
#[test]
#[mantra_macros::req_test("defra.node_options.compiled_queries.cache.reopen")]
fn a_submitter_that_stopped_waiting_for_room_does_not_hold_the_stop() {
    let pool = Pool::start(Config {
        blocking_queue: 1,
        shutdown_deadline: Duration::from_secs(5),
        ..small(1)
    })
    .unwrap();
    let running = Arc::new(Event::new());
    let release = Arc::new(Event::new());
    let gate = (Arc::clone(&running), Arc::clone(&release));
    let first = block_on(pool.spawn_blocking(move || {
        let (running, release) = gate;
        running.set();
        block_on(release.wait()).unwrap();
    }))
    .unwrap()
    .unwrap();
    block_on(running.wait()).unwrap();
    let second = block_on(pool.spawn_blocking(|| ())).unwrap().unwrap();
    {
        let mut third = std::pin::pin!(pool.spawn_blocking(|| ()));
        assert!(
            poll_once(third.as_mut()).is_pending(),
            "the queue is full, so the third job waits for room"
        );
    }
    release.set();
    assert_eq!(first.wait(), Ok(()));
    assert_eq!(second.wait(), Ok(()));
    assert_eq!(
        block_on(pool.stop()).unwrap(),
        Ok(()),
        "the stop waited for a submitter that had already gone"
    );
}

#[test]
fn a_one_worker_pool_serves_every_target_and_measures_its_own_polls() {
    let pool = Pool::start(Config {
        stuck_after: Duration::from_millis(1),
        ..small(1)
    })
    .unwrap();
    assert_eq!(pool.workers(), 1);
    assert_eq!(pool.submit_and_wait(Target::Key(5), || async { 5 }), Ok(5));
    assert_eq!(
        pool.submit_and_wait(Target::LeastLoaded, || async { 6 }),
        Ok(6)
    );
    let blocked = pool.submit_and_wait(Target::Worker(0), || async {
        std::thread::sleep(Duration::from_millis(20));
    });
    assert_eq!(blocked, Ok(()));
    pool.shutdown_blocking().unwrap();
    assert!(pool.stats().workers[0].long_polls >= 1);
}

struct Count(AtomicUsize);

impl Wake for Count {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
#[mantra_macros::req_test("defra.node_options.timer_dispatch")]
fn time_queued_before_timer_dispatch_counts_against_the_limit() {
    for local in [true, false] {
        for (start, limit_ns, elapsed, remaining) in [
            (100, 10_000, 4, 6),
            (100, 10_000, 12, 0),
            (100, 0, 0, 0),
            (100, 999, 0, 1),
            (100, 1_000, 0, 1),
            (100, 1_500, 1, 1),
            (u64::MAX - 4, 10_000, 3, 1),
        ] {
            let clock = Arc::new(ManualClock::default());
            clock.advance(start);
            let mut config = small(1);
            config.clock = Some(clock.clone());
            let (pool, mut driver) = Pool::driven(config, Waker::noop().clone()).unwrap();
            let mut timeout = std::pin::pin!(timeout_on(
                Some(&pool),
                Duration::from_nanos(limit_ns),
                std::future::pending::<()>()
            ));
            // The driving thread is itself a worker; submit from another thread
            // to cover admission through the supplied pool's inbox as well.
            let first = if local {
                poll_once(timeout.as_mut())
            } else {
                std::thread::scope(|scope| {
                    scope.spawn(|| poll_once(timeout.as_mut())).join().unwrap()
                })
            };
            assert!(first.is_pending());
            clock.advance(elapsed);
            while driver.turn() > 0 {}
            if remaining > 0 {
                assert_eq!(driver.next_due(), Some(Duration::from_micros(remaining)));
                assert!(poll_once(timeout.as_mut()).is_pending());
                clock.advance(remaining);
                while driver.turn() > 0 {}
            }
            assert_eq!(
                poll_once(timeout.as_mut()),
                Poll::Ready(Err(Error::TimedOut)),
                "local={local}, start={start}, elapsed={elapsed}"
            );
            assert_eq!(driver.next_due(), None);
        }
    }
}
#[test]
fn a_driven_pool_runs_on_the_callers_thread_when_woken() {
    let wakes = Arc::new(Count(AtomicUsize::new(0)));
    let (pool, mut driver) = Pool::driven(small(4), Waker::from(wakes.clone())).unwrap();
    assert_eq!(pool.workers(), 1);
    assert_eq!(driver.turn(), 0);
    let submitter = {
        let pool = pool.clone();
        std::thread::spawn(move || block_on(pool.submit(Target::LeastLoaded, || async { 6 * 7 })))
    };
    let mut done = submitter.join().unwrap().unwrap().unwrap();
    assert_eq!(
        wakes.0.load(Ordering::SeqCst),
        1,
        "the push woke the caller once"
    );
    while driver.turn() > 0 {}
    assert_eq!(poll_once(Pin::new(&mut done)), Poll::Ready(Ok(42)));
    let local = crate::spawn_local(async { 1 }).unwrap();
    while driver.turn() > 0 {}
    assert!(
        local.is_finished(),
        "spawn_local works on the driving thread"
    );
    assert_eq!(
        Pool::driven(small(1), Waker::noop().clone()).err(),
        Some(Error::OnWorker),
        "one thread drives one worker"
    );
    pool.shutdown();
    while driver.turn() > 0 {}
    assert!(driver.finished());
}

#[test]
fn a_thread_driving_its_pool_blocks_on_a_future() {
    std::thread::spawn(|| {
        let (pool, mut driver) = Pool::driven_here(small(1)).unwrap();
        let other = pool.clone();
        let out = driver.block_on(async move {
            crate::sleep(Duration::from_millis(2)).unwrap().await;
            let blocking = other.spawn_blocking(|| 20).await.unwrap().await.unwrap();
            blocking + 1
        });
        assert_eq!(out, Ok(21));
    })
    .join()
    .unwrap();
    let (_pool, mut woken) = Pool::driven(small(1), Waker::noop().clone()).unwrap();
    assert!(
        matches!(woken.block_on(async {}), Err(Error::Config(_))),
        "only a parking driver blocks"
    );
}

#[test]
fn the_hook_is_polled_between_tasks_on_its_worker() {
    struct Counting(Arc<AtomicUsize>);
    impl Hook for Counting {
        fn poll(&mut self, _budget: usize) -> HookProgress {
            self.0.fetch_add(1, Ordering::SeqCst);
            HookProgress::default()
        }
        fn idle(&mut self, _waker: &Waker) {}
    }
    let polls = Arc::new(AtomicUsize::new(0));
    let counted = polls.clone();
    let config = Config {
        hook: Some(Arc::new(move |_| Box::new(Counting(counted.clone())))),
        ..small(1)
    };
    let pool = Pool::start(config).unwrap();
    pool.submit_and_wait(Target::Worker(0), || async {})
        .unwrap();
    assert!(polls.load(Ordering::SeqCst) > 0);
    pool.shutdown_blocking().unwrap();

    let panicking = Config {
        hook: Some(Arc::new(|_| panic!("no queue"))),
        ..small(1)
    };
    assert!(matches!(Pool::start(panicking), Err(Error::Spawn(_))));
}

#[test]
fn a_regolith_io_queue_serves_as_the_hook() {
    let db = Arc::new(regolith::Db::open("hook-pool", regolith::Options::memory()).unwrap());
    let queues = db.clone();
    let config = Config {
        hook: Some(Arc::new(move |_| Box::new(queues.io_queue()))),
        ..small(1)
    };
    let pool = Pool::start(config).unwrap();
    let writer = db.clone();
    let read = pool.submit_and_wait(Target::Worker(0), move || async move {
        writer.put(b"k", b"v").unwrap();
        writer.get(b"k").unwrap().map(|v| v.to_vec())
    });
    assert_eq!(read, Ok(Some(b"v".to_vec())));
    pool.shutdown_blocking().unwrap();
}

#[test]
fn a_driven_pool_whose_hook_factory_panics_is_an_error() {
    std::thread::spawn(|| {
        let config = Config {
            hook: Some(Arc::new(|_| panic!("no queue"))),
            ..small(1)
        };
        assert!(matches!(
            Pool::driven(config, Waker::noop().clone()),
            Err(Error::Spawn(_))
        ));
        assert!(!crate::on_worker(), "nothing was left half made");
    })
    .join()
    .unwrap();
}

#[test]
fn a_submission_is_send_though_the_task_it_builds_is_not() {
    fn send<T>(_: &T)
    where
        T: Send,
    {
    }
    let pool = Pool::start(small(1)).unwrap();
    let submission = pool.submit(Target::LeastLoaded, || async {
        let not_send = std::rc::Rc::new(1);
        crate::yield_now().await;
        *not_send
    });
    send(&submission);
    let done = block_on(submission).unwrap().unwrap();
    assert_eq!(done.wait(), Ok(1));
    pool.shutdown_blocking().unwrap();
}

#[test]
fn the_pool_and_its_handles_cross_threads() {
    fn send_sync<T>()
    where
        T: Send + Sync,
    {
    }
    send_sync::<Pool>();
    send_sync::<Completion<String>>();
    send_sync::<PlacedEnv>();
}

#[cfg(target_os = "linux")]
#[test]
fn every_worker_runs_pinned_where_the_plan_put_it() {
    let allowed = crate::os::current_affinity().unwrap();
    let workers = allowed.len().min(3);
    let pool = Pool::start(Config {
        placement: Placement::Spread,
        ..small(workers)
    })
    .unwrap();
    let mut seen = CpuSet::new();
    for (index, worker) in pool.report().workers.iter().enumerate() {
        let pinning = &worker.placement.pinning;
        assert_eq!(pinning.fell_back, None, "{pinning:?}");
        let planned = CpuSet::parse(pinning.granted.trim_start_matches("CPUs ")).unwrap();
        assert_eq!(planned.len(), 1);
        assert!(allowed.contains(planned.first().unwrap()));
        assert!(
            seen.intersection(&planned).is_empty(),
            "no two workers share a CPU"
        );
        seen.union_with(&planned);
        let (mask, cpu) = pool
            .submit_and_wait(Target::Worker(index), || async {
                (
                    crate::os::current_affinity(),
                    crate::os::system().current_cpu(),
                )
            })
            .unwrap();
        assert_eq!(mask.as_ref(), Some(&planned));
        assert!(planned.contains(cpu.unwrap()));
    }
    assert_eq!(
        pool.stats().workers.iter().map(|w| w.repins).sum::<u64>(),
        0
    );
    pool.shutdown_blocking().unwrap();
}

/// The `Auto` opt-in pins only a pool started on a thread whose CPU set
/// leaves out an online CPU, and then within that set.
#[cfg(target_os = "linux")]
#[test]
fn auto_pins_only_within_a_cpu_set_narrowed_for_it() {
    let allowed = crate::os::current_affinity().unwrap();
    if allowed.len() < 2 {
        return;
    }
    let start = |narrow: bool| {
        std::thread::spawn(move || {
            let mut cpus = crate::os::current_affinity().unwrap();
            if narrow {
                let last = cpus.iter().last().unwrap();
                cpus.remove_all(&std::iter::once(last).collect());
                crate::os::set_current_affinity(&cpus).unwrap();
            }
            let narrowed = Topology::detect().narrowed;
            let pool = Pool::start(Config {
                placement: Placement::Auto,
                ..small(2)
            })
            .unwrap();
            let report = pool.report().clone();
            pool.shutdown_blocking().unwrap();
            (narrowed, cpus, report)
        })
        .join()
        .unwrap()
    };
    let (narrowed, _, shared) = start(false);
    if !narrowed {
        assert!(
            shared
                .workers
                .iter()
                .all(|worker| worker.placement.pinning.granted == "unpinned"),
            "a process on every online CPU pins nothing: {shared}"
        );
    }
    let (narrowed, cpus, given) = start(true);
    assert!(narrowed);
    for worker in &given.workers {
        let pinning = &worker.placement.pinning;
        let pinned = CpuSet::parse(pinning.granted.trim_start_matches("CPUs ")).unwrap();
        assert!(
            !pinned.is_empty() && pinned.iter().all(|cpu| cpus.contains(cpu)),
            "pinned within {cpus}: {given}"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn compaction_and_edge_threads_run_on_the_spare_cpus() {
    let allowed = crate::os::current_affinity().unwrap();
    if allowed.len() < 2 {
        return;
    }
    let pool = Pool::start(Config {
        placement: Placement::Spread,
        ..small(1)
    })
    .unwrap();
    let env = pool.env(regolith::env::std_env());
    let (sender, done) = crate::completion::channel();
    let thread = env
        .spawn(
            "regolith-compaction-0",
            Box::new(move || sender.send(crate::os::current_affinity())),
        )
        .unwrap();
    thread.join();
    let mask = done.wait().unwrap().unwrap();
    let pinning = &pool.report().workers[0].placement.pinning;
    let worker = CpuSet::parse(pinning.granted.trim_start_matches("CPUs ")).unwrap();
    assert!(
        mask.intersection(&worker).is_empty(),
        "compaction stays off the worker's CPU: {mask} vs {worker}"
    );
    assert!(
        env.now_micros().is_some(),
        "other calls reach the wrapped env"
    );
    let edge = std::thread::spawn({
        let pool = pool.clone();
        move || pool.place_current_thread(ThreadClass::Edge)
    })
    .join()
    .unwrap();
    assert_eq!(edge.pinning.fell_back, None, "{edge:?}");
    pool.shutdown_blocking().unwrap();
}

#[test]
fn a_submission_that_may_not_wait_is_refused_while_its_worker_is_full() {
    let pool = Pool::start(Config {
        inbox_items: 1,
        ..small(1)
    })
    .unwrap();
    let gate = Arc::new(Event::new());
    let held = gate.clone();
    let first = pool
        .try_submit_with(Target::Worker(0), Submit::default(), move || async move {
            held.wait().await;
            1
        })
        .unwrap();
    assert_eq!(
        pool.try_submit_with(Target::Worker(0), Submit::default(), || async { 2 })
            .err(),
        Some(Error::Full),
        "the one admission is held by the running job"
    );
    gate.set();
    assert_eq!(first.wait(), Ok(1));
    assert_eq!(
        pool.submit_and_wait(Target::Worker(0), || async { 3 }),
        Ok(3),
        "a refused submission leaves nothing behind"
    );
    pool.shutdown_blocking().unwrap();
}

#[test]
fn unnamed_submissions_attribute_panics_to_the_caller_file() {
    let pool = Pool::start(small(1)).unwrap();
    let here = file!();
    let assert_caller = |label: &str, result: crate::Result<()>| match result {
        Err(Error::Panicked { task, message }) => {
            assert_eq!(message, label);
            assert_eq!(
                task, here,
                "{label} reported {task} instead of caller {here}"
            );
        }
        other => panic!("{label}: expected panic, got {other:?}"),
    };

    let via_submit = block_on(async {
        pool.submit(Target::Worker(0), || async { panic!("submit") })
            .await
            .unwrap()
            .await
    })
    .unwrap();
    assert_caller("submit", via_submit);

    let via_submit_with = block_on(async {
        pool.submit_with(Target::Worker(0), Submit::default(), || async {
            panic!("submit_with")
        })
        .await
        .unwrap()
        .await
    })
    .unwrap();
    assert_caller("submit_with", via_submit_with);

    let via_try_submit_with = pool
        .try_submit_with(Target::Worker(0), Submit::default(), || async {
            panic!("try_submit_with")
        })
        .unwrap()
        .wait();
    assert_caller("try_submit_with", via_try_submit_with);

    let via_submit_and_wait =
        pool.submit_and_wait(Target::Worker(0), || async { panic!("submit_and_wait") });
    assert_caller("submit_and_wait", via_submit_and_wait);

    let via_submit_now =
        super::detached::submit_now(&pool, Target::Worker(0), Submit::default(), || async {
            panic!("submit_now")
        })
        .unwrap()
        .wait();
    assert_caller("submit_now", via_submit_now);

    let explicit = pool
        .try_submit_with(
            Target::Worker(0),
            Submit {
                name: Some("explicit-task"),
                bytes: None,
            },
            || async { panic!("named") },
        )
        .unwrap()
        .wait();
    assert!(
        matches!(
            explicit,
            Err(Error::Panicked {
                task: "explicit-task",
                ..
            })
        ),
        "{explicit:?}"
    );

    pool.shutdown_blocking().unwrap();
}

/// A thread a real-time worker starts has its policy; placed at a nice
/// priority it must leave it, or it runs at the workers' own priority.
/// Needs the right to set real time (root or `CAP_SYS_NICE`).
#[cfg(target_os = "linux")]
#[test]
fn a_thread_a_real_time_worker_starts_is_placed_off_real_time() {
    use crate::os::Scheduling;

    let pool = Pool::start(small(1)).unwrap();
    let granted = pool.report().workers[0].placement.priority.granted.clone();
    if !granted.starts_with("SCHED_RR") {
        println!("SKIPPED: real time is not granted here (worker runs at {granted})");
        return;
    }
    for (class, nice) in [(ThreadClass::Periodic, 5), (ThreadClass::IndexMerge, 10)] {
        let placing = pool.clone();
        let started = pool
            .submit_and_wait(Target::Worker(0), move || async move {
                std::thread::spawn(move || {
                    let before = crate::os::system().scheduling().unwrap();
                    placing.place_current_thread(class);
                    (before, crate::os::system().scheduling().unwrap())
                })
            })
            .unwrap();
        let (before, after) = started.join().unwrap();
        assert!(matches!(before, Scheduling::RealTime { .. }), "{before:?}");
        assert_eq!(after, Scheduling::Nice(nice), "{class:?}");
    }
    pool.shutdown_blocking().unwrap();
}

/// A thread a pinned worker starts has the worker's one CPU. Placed for an
/// index merge it takes all the pool's CPUs at nice 10; the other classes
/// keep to the CPUs no worker sits on.
#[cfg(target_os = "linux")]
#[test]
fn an_index_merge_thread_takes_every_cpu_of_the_pool() {
    use crate::os::Scheduling;

    let pool = Pool::start(Config {
        placement: Placement::Spread,
        ..small(2)
    })
    .unwrap();
    let mut workers = CpuSet::new();
    for worker in &pool.report().workers {
        let granted = worker.placement.pinning.granted.clone();
        match CpuSet::parse(granted.trim_start_matches("CPUs ")) {
            Ok(cpus) => workers.union_with(&cpus),
            Err(_) => {
                println!("SKIPPED: the workers are not pinned here ({granted})");
                return;
            }
        }
    }
    let placed = |class| {
        let placing = pool.clone();
        let started = pool
            .submit_and_wait(Target::Worker(0), move || async move {
                std::thread::spawn(move || {
                    placing.place_current_thread(class);
                    let os = crate::os::system();
                    (os.thread_affinity().unwrap(), os.scheduling().unwrap())
                })
            })
            .unwrap();
        started.join().unwrap()
    };
    // Periodic jobs take each NUMA node's spare CPUs in turn.
    let mut periodic = CpuSet::new();
    for _ in 0..crate::os::current_affinity().unwrap().len() {
        let (spare, at) = placed(ThreadClass::Periodic);
        assert_eq!(at, Scheduling::Nice(5));
        periodic.union_with(&spare);
    }
    let (merge, merge_at) = placed(ThreadClass::IndexMerge);
    if !periodic.intersection(&workers).is_empty() {
        println!("SKIPPED: no CPU is spare here ({periodic} beside workers on {workers})");
        return;
    }
    let mut held = workers.clone();
    held.union_with(&periodic);
    assert_eq!(merge, held);
    assert_eq!(merge_at, Scheduling::Nice(10));
    pool.shutdown_blocking().unwrap();
}
