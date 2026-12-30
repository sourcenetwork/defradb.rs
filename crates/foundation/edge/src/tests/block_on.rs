use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};

use super::runtime;
use crate::EdgeError;

#[cfg(feature = "compat")]
#[test]
#[mantra_macros::req_test("defra.node_options.compat_context")]
fn block_on_uses_and_restores_the_owned_compat_context() {
    use tokio::runtime::{Builder, Handle};

    let runtime = runtime();
    let edge = runtime.edge();
    let poll_id = || crate::compat(async { Handle::current().id() });
    let owned = edge.block_on(edge.spawn(poll_id())).unwrap().unwrap();
    assert!(Handle::try_current().is_err());
    assert_eq!(edge.block_on(poll_id()).unwrap(), owned);
    assert!(Handle::try_current().is_err());

    let other = Builder::new_current_thread().build().unwrap();
    let _guard = other.enter();
    let prior = Handle::current().id();
    assert_ne!(prior, owned);
    assert_eq!(edge.block_on(poll_id()).unwrap(), owned);
    assert_eq!(
        edge.block_on(edge.spawn(poll_id())).unwrap().unwrap(),
        owned
    );
    assert_eq!(Handle::current().id(), prior);
    #[cfg(panic = "unwind")]
    {
        let result = edge.block_on(async { panic!("compat poll failed") });
        assert!(matches!(result, Err(EdgeError::Panicked(_))));
        assert_eq!(Handle::current().id(), prior);
    }
}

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
