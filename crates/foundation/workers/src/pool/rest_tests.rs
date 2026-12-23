//! A pool at rest: its monitor waits for a poll instead of scanning on a
//! timer, so every poll that can block must wake it. Each case lets the
//! monitor come to rest, then blocks one worker in a poll nothing else
//! announces, and waits for the monitor to report it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::Waker;
use std::time::{Duration, Instant};

use crate::hook::{Hook, HookProgress};
use crate::{Config, Pool, Target, WorkerId, WorkerStats};

/// Long enough for the monitor to scan the poll that set things up and come
/// back to rest before the blocking poll starts.
const REST: Duration = Duration::from_millis(200);
/// How long a found poll may take to be reported: a scan period past the
/// limit, with room for a loaded machine.
const FOUND_WITHIN: Duration = Duration::from_secs(5);
/// A blocking poll gives up after this even if never released.
const GIVE_UP: Duration = Duration::from_secs(30);

fn resting_pool(hook: Option<crate::HookFactory>) -> Pool {
    Pool::start(Config {
        stuck_after: Duration::from_millis(10),
        hook,
        ..Config::unplaced(2)
    })
    .unwrap()
}

/// Spins on the calling thread until `release` is set: a poll that never
/// yields, what the monitor exists to find.
fn block_until(release: &AtomicBool) {
    let started = Instant::now();
    while !release.load(Ordering::Acquire) && started.elapsed() < GIVE_UP {
        std::hint::spin_loop();
    }
}

/// What a worker's stats must show for [`reported`] to find it.
trait FoundStats: Fn(&WorkerStats) -> bool {}

impl<CallbackImplementation> FoundStats for CallbackImplementation where
    CallbackImplementation: Fn(&WorkerStats) -> bool + ?Sized
{
}

/// Waits up to [`FOUND_WITHIN`] for some worker's stats to show `found`.
fn reported(pool: &Pool, found: impl FoundStats) -> bool {
    let started = Instant::now();
    while started.elapsed() < FOUND_WITHIN {
        if pool.stats().workers.iter().any(&found) {
            return true;
        }
        std::thread::yield_now();
    }
    false
}

#[test]
fn a_daemon_that_blocks_while_the_pool_rests_is_found() {
    let pool = resting_pool(None);
    let release = Arc::new(AtomicBool::new(false));
    let held = Arc::clone(&release);
    pool.submit_and_wait(Target::Worker(1), move || async move {
        // The transaction owner's actor is such a daemon.
        crate::spawn_daemon(async move {
            crate::sleep(REST).unwrap().await;
            block_until(&held);
        })
        .unwrap();
    })
    .unwrap();
    let found = reported(&pool, |stats| stats.long_polls >= 1);
    release.store(true, Ordering::Release);
    assert!(
        found,
        "a daemon blocked while the pool rested was never found"
    );
    pool.shutdown_blocking().unwrap();
}

#[test]
fn a_background_job_that_blocks_while_the_pool_rests_is_found() {
    let pool = resting_pool(None);
    let release = Arc::new(AtomicBool::new(false));
    let held = Arc::clone(&release);
    let job = crate::spawn_background(Some(&pool), "blocker", move || async move {
        crate::sleep(REST).unwrap().await;
        block_until(&held);
    });
    let found = reported(&pool, |stats| stats.long_polls >= 1);
    release.store(true, Ordering::Release);
    assert!(
        found,
        "a background job blocked while the pool rested was never found"
    );
    job.abort();
    pool.shutdown_blocking().unwrap();
}

/// A hook that takes on work, reports it owed until [`REST`] has passed,
/// then runs it in one poll that does not return until released.
struct OwesThenBlocks {
    since: Option<Instant>,
    blocked: bool,
    release: Arc<AtomicBool>,
}

impl Hook for OwesThenBlocks {
    fn poll(&mut self, _budget: usize) -> HookProgress {
        let since = *self.since.get_or_insert_with(Instant::now);
        if self.blocked {
            return HookProgress::default();
        }
        let waited = since.elapsed();
        if waited < REST {
            return HookProgress {
                more: true,
                wake_in: Some(REST - waited),
                ..HookProgress::default()
            };
        }
        self.blocked = true;
        block_until(&self.release);
        HookProgress::default()
    }

    fn idle(&mut self, _waker: &Waker) {}
}

/// A hook that never has work.
struct Quiet;

impl Hook for Quiet {
    fn poll(&mut self, _budget: usize) -> HookProgress {
        HookProgress::default()
    }

    fn idle(&mut self, _waker: &Waker) {}
}

#[test]
fn a_hook_poll_that_blocks_on_owed_work_while_the_pool_rests_is_found() {
    let release = Arc::new(AtomicBool::new(false));
    let held = Arc::clone(&release);
    let hook: crate::HookFactory = Arc::new(move |id: WorkerId| -> Box<dyn Hook> {
        if id.index == 1 {
            Box::new(OwesThenBlocks {
                since: None,
                blocked: false,
                release: Arc::clone(&held),
            })
        } else {
            Box::new(Quiet)
        }
    });
    let pool = resting_pool(Some(hook));
    let found = reported(&pool, |stats| stats.long_hook_polls >= 1);
    release.store(true, Ordering::Release);
    assert!(
        found,
        "a hook poll blocked on owed work while the pool rested was never found"
    );
    pool.shutdown_blocking().unwrap();
}
