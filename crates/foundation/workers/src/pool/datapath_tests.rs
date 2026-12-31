//! The pool's API for the data path: spawning from anywhere, background work,
//! deadlines a `Send` future can carry, a monitor driven from outside, and
//! each worker's context switches.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use regolith::sync::SegQueue;

use crate::{Config, Error, Pool, Target};

const DEADLINE: Duration = Duration::from_secs(60);

fn pool(workers: usize) -> Pool {
    Pool::start(Config::unplaced(workers)).unwrap()
}

#[test]
fn spawn_runs_on_the_calling_worker_or_on_the_named_pool() {
    let pool = pool(2);
    let off = crate::spawn(Some(&pool), "off", || async { crate::current_worker() })
        .unwrap()
        .wait_timeout(DEADLINE)
        .unwrap();
    assert!(off.is_some(), "off a worker it runs on the named pool");

    let (outer, inner) = pool
        .submit_and_wait(Target::Worker(1), || async {
            let inner = crate::spawn(None, "on", || async { crate::current_worker() })
                .unwrap()
                .await
                .unwrap();
            (crate::current_worker(), inner)
        })
        .unwrap();
    assert_eq!(outer, inner, "on a worker it stays on that worker");
    pool.shutdown_blocking().unwrap();
}

#[test]
fn a_non_waiting_submission_is_refused_when_the_worker_is_full() {
    let pool = Pool::start(Config {
        inbox_items: 1,
        ..Config::unplaced(1)
    })
    .unwrap();
    let release = Arc::new(regolith::sync::Event::new());
    let held = Arc::clone(&release);
    let first = crate::block_on(pool.submit(Target::Worker(0), move || async move {
        held.wait().await;
    }))
    .unwrap()
    .unwrap();
    let refused = pool.try_submit_with(Target::Worker(0), crate::Submit::default(), || async {});
    assert!(matches!(refused, Err(Error::Full)));
    release.set();
    first.wait_timeout(DEADLINE).unwrap();
    pool.shutdown_blocking().unwrap();
}

#[test]
fn a_timeout_ends_a_wait_that_runs_past_it_and_passes_one_that_does_not() {
    let pool = pool(1);
    let (late, early) = pool
        .submit_and_wait(Target::Worker(0), || async {
            let late = crate::timeout(Duration::from_millis(5), std::future::pending::<()>()).await;
            let early = crate::timeout(DEADLINE, async { 7 }).await;
            (late, early)
        })
        .unwrap();
    assert_eq!(late, Err(Error::TimedOut));
    assert_eq!(early, Ok(7));
    // Off every worker the timer is the fallback pool's.
    assert_eq!(
        crate::block_on(crate::timeout(
            Duration::from_millis(5),
            std::future::pending::<()>()
        ))
        .unwrap(),
        Err(Error::TimedOut)
    );
    pool.shutdown_blocking().unwrap();
}

/// An answer that comes at the second poll, so its deadline has a timer.
async fn seven_after_a_wait() -> u32 {
    crate::yield_now().await;
    7
}

#[test]
fn a_met_deadline_leaves_no_timer_behind() {
    let pool = pool(1);
    let cleared = pool
        .submit_and_wait(Target::Worker(0), || async {
            // The worker's own timers, such as its periodic recheck.
            let own = crate::worker::pending_timers();
            for _ in 0..1_000 {
                assert_eq!(crate::timeout(DEADLINE, seven_after_a_wait()).await, Ok(7));
            }
            // Yielding lets every timer task run: one that outlived its
            // deadline sets its timer then, one that ended does not.
            for _ in 0..100 {
                crate::yield_now().await;
            }
            crate::worker::pending_timers() <= own
        })
        .unwrap();
    assert!(cleared, "met deadlines still hold their timers");
    pool.shutdown_blocking().unwrap();
}

/// How many places are held on a pool of one worker once every timer whose
/// waiter is gone has ended.
fn places_held(pool: &Pool) -> usize {
    let shared = Arc::clone(&pool.handle.shared);
    pool.submit_and_wait(Target::Worker(0), move || async move {
        for _ in 0..100 {
            crate::yield_now().await;
        }
        // This job holds one itself.
        shared.workers[0].load() - 1
    })
    .unwrap()
}

