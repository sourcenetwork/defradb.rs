//! The phases, each run in a process of its own and reported as one JSON
//! object.

use std::future::Future;
use std::io::{Read as _, Write as _};
use std::pin::pin;
use std::sync::Arc;
use std::time::Instant;

use serde_json::{json, Value};
use storage::backends::DurabilityMode;

use super::node::{self, Node};
use super::{build, contention, Plan};

/// Bytes a restore or a check reads from the file at once.
const READ: usize = 1 << 20;

pub fn run(phase: &str, plan: &Plan) -> Value {
    let rt = nuclei::Runtime::new().expect("a nuclei runtime");
    let mut report = rt.block_on(async {
        match phase {
            "build" => build(plan).await,
            "export" => export(plan).await,
            "verify" => verify(plan),
            "restore" => restore(plan).await,
            "reindex" => reindex(plan).await,
            "contention" => contention::run(plan).await,
            other => panic!("unknown phase {other}"),
        }
    });
    report["phase"] = json!(phase);
    // The phase's own sample, taken before its queries and its close, is the
    // one that measures it: this only fills in for a phase that has none.
    if report.get("peak_rss_bytes").is_none() {
        report["peak_rss_bytes"] = json!(defra_perf::measure::peak_rss_bytes());
    }
    report
}

/// Builds the source store. Eventual durability: the build is setup, not
/// what is measured, and the store is closed (flushed) at its end.
async fn build(plan: &Plan) -> Value {
    let _ = std::fs::remove_dir_all(plan.source());
    let node = node::open(&plan.source(), DurabilityMode::Eventual).await;
    let start = Instant::now();
    let built = build::build(&node, plan).await;
    let wall = start.elapsed().as_secs_f64();
    node.close().await;
    std::fs::write(plan.meta(), built.json().to_string()).expect("the build's meta");
    json!({
        "wall_s": wall,
        "built": built.json(),
        "store_bytes": node::disk_bytes(&plan.source()),
    })
}

/// The whole export of the source store into the file: the check pass until
/// the stream is ready, then the write. Frames in flight are the most the
/// stream handed over in one page: the chunks a read takes without waiting.
async fn export(plan: &Plan) -> Value {
    let node = node::open(&plan.source(), DurabilityMode::Immediate).await;
    let mut file = std::io::BufWriter::with_capacity(
        READ,
        std::fs::File::create(plan.file()).expect("the backup file"),
    );
    defra_perf::measure::reset();
    let start = Instant::now();
    let mut stream = db::backup::export_backup(
        &node.db,
        db::backup::ExportOptions {
            collections: plan.collections.clone(),
            include_keys: false,
            ..Default::default()
        },
    )
    .await
    .expect("the export starts");
    let ready = start.elapsed().as_secs_f64();
    let (mut frames, mut bytes, mut run, mut chunk_run) = (0u64, 0u64, 0u64, 0u64);
    loop {
        let (chunk, waited) = timed_poll(stream.next()).await;
        let Some(chunk) = chunk.expect("the export") else {
            break;
        };
        // The most chunks taken between two polls that waited. This is not
        // the stream's buffering: a page may arrive between the pull and the
        // reply's poll, so a no-wait poll can follow one that drained the
        // queue. It says how far the consumer ran ahead of the export, which
        // is what the counter it replaced measured under a misleading name.
        run = if waited { 1 } else { run + 1 };
        chunk_run = chunk_run.max(run);
        frames += 1;
        bytes += chunk.len() as u64;
        file.write_all(&chunk).expect("the file write");
    }
    file.flush().expect("the file flush");
    let wall = start.elapsed().as_secs_f64();
    let heap = defra_perf::measure::taken().peak_live_bytes;
    let peak_rss = defra_perf::measure::peak_rss_bytes();
    node.close().await;
    let blocks = count_blocks(plan);
    json!({
        "wall_s": wall,
        "check_s": ready,
        "write_s": wall - ready,
        "peak_rss_bytes": peak_rss,
        "blocks": blocks,
        "bytes": bytes,
        "frames": frames,
        "chunks_between_waits": chunk_run,
        "peak_heap_bytes": heap,
        "blocks_per_s": blocks as f64 / wall,
        "mb_per_s": bytes as f64 / wall / 1e6,
    })
}

