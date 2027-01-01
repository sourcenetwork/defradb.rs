use std::sync::Arc;

use futures::{executor::block_on, stream, StreamExt, TryStreamExt};
use serde_json::{json, Value};
use wasmtime::Module;

use super::*;
use crate::engine::{CompiledModule, LensEngine, ThreadTicks};

fn fixture(extra: &str, allocator: &str, transform: &str) -> Vec<u8> {
    wat::parse_str(format!(
        r#"(module
        (import "lens" "next" (func $next (result i32)))
        (memory (export "memory") 1)
        {extra}
        (func (export "alloc") (param i32) (result i32) {allocator})
        (func (export "set_param") (param i32) (result i32) i32.const 0)
        (func (export "transform") (export "inverse") (result i32)
            (local $p i32)
            {transform}
            call $next local.tee $p i32.load8_u i32.const 127 i32.eq
            if i32.const 0 return end
            local.get $p))"#
    ))
    .unwrap()
}

fn engine(calls: usize) -> LensEngine {
    LensEngine::new(
        Some(WasmSandboxConfig {
            max_memory_bytes: Some(1024 * 1024),
            max_concurrent_calls: Some(calls),
            fuel_budget: None,
            epoch_deadline_ticks: None,
            ..WasmSandboxConfig::restrictive()
        }),
        &ThreadTicks,
    )
    .unwrap()
}

fn pipeline(engine: &LensEngine, bytes: &[u8]) -> Pipeline {
    let pre = engine
        .prepare(&Module::new(engine.engine(), bytes).unwrap())
        .unwrap();
    let mut compiled = CompiledModule::new(pre, None, false);
    compiled.pooled = engine.pools_for_test(bytes);
    vec![compiled].into()
}

impl LensEngine {
    fn pools_for_test(&self, bytes: &[u8]) -> Option<Arc<PoolModule>> {
        self.prepare_pooled(&[crate::LensModule {
            module: Some(bytes.to_vec()),
            ..Default::default()
        }])?
        .pop()
    }
}

fn run(engine: &LensEngine, pipeline: Pipeline, permit: bool) -> Vec<Value> {
    let permit = if permit {
        block_on(engine.permit(pipeline.len()))
    } else {
        None
    };
    block_on(
        engine
            .call(
                pipeline,
                stream::iter([json!({"name":"Ada"})]),
                false,
                permit,
            )
            .try_collect(),
    )
    .unwrap()
}

#[test]
fn private_pool_runs_nested_alloc_and_falls_back_while_busy() {
    let engine = engine(2);
    let bytes = fixture("", "i32.const 1024", "");
    let pipeline = pipeline(&engine, &bytes);
    let pool = pipeline[0].pooled.as_ref().unwrap();
    assert!(pool.engine().pooling_allocator_metrics().is_some());
    let permit = block_on(engine.permit(1));
    let first = engine.call(
        Arc::clone(&pipeline),
        stream::pending::<Value>(),
        false,
        permit,
    );
    assert!(pool.active.load(Ordering::Acquire));
    // A second call cannot touch the first call's private allocator.
    assert_eq!(
        run(&engine, Arc::clone(&pipeline), true),
        vec![json!({"name":"Ada"})]
    );
    assert!(pool.active.load(Ordering::Acquire));
    drop(first);
    assert!(!pool.active.load(Ordering::Acquire));
    // The real pooled execution needs an outer transform and a nested alloc fiber.
    assert_eq!(
        run(&engine, Arc::clone(&pipeline), true),
        vec![json!({"name":"Ada"})]
    );
    assert!(!pool.active.load(Ordering::Acquire));
    assert_eq!(
        run(&engine, Arc::clone(&pipeline), false),
        vec![json!({"name":"Ada"})]
    );
}

#[test]
fn reentrant_allocators_and_growing_tables_stay_on_demand() {
    let engine = engine(2);
    let fixtures = [
        fixture("(global $once (mut i32) (i32.const 0))",
            "global.get $once i32.eqz if i32.const 1 global.set $once call $next drop end i32.const 1024", ""),
        fixture("(table 1 funcref)", "i32.const 1024",
            "ref.null func i32.const 20001 table.grow 0 i32.const -1 i32.eq if unreachable end"),
        fixture("(memory 1)", "i32.const 1024", ""),
    ];
    for bytes in fixtures {
        let pipeline = pipeline(&engine, &bytes);
        assert!(pipeline[0].pooled.is_none());
        assert_eq!(run(&engine, pipeline, true), vec![json!({"name":"Ada"})]);
    }
}