#[test]
fn met_deadlines_off_the_pool_give_their_places_back() {
    let pool = pool(1);
    for _ in 0..100 {
        let ready = crate::timeout_on(Some(&pool), DEADLINE, async { 7 });
        assert_eq!(crate::block_on(ready).unwrap(), Ok(7));
    }
    assert_eq!(places_held(&pool), 0, "a wait that never had to wait");
    for _ in 0..100 {
        let waits = crate::timeout_on(Some(&pool), DEADLINE, seven_after_a_wait());
        assert_eq!(crate::block_on(waits).unwrap(), Ok(7));
    }
    assert_eq!(places_held(&pool), 0, "a deadline that was met");
    pool.shutdown_blocking().unwrap();
}

/// Runs `wait` on a thread of its own, so a wait that never ends fails the
/// test instead of hanging it.
fn ends<T, F>(wait: F) -> T
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || sender.send(wait()));
    receiver
        .recv_timeout(DEADLINE)
        .expect("the wait never ended")
}

#[test]
fn a_deadline_ends_a_wait_for_work_that_fills_its_pool() {
    let pool = Pool::start(Config {
        inbox_items: 1,
        ..Config::unplaced(1)
    })
    .unwrap();
    let on = pool.clone();
    let answer = ends(move || {
        crate::block_on(crate::timeout_on(
            Some(&on),
            Duration::from_millis(20),
            async {
                on.submit(Target::LeastLoaded, std::future::pending::<()>)
                    .await?
                    .await
            },
        ))
        .unwrap()
    });
    assert_eq!(answer, Err(Error::TimedOut));
    pool.handle.shared.workers[0].abandon();
}

#[test]
fn a_limit_counts_the_future_s_first_poll() {
    let clock = Arc::new(crate::clock::ManualClock::default());
    let pool = Pool::start(Config {
        clock: Some(clock.clone()),
        ..Config::unplaced(1)
    })
    .unwrap();
    let limit = Duration::from_secs(5);
    let on = pool.clone();
    // The clock stands still after the first poll, so a limit that started
    // there would never pass.
    let answer = ends(move || {
        crate::block_on(crate::timeout_on(Some(&on), limit, async move {
            clock.advance(crate::worker::micros(limit));
            std::future::pending::<()>().await
        }))
        .unwrap()
    });
    assert_eq!(answer, Err(Error::TimedOut));
    pool.shutdown_blocking().unwrap();
}

#[test]
fn background_work_stops_when_aborted_and_does_not_hold_up_shutdown() {
    let pool = pool(1);
    let ticks = Arc::new(SegQueue::new());
    let seen = Arc::clone(&ticks);
    let work = crate::spawn_background(Some(&pool), "ticks", move || async move {
        let _ = crate::every(Duration::from_millis(1), || {
            seen.push(());
            async {}
        })
        .await;
    });
    let started = Instant::now();
    while ticks.is_empty() {
        assert!(
            started.elapsed() < DEADLINE,
            "the background work never ran"
        );
        std::thread::yield_now();
    }
    work.abort();
    assert_eq!(crate::block_on_timeout(work, DEADLINE).unwrap(), Ok(()));

    let forever = crate::spawn_background(Some(&pool), "forever", std::future::pending);
    pool.shutdown_blocking().unwrap();
    assert!(crate::block_on_timeout(forever, DEADLINE).unwrap().is_err());

    let refused = crate::spawn_background(Some(&pool), "late", || async {});
    assert!(refused.is_finished());
    assert_eq!(crate::block_on(refused).unwrap(), Err(Error::ShutDown));
}

