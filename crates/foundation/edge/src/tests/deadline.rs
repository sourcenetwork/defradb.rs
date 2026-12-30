use std::future::pending;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{sync_channel, RecvTimeoutError, SyncSender, TryRecvError};
use std::task::Poll;
use std::time::Duration;

use super::{poll_once, runtime, runtime_with, stuck, DropFlag};
use crate::{EdgeConfig, EdgeError};

#[test]
fn a_completion_past_its_deadline_reports_it_and_stops_the_work() {
    let runtime = runtime();
    let edge = runtime.edge().clone();
    let (flag, stopped) = DropFlag::new();
    let limit = Duration::from_millis(20);

    let task = edge
        .spawn(async move {
            let _flag = flag;
            pending::<()>().await
        })
        .within(limit);

    assert_eq!(
        edge.block_on(task).unwrap(),
        Err(EdgeError::Deadline(limit))
    );
    assert_eq!(edge.stats().deadlines, 1);
    // The drain completes only once the stopped task released its admission.
    assert!(runtime.shutdown().unwrap().is_complete());
    assert!(stopped.load(Ordering::SeqCst));
}

#[test]
#[mantra_macros::req_test("defra.node_options.blocking_deadline")]
fn late_blocking_value_is_disposed_once() {
    const WAIT: Duration = Duration::from_secs(5);

    #[derive(Debug, PartialEq, Eq)]
    enum Event {
        Entered,
        Completed,
        Dropped,
    }

    #[derive(Debug)]
    struct Value(SyncSender<Event>);

    impl Drop for Value {
        fn drop(&mut self) {
            let _ = self.0.try_send(Event::Dropped);
        }
    }

    let runtime = runtime();
    let edge = runtime.edge();
    let (send, events) = sync_channel(3);
    let (release, held) = sync_channel::<()>(1);
    let limit = Duration::ZERO;
    let mut task = edge
        .spawn_blocking(move || {
            send.try_send(Event::Entered).unwrap();
            // Dropping the only sender releases the callback even on unwind.
            assert_eq!(held.recv_timeout(WAIT), Err(RecvTimeoutError::Disconnected));
            send.try_send(Event::Completed).unwrap();
            Value(send)
        })
        .within(limit);

    assert_eq!(events.recv_timeout(WAIT), Ok(Event::Entered));
    assert_eq!(
        edge.block_on(&mut task).unwrap().unwrap_err(),
        EdgeError::Deadline(limit)
    );
    drop(task);
    assert_eq!(edge.stats().in_flight, 1);
    assert_eq!(events.try_recv(), Err(TryRecvError::Empty));

    drop(release);
    assert_eq!(events.recv_timeout(WAIT), Ok(Event::Completed));
    assert_eq!(events.recv_timeout(WAIT), Ok(Event::Dropped));
    assert_eq!(
        events.recv_timeout(WAIT),
        Err(RecvTimeoutError::Disconnected)
    );
    assert_eq!(edge.stats().in_flight, 0);

    let (send, events) = sync_channel(1);
    let in_time = edge.spawn_blocking(move || Value(send)).within(WAIT);
    let value = edge.block_on(in_time).unwrap().unwrap();
    assert_eq!(events.try_recv(), Err(TryRecvError::Empty));
    drop(value);
    assert_eq!(events.try_recv(), Ok(Event::Dropped));
}

#[test]
fn every_completion_carries_the_configured_deadline_by_default() {
    let limit = Duration::from_millis(20);
    let runtime = runtime_with(EdgeConfig {
        deadline: limit,
        ..EdgeConfig::default()
    });
    let edge = runtime.edge().clone();

    let task = edge.spawn(pending::<()>());

    assert_eq!(edge.deadline(), limit);
    assert_eq!(
        edge.block_on(task).unwrap(),
        Err(EdgeError::Deadline(limit))
    );
}

#[test]
fn a_timeout_gives_the_value_in_time_and_the_deadline_otherwise() {
    let runtime = runtime();
    let edge = runtime.edge().clone();
    let limit = Duration::from_millis(20);

    let in_time = edge.block_on(edge.timeout(limit, async { 3 })).unwrap();
    let too_late = edge
        .block_on(edge.timeout(limit, pending::<u32>()))
        .unwrap();

    assert_eq!(in_time, Ok(3));
    assert_eq!(too_late, Err(EdgeError::Deadline(limit)));
}

#[test]
fn a_completion_with_no_deadline_waits_for_its_work_until_the_runtime_stops() {
    let runtime = runtime_with(EdgeConfig {
        deadline: Duration::from_millis(1),
        drain: Duration::from_millis(20),
        ..EdgeConfig::default()
    });
    let edge = runtime.edge().clone();
    let sleeper = edge.clone();

    let slow = edge
        .spawn(async move {
            sleeper.sleep(Duration::from_millis(30)).await;
            5
        })
        .within(Duration::MAX);
    assert_eq!(edge.block_on(slow).unwrap(), Ok(5));

    let (_hold, stuck) = stuck();
    let task = edge.spawn(stuck).within(Duration::MAX);
    assert_eq!(runtime.shutdown().unwrap().remaining, 1);
    assert_eq!(poll_once(task), Poll::Ready(Err(EdgeError::Closed)));
}
