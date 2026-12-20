use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};

use super::runtime;
use crate::EdgeError;

#[test]
fn block_on_inside_another_runtime_nests_and_gives_the_value() {
    let runtime = runtime();
    let edge = runtime.edge().clone();
    let other = super::single_threaded();

    let nested = other.block_on(async { edge.block_on(async { 1 }) });

    assert_eq!(nested, Ok(1));
}

#[test]
fn block_on_from_a_task_of_the_runtime_hands_its_thread_over() {
    let runtime = runtime();
    let edge = runtime.edge().clone();
    let inner = edge.clone();

    let nested = edge.spawn(async move { inner.block_on(async { 3 }) });

    assert_eq!(edge.block_on(nested).unwrap(), Ok(Ok(3)));
}

#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "verifying block_on keeps the runtime entered while dropping its future"
)]
fn block_on_drops_its_future_inside_the_entered_runtime() {
    struct CheckRuntimeOnDrop {
        expected: nuclei::runtime::RuntimeId,
        panic_in_poll: bool,
        saw_runtime: Arc<AtomicBool>,
    }

    impl Future for CheckRuntimeOnDrop {
        type Output = u32;

        fn poll(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Self::Output> {
            if self.panic_in_poll {
                panic!("block_on boom");
            }
            Poll::Ready(7)
        }
    }

    impl Drop for CheckRuntimeOnDrop {
        fn drop(&mut self) {
            let matches = nuclei::RuntimeHandle::try_current()
                .is_ok_and(|handle| handle.id() == self.expected);
            self.saw_runtime.store(matches, Ordering::SeqCst);
        }
    }

    let runtime = runtime();
    let edge = runtime.edge().clone();
    let expected = edge
        .block_on(async { nuclei::RuntimeHandle::current().id() })
        .unwrap();

    let saw_on_ready = Arc::new(AtomicBool::new(false));
    let output = edge.block_on(CheckRuntimeOnDrop {
        expected,
        panic_in_poll: false,
        saw_runtime: Arc::clone(&saw_on_ready),
    });
    assert_eq!(output, Ok(7));
    assert!(saw_on_ready.load(Ordering::SeqCst));

    let saw_on_panic = Arc::new(AtomicBool::new(false));
    let outcome = edge.block_on(CheckRuntimeOnDrop {
        expected,
        panic_in_poll: true,
        saw_runtime: Arc::clone(&saw_on_panic),
    });
    assert_eq!(
        outcome,
        Err(EdgeError::Panicked("block_on boom".to_string()))
    );
    assert!(saw_on_panic.load(Ordering::SeqCst));

    let saw_nested = Arc::new(AtomicBool::new(false));
    let nested_edge = edge.clone();
    let nested_flag = Arc::clone(&saw_nested);
    let nested = edge.spawn(async move {
        nested_edge.block_on(CheckRuntimeOnDrop {
            expected,
            panic_in_poll: false,
            saw_runtime: nested_flag,
        })
    });
    assert_eq!(edge.block_on(nested).unwrap(), Ok(Ok(7)));
    assert!(saw_nested.load(Ordering::SeqCst));
    assert!(runtime.shutdown().unwrap().is_complete());
}