#[test]
fn quota_and_partial_leases_are_released() {
    let engine = engine(2);
    let bytes = fixture("", "i32.const 1024", "");
    let first = pipeline(&engine, &bytes);
    let second = pipeline(&engine, &bytes);
    assert!(pipeline(&engine, &bytes)[0].pooled.is_none());
    let mut duplicate = CompiledModule::new(
        engine
            .prepare(&Module::new(engine.engine(), &bytes).unwrap())
            .unwrap(),
        None,
        false,
    );
    duplicate.pooled = first[0].pooled.clone();
    let mut other = CompiledModule::new(
        engine
            .prepare(&Module::new(engine.engine(), &bytes).unwrap())
            .unwrap(),
        None,
        false,
    );
    other.pooled = duplicate.pooled.clone();
    let duplicate: Pipeline = vec![duplicate, other].into();
    let permit = block_on(engine.permit(2));
    assert!(PoolLeases::claim(&duplicate, permit.as_ref()).is_none());
    assert!(!first[0]
        .pooled
        .as_ref()
        .unwrap()
        .active
        .load(Ordering::Acquire));
    drop(permit);
    drop(second);
    assert!(pipeline(&engine, &bytes)[0].pooled.is_some());
    let mut call = engine.call(
        first,
        stream::iter([json!(1)]),
        false,
        block_on(engine.permit(1)),
    );
    assert_eq!(block_on(call.next()).unwrap().unwrap(), json!(1));
}

#[test]
fn the_shared_clock_interrupts_private_execution() {
    let engine = LensEngine::new(
        Some(WasmSandboxConfig {
            max_memory_bytes: Some(1024 * 1024),
            max_concurrent_calls: Some(1),
            fuel_budget: None,
            epoch_deadline_ticks: Some(2),
            epoch_tick_period: Some(std::time::Duration::from_millis(1)),
        }),
        &ThreadTicks,
    )
    .unwrap();
    let bytes = fixture("", "i32.const 1024", "loop $forever br $forever end");
    let pipeline = pipeline(&engine, &bytes);
    assert!(pipeline[0].pooled.is_some());
    let permit = block_on(engine.permit(1));
    let outcome = block_on(
        engine
            .call(pipeline, stream::iter([json!(1)]), false, permit)
            .next(),
    );
    assert!(matches!(outcome, Some(Err(crate::Error::TimeLimit))));
}

#[test]
fn indirect_host_reentry_and_analysis_bounds_fall_back() {
    let bytes = fixture(
        "(table 1 funcref)",
        "i32.const 0 call_indirect (result i32)",
        "",
    );
    assert!(!eligibility::eligible(&bytes, TABLE_ELEMENTS as u64));
    assert!(!eligibility::eligible(
        &vec![0; 4 * 1024 * 1024 + 1],
        TABLE_ELEMENTS as u64
    ));
    let engine = LensEngine::new(
        Some(WasmSandboxConfig {
            max_memory_bytes: Some(5 * 1024 * 1024 * 1024),
            ..WasmSandboxConfig::restrictive()
        }),
        &ThreadTicks,
    )
    .unwrap();
    assert!(engine
        .pools_for_test(&fixture("", "i32.const 1024", ""))
        .is_none());
}

#[test]
fn a_guest_failure_never_replays_consumed_input() {
    use std::sync::atomic::AtomicUsize;

    let engine = engine(1);
    let bytes = fixture("", "i32.const 1024", "call $next drop unreachable");
    let pipeline = pipeline(&engine, &bytes);
    let pool = Arc::clone(pipeline[0].pooled.as_ref().unwrap());
    let consumed = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&consumed);
    let input = stream::iter([json!(1)]).inspect(move |_| {
        count.fetch_add(1, Ordering::Relaxed);
    });
    let mut call = engine.call(pipeline, input, false, block_on(engine.permit(1)));
    assert!(pool.active.load(Ordering::Acquire));
    assert!(matches!(
        block_on(call.next()),
        Some(Err(crate::Error::WasmExecution(_)))
    ));
    assert!(block_on(call.next()).is_none());
    assert_eq!(consumed.load(Ordering::Relaxed), 1);
    assert!(!pool.active.load(Ordering::Acquire));
}

