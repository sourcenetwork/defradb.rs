use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};

use super::{explode, runtime};
use crate::EdgeError;

#[test]
fn a_panicking_task_fails_only_its_own_completion() {
    let runtime = runtime();
    let edge = runtime.edge().clone();

    let panicking = edge.spawn(explode());
    let healthy = edge.spawn(async { 7 });

    assert_eq!(
        edge.block_on(panicking).unwrap(),
        Err(EdgeError::Panicked("boom".to_string()))
    );
    assert_eq!(edge.block_on(healthy).unwrap(), Ok(7));
    assert_eq!(edge.block_on(edge.spawn(async { 8 })).unwrap(), Ok(8));
    assert_eq!(edge.stats().panicked, 1);
}

#[test]
fn panics_in_blocking_and_pinned_work_are_contained_too() {
    let runtime = runtime();
    let edge = runtime.edge().clone();

    let blocking = edge.spawn_blocking(|| -> u32 { panic!("blocking boom") });
    let pinned = edge.spawn_pinned(explode);

    assert_eq!(
        edge.block_on(blocking).unwrap(),
        Err(EdgeError::Panicked("blocking boom".to_string()))
    );
    assert_eq!(
        edge.block_on(pinned).unwrap(),
        Err(EdgeError::Panicked("boom".to_string()))
    );
    assert_eq!(edge.stats().panicked, 2);
}

#[test]
fn a_detached_panicking_task_is_counted_where_it_panicked() {
    let runtime = runtime();
    let edge = runtime.edge().clone();

    drop(edge.spawn(explode()));

    assert!(runtime.shutdown().unwrap().is_complete());
    assert_eq!(edge.stats().panicked, 1);
}

#[test]
fn a_panic_under_block_on_is_returned_to_the_caller() {
    let runtime = runtime();
    let edge = runtime.edge().clone();

    assert_eq!(
        edge.block_on(explode()),
        Err(EdgeError::Panicked("boom".to_string()))
    );
}

#[test]
fn a_panicking_future_is_dropped_after_unwind_is_caught() {
    struct PanicInPoll {
        dropped: Arc<AtomicBool>,
        dropped_while_panicking: Arc<AtomicBool>,
        panic_on_drop: bool,
    }

    impl Future for PanicInPoll {
        type Output = ();

        fn poll(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Self::Output> {
            panic!("poll boom")
        }
    }

    impl Drop for PanicInPoll {
        fn drop(&mut self) {
            self.dropped_while_panicking
                .store(std::thread::panicking(), Ordering::SeqCst);
            self.dropped.store(true, Ordering::SeqCst);
            if self.panic_on_drop {
                panic!("drop boom");
            }
        }
    }

    let runtime = runtime();
    let edge = runtime.edge().clone();

    let dropped = Arc::new(AtomicBool::new(false));
    let dropped_while_panicking = Arc::new(AtomicBool::new(true));
    let task = edge.spawn(PanicInPoll {
        dropped: Arc::clone(&dropped),
        dropped_while_panicking: Arc::clone(&dropped_while_panicking),
        panic_on_drop: false,
    });
    assert_eq!(
        edge.block_on(task).unwrap(),
        Err(EdgeError::Panicked("poll boom".to_string()))
    );
    assert!(dropped.load(Ordering::SeqCst));
    assert!(!dropped_while_panicking.load(Ordering::SeqCst));

    let double_dropped = Arc::new(AtomicBool::new(false));
    let double_while_panicking = Arc::new(AtomicBool::new(true));
    let double_panic = edge.spawn(PanicInPoll {
        dropped: Arc::clone(&double_dropped),
        dropped_while_panicking: Arc::clone(&double_while_panicking),
        panic_on_drop: true,
    });
    assert!(matches!(
        edge.block_on(double_panic).unwrap(),
        Err(EdgeError::Panicked(_))
    ));
    assert!(double_dropped.load(Ordering::SeqCst));
    assert!(!double_while_panicking.load(Ordering::SeqCst));
    assert!(runtime.shutdown().unwrap().is_complete());
}