#[test]
fn a_monitor_driven_from_outside_finds_a_stuck_worker_and_ends_with_the_pool() {
    let monitors = Arc::new(SegQueue::new());
    let given = Arc::clone(&monitors);
    let pool = Pool::start(Config {
        stuck_after: Duration::from_millis(5),
        monitor: Some(Arc::new(move |monitor: crate::Monitor| given.push(monitor))),
        ..Config::unplaced(2)
    })
    .unwrap();
    let monitor = monitors
        .pop()
        .expect("the driver is handed the monitor at start");
    assert_eq!(monitor.scan(), Some(0));

    let release = Arc::new(AtomicBool::new(false));
    let held = Arc::clone(&release);
    let stuck = crate::block_on(pool.submit(Target::Worker(0), move || async move {
        // A poll that never yields: what the monitor exists to find.
        while !held.load(Ordering::Acquire) {
            std::hint::spin_loop();
        }
    }))
    .unwrap()
    .unwrap();
    let started = Instant::now();
    while monitor.scan() != Some(1) {
        assert!(
            started.elapsed() < DEADLINE,
            "the stuck worker was never found"
        );
        std::thread::yield_now();
    }
    release.store(true, Ordering::Release);
    stuck.wait_timeout(DEADLINE).unwrap();
    assert!(pool.stats().workers[0].long_polls >= 1);

    pool.shutdown_blocking().unwrap();
    assert_eq!(
        monitor.scan(),
        None,
        "the driver stops once the pool has stopped"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn each_workers_context_switches_are_counted() {
    let pool = pool(1);
    // An idle worker spins and need not switch at all: a sleep on it makes
    // one switch the count must show.
    pool.submit_and_wait(Target::Worker(0), || async {
        std::thread::sleep(Duration::from_millis(1));
    })
    .unwrap();
    let switches = pool.stats().workers[0]
        .switches
        .expect("Linux reports each thread's context switches");
    assert!(switches.voluntary + switches.involuntary > 0);
    pool.shutdown_blocking().unwrap();
}

#[test]
fn stop_drains_then_answers_and_refuses_on_a_worker() {
    let pool = pool(1);
    let inner = pool.clone();
    let on_worker = pool
        .submit_and_wait(Target::Worker(0), move || async move { inner.stop().await })
        .unwrap();
    assert_eq!(on_worker, Err(Error::OnWorker));
    assert_eq!(crate::block_on(pool.stop()).unwrap(), Ok(()));
}

/// A pool that has rested, then gets work: the monitor must see the poll that
/// carries it. A pool at rest runs no poll, and its monitor waits for one
/// rather than scanning every period.
#[test]
fn a_worker_picks_up_work_promptly_after_the_pool_has_rested() {
    let monitors = Arc::new(SegQueue::new());
    let given = Arc::clone(&monitors);
    let pool = Pool::start(Config {
        // Long enough that a scan at the period cannot find the work by
        // accident within the wait below.
        stuck_after: Duration::from_secs(30),
        monitor: Some(Arc::new(move |monitor: crate::Monitor| given.push(monitor))),
        ..Config::unplaced(2)
    })
    .unwrap();
    let monitor = monitors.pop().expect("the driver is handed the monitor");
    // Let both workers come to rest: no poll is running.
    let quiet = Instant::now();
    while monitor.has_work() && quiet.elapsed() < DEADLINE {
        std::thread::yield_now();
    }
    assert!(!monitor.has_work(), "the pool never came to rest");

    // Work submitted from rest is seen and run: the monitor is woken by the
    // first poll and the task completes.
    let started = Instant::now();
    assert_eq!(
        pool.submit_and_wait(Target::LeastLoaded, || async { 7 }),
        Ok(7)
    );
    assert!(
        started.elapsed() < DEADLINE,
        "work submitted to a rested pool was not picked up"
    );
    pool.shutdown_blocking().unwrap();
}

/// A pool whose last turn polled no task does not spin before parking, and is
/// still woken by a submission after that rest.
#[test]
fn a_wake_that_brought_no_work_still_parks_and_later_work_runs() {
    let pool = pool(2);
    // The pool's own timers (the recheck, the monitor's waits) wake the
    // workers with no task to poll; if any of those left a worker spinning
    // or parked without a wake path, this submission would not run.
    std::thread::sleep(Duration::from_millis(50));
    let started = Instant::now();
    assert_eq!(
        pool.submit_and_wait(Target::Worker(0), || async { 3 }),
        Ok(3)
    );
    assert_eq!(
        pool.submit_and_wait(Target::Worker(1), || async { 4 }),
        Ok(4)
    );
    assert!(started.elapsed() < DEADLINE);
    pool.shutdown_blocking().unwrap();
}
