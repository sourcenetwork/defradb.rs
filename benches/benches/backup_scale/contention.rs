//! Whether the export's long-held snapshot hurts the writes beside it:
//! writers create documents for a window with no export, then for the same
//! window with a whole export of the source store running beside them, and
//! each run reports its commits, latency, the engine's level-0 files
//! (sampled) and its write stall time, flushes and compactions. An export
//! the window cuts off reports the bytes it wrote and `complete: false`.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use defra_perf::measure::percentile_ms;
use document::{Document, NormalValue};
use query::mutator::DocMutator;
use regolith::Ticker;
use serde_json::{json, Value};
use storage::backends::DurabilityMode;

use super::node::{self, Node};
use super::Plan;

pub async fn run(plan: &Plan) -> Value {
    let node = node::open(&plan.source(), DurabilityMode::Immediate).await;
    let start = Instant::now();
    let window = Duration::from_secs(plan.contention_secs);
    let baseline = writes(&node, plan, window, false).await;
    let during = writes(&node, plan, window, true).await;
    let wall = start.elapsed().as_secs_f64();
    node.close().await;
    json!({ "wall_s": wall, "writers": plan.writers, "baseline": baseline, "during_export": during })
}

/// Writers creating documents for `window`, and with `export` a whole export
/// of the store running beside them until the window ends.
async fn writes(node: &Node, plan: &Plan, window: Duration, export: bool) -> Value {
    let stop = Arc::new(AtomicBool::new(false));
    let level0 = Arc::new(AtomicU64::new(0));
    let snapshots = Arc::new(AtomicU64::new(0));
    let sampler = {
        let (store, stop, level0, snapshots) = (
            Arc::clone(&node.store),
            Arc::clone(&stop),
            Arc::clone(&level0),
            Arc::clone(&snapshots),
        );
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                let files = store
                    .int_property("regolith.num-files-at-level0")
                    .unwrap_or(0);
                level0.fetch_max(files, Ordering::Relaxed);
                let held = store.int_property("regolith.num-snapshots").unwrap_or(0);
                snapshots.fetch_max(held, Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(10));
            }
        })
    };
    let level0_start = node.property("regolith.num-files-at-level0");
    let tickers = [
        Ticker::WriteStallMicros,
        Ticker::FlushCount,
        Ticker::CompactionCount,
        Ticker::CompactionBytesWritten,
    ];
    let before: Vec<u64> = tickers.iter().map(|ticker| node.ticker(*ticker)).collect();
    let mutator = Arc::new(db::write::autocommit::AutoCommitMutator::new(Arc::clone(
        &node.db,
    )));
    let version = node
        .db
        .get_collection("Churn")
        .expect("the collection reads")
        .expect("the build made Churn")
        .schema_arc();
    let start = Instant::now();
    let writers = (0..plan.writers).map(|writer| {
        let (mutator, version, stop) = (Arc::clone(&mutator), version.clone(), Arc::clone(&stop));
        async move {
            let mut latencies = Vec::new();
            let mut seq = 0usize;
            while !stop.load(Ordering::Relaxed) && start.elapsed() < window {
                let mut doc = Document::new(version.clone());
                doc.set(
                    "label",
                    NormalValue::String(format!("writer-{writer}-{seq}-{:?}", start.elapsed())),
                )
                .unwrap();
                doc.set("count", NormalValue::Int(seq as i64)).unwrap();
                let begun = Instant::now();
                mutator.create("Churn", doc).await.expect("the create");
                latencies.push(begun.elapsed());
                seq += 1;
            }
            latencies
        }
    });
    let exported = async {
        if !export {
            return Value::Null;
        }
        let begun = Instant::now();
        let mut stream = db::backup::export_backup(&node.db, db::backup::ExportOptions::default())
            .await
            .expect("the export starts");
        let mut bytes = 0u64;
        let mut complete = false;
        while begun.elapsed() < window {
            let Some(chunk) = stream.next().await.expect("the export") else {
                complete = true;
                break;
            };
            bytes += chunk.len() as u64;
        }
        // The export's own span, including a check pass that outran the
        // window: it ran, and reporting 0.0 s would say it did not.
        let elapsed = begun.elapsed().as_secs_f64();
        // The writers stop with the export that competed with them: once it
        // is done, what they do is no longer measured against an export.
        stop.store(true, Ordering::Relaxed);
        json!({
            "wall_s": elapsed,
            "bytes": bytes,
            "complete": complete,
        })
    };
    let (latencies, export) = futures::join!(futures::future::join_all(writers), exported);
    stop.store(true, Ordering::Relaxed);
    // Measured up to the stop, not the join: the writers' own end.
    let elapsed = start.elapsed();
    sampler.join().expect("the sampler");
    let latencies: Vec<Duration> = latencies.into_iter().flatten().collect();
    let after: Vec<u64> = tickers.iter().map(|ticker| node.ticker(*ticker)).collect();
    json!({
        "elapsed_s": elapsed.as_secs_f64(),
        "commits": latencies.len(),
        "commits_per_s": latencies.len() as f64 / elapsed.as_secs_f64(),
        "p50_ms": percentile_ms(&latencies, 50),
        "p99_ms": percentile_ms(&latencies, 99),
        "level0_start": level0_start,
        "level0_max": level0.load(Ordering::Relaxed),
        "level0_end": node.property("regolith.num-files-at-level0"),
        "snapshots_max": snapshots.load(Ordering::Relaxed),
        "write_stall_us": after[0] - before[0],
        "flushes": after[1] - before[1],
        "compactions": after[2] - before[2],
        "compaction_bytes_written": after[3] - before[3],
        "export": export,
    })
}