/// `defradb backup verify` over the file, then a count of its blocks.
fn verify(plan: &Plan) -> Value {
    defra_perf::measure::reset();
    let start = Instant::now();
    let mut verifier = db::backup::Verifier::new(false);
    let mut check = verifier.file().expect("a verify");
    let bytes = each_read(plan, |bytes| check.feed(bytes).expect("the file verifies"));
    check.finish().expect("the file verifies whole");
    let wall = start.elapsed().as_secs_f64();
    let heap = defra_perf::measure::taken().peak_live_bytes;
    let start = Instant::now();
    let mut inspector = db::backup::Inspector::new().expect("an inspector");
    each_read(plan, |bytes| {
        inspector.feed(bytes).expect("the file inspects")
    });
    let inspection = inspector.finish().expect("the file inspects whole");
    let inspect = start.elapsed().as_secs_f64();
    let blocks = count_blocks(plan);
    json!({
        "wall_s": wall,
        "inspect_s": inspect,
        "peak_heap_bytes": heap,
        "blocks": blocks,
        "bytes": bytes,
        "uncompressed": inspection.uncompressed,
        "frames": inspection.frames,
        "collections": inspection.collections.iter().map(|collection| json!({
            "name": collection.name,
            "documents": collection.documents,
            "blocks": collection.blocks,
        })).collect::<Vec<_>>(),
        "blocks_per_s": blocks as f64 / wall,
        "mb_per_s": bytes as f64 / wall / 1e6,
    })
}

/// The file restored into an empty node, pushed a [`READ`] at a time, then
/// its documents counted. Frames in flight are the most chunks the upload
/// held when a push had to wait for room.
async fn restore(plan: &Plan) -> Value {
    let _ = std::fs::remove_dir_all(plan.target());
    let durability = match std::env::var("DEFRA_BACKUP_SCALE_RESTORE_DURABILITY").as_deref() {
        Ok("eventual") => DurabilityMode::Eventual,
        _ => DurabilityMode::Immediate,
    };
    let node = node::open(&plan.target(), durability).await;
    let mut file = std::fs::File::open(plan.file()).expect("the backup file");
    let syncs = node.ticker(regolith::Ticker::WalSyncCount);
    defra_perf::measure::reset();
    let start = Instant::now();
    let mut upload = db::backup::import_backup(&node.db)
        .await
        .expect("the import starts");
    let (mut bytes, mut waits) = (0u64, 0u64);
    loop {
        let mut buffer = vec![0u8; READ];
        let read = file.read(&mut buffer).expect("the file read");
        if read == 0 {
            break;
        }
        buffer.truncate(read);
        bytes += read as u64;
        let (pushed, waited) = timed_poll(upload.push(buffer)).await;
        pushed.expect("the push");
        waits += u64::from(waited);
    }
    upload.finish().await.expect("the import");
    let wall = start.elapsed().as_secs_f64();
    // Before the document queries: they allocate, and the phase's peak is
    // what the import itself held.
    let heap = defra_perf::measure::taken().peak_live_bytes;
    let peak_rss = defra_perf::measure::peak_rss_bytes();
    let syncs = node.ticker(regolith::Ticker::WalSyncCount) - syncs;
    let counts = counts(&node).await;
    node.close().await;
    let blocks = count_blocks(plan);
    json!({
        "wall_s": wall,
        "blocks": blocks,
        "bytes": bytes,
        "pushes_waited": waits,
        "peak_heap_bytes": heap,
        "peak_rss_bytes": peak_rss,
        "durability": format!("{durability:?}"),
        "wal_syncs": syncs,
        // The upload holds at most this many chunks the restore has not read
        // (`UPLOAD_FRAMES`): a configured bound, not a measured occupancy.
        "upload_frame_capacity": db::backup::UPLOAD_FRAMES,
        "documents": counts,
        "built": meta(plan),
        "store_bytes": node::disk_bytes(&plan.target()),
        "blocks_per_s": blocks as f64 / wall,
        "mb_per_s": bytes as f64 / wall / 1e6,
    })
}

