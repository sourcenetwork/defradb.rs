use std::sync::atomic::{AtomicBool, Ordering};

use query::sagax_bridge::{PincPlanDisseminator, MAX_PINC_EVENT_QUEUE_BYTES};
use sagax::{PlanArtifact, PlanDisseminationCallback, PlanEvent, PlanEventKind, PlanKey};

fn event(len: usize) -> PlanEvent {
    PlanEvent {
        kind: PlanEventKind::Lowered,
        artifact: PlanArtifact::build(PlanKey::from_bytes(&[1; 8]), vec![0; len], None, None, None),
        compile_ns: 0,
        exec_count: 0,
    }
}

#[test]
fn concurrent_pushes_never_exceed_the_byte_limit() {
    const THREADS: u64 = 4;
    const PER_THREAD: u64 = 2000;
    let d = PincPlanDisseminator::new();
    let done = AtomicBool::new(false);
    let size = MAX_PINC_EVENT_QUEUE_BYTES / 2 + 1024;
    let mut peak = 0;
    std::thread::scope(|s| {
        let sampler = s.spawn(|| {
            let mut peak = 0;
            while !done.load(Ordering::Acquire) {
                peak = peak.max(d.buffered_bytes());
            }
            peak
        });
        let pushers: Vec<_> = (0..THREADS)
            .map(|_| {
                s.spawn(|| {
                    for _ in 0..PER_THREAD {
                        d.on_plan_event(event(size));
                    }
                })
            })
            .collect();
        for p in pushers {
            p.join().unwrap();
        }
        done.store(true, Ordering::Release);
        peak = sampler.join().unwrap();
    });
    assert!(peak <= MAX_PINC_EVENT_QUEUE_BYTES, "peak {peak}");
    assert!(d.buffered_bytes() <= MAX_PINC_EVENT_QUEUE_BYTES);
    let dropped = d.stats().dropped_events;
    let queued = d.drain_events().len() as u64;
    assert_eq!(THREADS * PER_THREAD, queued + dropped);
    assert_eq!(d.buffered_bytes(), 0);
}
