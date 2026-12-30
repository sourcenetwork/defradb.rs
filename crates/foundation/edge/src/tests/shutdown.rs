use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use super::{poll_once, runtime, runtime_with, set_soon, single_threaded, stuck, DropFlag};
use crate::{EdgeConfig, EdgeError};

#[test]
fn shutdown_stops_accepting_drains_then_stops_the_rest() {
    let runtime = runtime_with(EdgeConfig {
        drain: Duration::from_millis(100),
        ..EdgeConfig::default()
    });
    let edge = runtime.edge().clone();

    let finished = Arc::new(AtomicBool::new(false));
    let watcher = edge.clone();
    let finishing = Arc::clone(&finished);
    drop(edge.spawn(async move {
        watcher.closing().await;
        finishing.store(true, Ordering::SeqCst);
    }));
    let (flag, stopped) = DropFlag::new();
    let (_hold, stuck) = stuck();
    drop(edge.spawn(async move {
        let _flag = flag;
        stuck.await
    }));

    let drained = runtime.shutdown().unwrap();

    // Stop accepting woke the closing watcher, which finished within the
    // drain; the stuck task outlived the drain, so it counts as remaining,
    // and the shutdown then dropped it without anything waking it.
    assert_eq!(drained.remaining, 1);
    assert!(finished.load(Ordering::SeqCst));
    assert!(
        set_soon(&stopped),
        "the stuck task is dropped by the shutdown"
    );
    assert!(edge.is_closed());
    assert_eq!(
        poll_once(edge.spawn(async { 1 })),
        Poll::Ready(Err(EdgeError::Closed))
    );
    assert_eq!(edge.block_on(async { 1 }), Err(EdgeError::Closed));
    assert_eq!(edge.stats().refused, 2);
}

struct ShutdownAnswer {
    drained: crate::Result<crate::Drained>,
    finished: bool,
    elapsed: Duration,
}

struct HeldJob {
    release: DropFlag,
    finished: Arc<AtomicBool>,
    answer: nuclei::sync::oneshot::Receiver<ShutdownAnswer>,
}

fn shutdown_with_running_job(stop: Duration) -> HeldJob {
    use std::time::Instant;

    let runtime = runtime_with(EdgeConfig {
        drain: Duration::from_millis(10),
        stop,
        ..EdgeConfig::default()
    });
    let edge = runtime.edge().clone();
    let (release, released) = DropFlag::new();
    let started = Arc::new(AtomicBool::new(false));
    let entered = Arc::clone(&started);
    let finished = Arc::new(AtomicBool::new(false));
    let completed = Arc::clone(&finished);
    let _job = edge.spawn_blocking(move || {
        entered.store(true, Ordering::SeqCst);
        if set_soon(&released) {
            completed.store(true, Ordering::SeqCst);
        }
    });
    assert!(set_soon(&started), "blocking job did not start");

    let (reply, answer) = nuclei::sync::oneshot::channel();
    let returning = Arc::clone(&finished);
    std::thread::spawn(move || {
        let start = Instant::now();
        let drained = runtime.shutdown();
        let _ = reply.send(ShutdownAnswer {
            drained,
            finished: returning.load(Ordering::SeqCst),
            elapsed: start.elapsed(),
        });
    });

    let deadline = Instant::now() + Duration::from_secs(2);
    while !edge.shared.is_stopped() {
        assert!(Instant::now() < deadline, "shutdown did not enter stop");
        std::thread::yield_now();
    }
    HeldJob {
        release,
        finished,
        answer,
    }
}

fn answer_within(
    answer: &mut nuclei::sync::oneshot::Receiver<ShutdownAnswer>,
    within: Duration,
) -> Option<ShutdownAnswer> {
    match workers::block_on_timeout(answer, within) {
        Ok(result) => Some(result.expect("shutdown thread dropped its answer")),
        Err(workers::Error::TimedOut) => None,
        Err(error) => panic!("could not wait for shutdown: {error}"),
    }
}

#[test]
#[mantra_macros::req_test("defra.node_options.blocking_grace")]
fn shutdown_waits_for_a_blocking_job_released_during_stop() {
    let mut job = shutdown_with_running_job(Duration::from_secs(4));
    assert!(
        answer_within(&mut job.answer, Duration::from_millis(100)).is_none(),
        "shutdown returned while the job was held during stop"
    );
    drop(job.release);
    let result = answer_within(&mut job.answer, Duration::from_secs(2))
        .expect("shutdown ignored job completion");
    assert!(result.finished, "shutdown returned before job completion");
    assert_eq!(result.drained.unwrap().remaining, 1);
}

#[test]
#[mantra_macros::req_test("defra.node_options.blocking_grace")]
fn shutdown_returns_with_a_blocking_job_still_running_after_stop_grace() {
    let grace = Duration::from_millis(200);
    let mut job = shutdown_with_running_job(grace);
    let result = answer_within(&mut job.answer, Duration::from_secs(2))
        .expect("shutdown waited beyond stop grace");
    assert!(result.elapsed >= grace, "shutdown skipped stop grace");
    assert!(!result.finished);
    assert_eq!(result.drained.unwrap().remaining, 1);
    drop(job.release);
    assert!(set_soon(&job.finished), "job did not finish after release");
}

#[test]
fn shutdown_inside_another_runtime_waits_until_the_runtime_is_gone() {
    let runtime = runtime();
    let edge = runtime.edge().clone();
    let other = single_threaded();

    let outcome = other.block_on(async move { runtime.shutdown() });

    assert!(outcome.unwrap().is_complete());
    assert!(edge.is_closed());
}

#[test]
fn dropping_the_runtime_inside_an_async_context_is_safe() {
    let runtime = runtime();
    let edge = runtime.edge().clone();
    let current = single_threaded();

    current.block_on(async move { drop(runtime) });

    assert!(edge.is_closed());
}

#[test]
fn an_awaited_shutdown_completes_once_the_runtime_is_gone() {
    let runtime = runtime();
    let current = single_threaded();

    let drained = current.block_on(runtime.shutdown_async()).unwrap();

    assert!(drained.is_complete());
}
