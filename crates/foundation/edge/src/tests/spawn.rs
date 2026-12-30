use std::cell::Cell;
use std::marker::PhantomPinned;
use std::rc::Rc;
use std::time::Duration;

use super::{runtime, runtime_with};
use crate::{Drained, EdgeConfig, EdgeError, EdgeRuntime, Task};

#[test]
fn a_spawned_task_hands_back_its_value() {
    let runtime = runtime();
    let edge = runtime.edge().clone();

    let value = edge.block_on(edge.spawn(async { 6 * 7 })).unwrap();

    assert_eq!(value, Ok(42));
    assert_eq!(runtime.shutdown(), Ok(Drained { remaining: 0 }));
}

#[test]
fn blocking_work_hands_back_its_value() {
    let runtime = runtime();
    let edge = runtime.edge().clone();

    let value = edge.block_on(edge.spawn_blocking(|| 6 * 7)).unwrap();

    assert_eq!(value, Ok(42));
}

thread_local! {
    static MARK: Cell<u32> = const { Cell::new(0) };
}

#[test]
fn a_pinned_future_stays_on_the_thread_its_maker_ran_on() {
    let runtime = runtime();
    let edge = runtime.edge().clone();
    let timer = edge.clone();

    let task = edge.spawn_pinned(move || {
        MARK.with(|mark| mark.set(9));
        let not_send = Rc::new(5);
        async move {
            timer.sleep(Duration::from_millis(1)).await;
            MARK.with(Cell::get) + *not_send
        }
    });

    assert_eq!(edge.block_on(task).unwrap(), Ok(14));
}

#[inline(never)]
fn touch_deep_stack() -> u8 {
    // Exceeds nuclei's 8 MiB default worker stack so removing the
    // thread_stack_size wiring fails this test.
    let buffer = [7u8; 10 * 1024 * 1024];
    let buffer = std::hint::black_box(&buffer);
    buffer[0] + buffer[buffer.len() - 1]
}

#[test]
fn configured_thread_stack_size_runs_deep_stack_frames() {
    let runtime = runtime_with(EdgeConfig {
        thread_stack_size: Some(16 * 1024 * 1024),
        drain: Duration::from_secs(5),
        stop: Duration::from_secs(1),
        ..EdgeConfig::default()
    });
    let edge = runtime.edge().clone();

    let sum = edge
        .block_on(edge.spawn(async { touch_deep_stack() }))
        .unwrap();

    assert_eq!(sum, Ok(14));
    assert_eq!(runtime.shutdown(), Ok(Drained { remaining: 0 }));
}

#[test]
#[mantra_macros::req_test("defra.node_options.edge_thread_name")]
fn a_thread_name_with_nul_is_a_startup_error() {
    for name in ["\0edge", "ed\0ge", "edge\0", "edge-worker"] {
        let started = EdgeRuntime::start(EdgeConfig {
            threads: std::num::NonZeroUsize::new(1),
            thread_name: name.to_owned(),
            ..EdgeConfig::default()
        });
        if name == "edge-worker" {
            assert_eq!(started.unwrap().shutdown(), Ok(Drained { remaining: 0 }));
        } else {
            let Err(EdgeError::Start(message)) = started else {
                panic!("expected a startup error for {name:?}");
            };
            assert_eq!(message, "thread_name must not contain NUL");
        }
    }
}

#[test]
fn too_small_thread_stack_size_fails_to_start() {
    match EdgeRuntime::start(EdgeConfig {
        threads: std::num::NonZeroUsize::new(1),
        thread_name: "edge-small-stack".to_string(),
        thread_stack_size: Some(64 * 1024),
        drain: Duration::from_secs(5),
        stop: Duration::from_secs(1),
        ..EdgeConfig::default()
    }) {
        Err(EdgeError::Start(message)) => assert!(
            message.contains("thread_stack_size"),
            "expected thread_stack_size error, got: {message}"
        ),
        Err(other) => panic!("expected EdgeError::Start, got {other:?}"),
        Ok(_) => panic!("a stack below nuclei's minimum should be rejected"),
    }
}

#[test]
fn erased_tasks_preserve_auto_traits_and_non_static_polling() {
    fn assert_send_sync_unpin<T>()
    where
        T: Send + Sync + Unpin,
    {
    }

    fn assert_sync_unpin<T>()
    where
        T: Sync + Unpin,
    {
    }

    trait NotSendFallback {
        fn is_send(&self) -> bool {
            false
        }
    }

    impl<T> NotSendFallback for SendProbe<T> {}

    struct SendProbe<T>(std::marker::PhantomData<T>);

    impl<T> SendProbe<T>
    where
        T: Send,
    {
        fn is_send(&self) -> bool {
            true
        }
    }

    async fn await_without_static<T>(task: Task<T>) -> crate::Result<T> {
        task.await
    }

    assert_send_sync_unpin::<Task<Cell<u32>>>();
    assert_send_sync_unpin::<Task<PhantomPinned>>();
    assert_sync_unpin::<Task<Rc<()>>>();
    assert!(SendProbe::<Task<Cell<u32>>>(std::marker::PhantomData).is_send());
    assert!(!SendProbe::<Task<Rc<()>>>(std::marker::PhantomData).is_send());

    let runtime = runtime();
    let edge = runtime.edge().clone();

    let cell = edge
        .block_on(await_without_static(edge.spawn(async { Cell::new(7u32) })))
        .unwrap()
        .unwrap();
    assert_eq!(cell.get(), 7);

    let text = edge
        .block_on(await_without_static(
            edge.spawn_blocking(|| "erased".to_string()),
        ))
        .unwrap()
        .unwrap();
    assert_eq!(text, "erased");

    let unit = edge
        .block_on(await_without_static(edge.spawn_blocking(|| ())))
        .unwrap();
    assert_eq!(unit, Ok(()));
    assert_eq!(runtime.shutdown(), Ok(Drained { remaining: 0 }));
}