#[test]
fn removal_retains_the_arena_until_cancellation() {
    let engine = engine(1);
    let bytes = fixture("", "i32.const 1024", "");
    let pipeline = pipeline(&engine, &bytes);
    let weak = Arc::downgrade(pipeline[0].pooled.as_ref().unwrap());
    let call = engine.call(
        pipeline,
        stream::pending::<Value>(),
        false,
        block_on(engine.permit(1)),
    );
    assert!(weak.upgrade().is_some());
    assert!(engine.pools_for_test(&bytes).is_none());
    drop(call);
    assert!(weak.upgrade().is_none());
    assert!(engine.pools_for_test(&bytes).is_some());
}

#[test]
#[ignore = "manual end-to-end lens allocation measurement"]
fn measure_private_pool_calls() {
    const ITERATIONS: usize = 10_000;
    for pooled in [false, true] {
        let engine = engine(1);
        let bytes = fixture("(table 1 1 funcref)", "i32.const 1024", "");
        let mut compiled = CompiledModule::new(
            engine
                .prepare(&Module::new(engine.engine(), &bytes).unwrap())
                .unwrap(),
            None,
            false,
        );
        if pooled {
            compiled.pooled = engine.pools_for_test(&bytes);
        }
        assert_eq!(compiled.pooled.is_some(), pooled);
        let pipeline: Pipeline = vec![compiled].into();
        for _ in 0..100 {
            run(&engine, Arc::clone(&pipeline), true);
        }
        let started = std::time::Instant::now();
        for _ in 0..ITERATIONS {
            run(&engine, Arc::clone(&pipeline), true);
        }
        println!(
            "{}: {:.3} us/call ({ITERATIONS} calls)",
            if pooled { "private pool" } else { "on-demand" },
            started.elapsed().as_secs_f64() * 1_000_000.0 / ITERATIONS as f64
        );
    }
}

#[test]
fn a_long_feed_pipeline_makes_progress_without_outer_repolls() {
    use crate::{FeedStep, LensConfig, LensFeed, TransformStore, WasmTransformStore};
    use futures::task::{waker, ArcWake};
    use std::future::Future;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    #[derive(Default)]
    struct Wakes(AtomicUsize);
    impl ArcWake for Wakes {
        fn wake_by_ref(this: &Arc<Self>) {
            this.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    let store = WasmTransformStore::with_sandbox(Some(WasmSandboxConfig {
        max_memory_bytes: Some(1024 * 1024),
        max_concurrent_calls: Some(1),
        fuel_budget: None,
        epoch_deadline_ticks: None,
        ..WasmSandboxConfig::restrictive()
    }))
    .unwrap();
    let module = crate::LensModule {
        module: Some(fixture("", "i32.const 1024", "")),
        ..Default::default()
    };
    let mut config = LensConfig::new("v1", "v2", module.clone());
    config.lenses = vec![module; 128];
    let id = block_on(store.add(config)).unwrap();
    let mut feed = LensFeed::transform(&store, &id).unwrap();
    let expected = crate::feed::tests::doc(1);
    let mut input = Some(expected.clone());
    let wakes = Arc::new(Wakes::default());
    let task = waker(Arc::clone(&wakes));
    let mut cx = Context::from_waker(&task);
    for _ in 0..1024 {
        let before = wakes.0.load(Ordering::Relaxed);
        let outcome = Pin::new(&mut Box::pin(feed.step())).poll(&mut cx);
        match outcome {
            Poll::Ready(FeedStep::Input) => feed.push(input.take()).unwrap(),
            Poll::Ready(FeedStep::Output(Some(Ok(document)))) => {
                assert_eq!(document, expected);
                return;
            }
            Poll::Pending => assert!(
                wakes.0.load(Ordering::Relaxed) > before,
                "pending child must arrange its next poll"
            ),
            _ => panic!("the pipeline must produce its document"),
        }
    }
    panic!("bounded pipeline progress was exhausted");
}