/// The indexes the build would have declared, created on the restored node:
/// what a restore that defers its index maintenance does at its end.
///
/// Needs a store built with `DEFRA_BACKUP_SCALE_INDEXES=0`: with the indexes
/// already there the first `create_index` is a duplicate and the phase stops
/// instead of measuring a rebuild.
async fn reindex(plan: &Plan) -> Value {
    use schema::{IndexKind, IndexedFieldDescription, OrderedIndexDescription};
    let node = node::open(&plan.target(), DurabilityMode::Immediate).await;
    let start = Instant::now();
    // A filtered archive carries only the collections it names, so only
    // their indexes are built: `Churn` is absent from an export of `User`,
    // and `create_index` would fail on it rather than measure a rebuild.
    let held = node.db.list_collections().unwrap_or_default();
    for (collection, field) in [("User", "name"), ("User", "age"), ("Churn", "label")] {
        if !held.iter().any(|name| name == collection) {
            continue;
        }
        node.db
            .create_index(
                collection,
                None,
                vec![IndexedFieldDescription {
                    name: field.into(),
                    descending: false,
                }],
                IndexKind::Ordered(OrderedIndexDescription { unique: false }),
            )
            .await
            .expect("the index builds");
    }
    let wall = start.elapsed().as_secs_f64();
    node.close().await;
    json!({ "wall_s": wall })
}

/// The documents of each collection the node holds, of the fixture's: a
/// filtered export carries only the collections it names, so the rest are
/// absent from the restored node and querying them would fail.
async fn counts(node: &Node) -> Value {
    use query::{QueryExecutor as _, QueryRequest};
    let runner = query::QueryRunner::with_provider(
        db::LensedAutoCommitFetcher::new(Arc::clone(&node.db)),
        db::DbCollectionProvider::new_arc(Arc::clone(&node.db)),
    );
    let held = node.db.list_collections().unwrap_or_default();
    let mut counts = serde_json::Map::new();
    for collection in ["User", "Ledger", "Journal"]
        .into_iter()
        .filter(|name| held.iter().any(|held| held == name))
    {
        let response = runner
            .execute(QueryRequest::new(format!(
                "query {{ COUNT({collection}: {{}}) }}"
            )))
            .await;
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        let documents = response
            .data
            .as_ref()
            .and_then(|data| data.get("COUNT"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        counts.insert(collection.into(), json!(documents));
    }
    Value::Object(counts)
}

fn meta(plan: &Plan) -> Value {
    std::fs::read_to_string(plan.meta())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Value::Null)
}

trait Feed: FnMut(&[u8]) {}

impl<Callback> Feed for Callback where Callback: FnMut(&[u8]) + ?Sized {}

/// Feeds the file to `feed` a [`READ`] at a time, returning its length.
fn each_read(plan: &Plan, mut feed: impl Feed) -> u64 {
    let mut file = std::fs::File::open(plan.file()).expect("the backup file");
    let mut buffer = vec![0u8; READ];
    let mut bytes = 0u64;
    loop {
        let read = file.read(&mut buffer).expect("the file read");
        if read == 0 {
            return bytes;
        }
        bytes += read as u64;
        feed(&buffer[..read]);
    }
}

/// The blocks the file holds.
fn count_blocks(plan: &Plan) -> u64 {
    let mut reader = car::ArchiveReader::new(car::ReaderOptions::default()).expect("a reader");
    let mut blocks = 0u64;
    let mut drain = |reader: &mut car::ArchiveReader| {
        while let Some(event) = reader.next_event().expect("the file reads") {
            if matches!(event, car::Event::Block { .. }) {
                blocks += 1;
            }
        }
    };
    each_read(plan, |mut bytes| {
        while !bytes.is_empty() {
            let room = reader.input_room().max(1).min(bytes.len());
            let (now, rest) = bytes.split_at(room);
            reader.feed(now).expect("the file reads");
            drain(&mut reader);
            bytes = rest;
        }
    });
    reader.end();
    drain(&mut reader);
    blocks
}

/// Awaits `future`, and says whether it had to wait: whether its first poll
/// was pending.
pub async fn timed_poll<F>(future: F) -> (F::Output, bool)
where
    F: Future,
{
    let mut future = pin!(future);
    let mut polls = 0u32;
    let output = std::future::poll_fn(|cx| {
        polls += 1;
        future.as_mut().poll(cx)
    })
    .await;
    (output, polls > 1)
}
