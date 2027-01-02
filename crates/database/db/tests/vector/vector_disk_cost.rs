//! What a vector search costs when the index lives on disk: recall@10,
//! latency and peak RSS for DiskANN (both layouts), HNSW and IVF-PQ over the
//! same corpus and the same regolith store.
//!
//! `#[ignore]`: a measurement, not a check. It runs in two steps, so the store
//! can be made cold between them:
//!
//! ```text
//! PHASE=build N=100000 DIR=/path/bench ENGINES=diskann,hnsw,ivfpq \
//!   cargo test --release -p db --test vector -- vector_disk_cost --ignored --nocapture
//! sync; echo 3 | sudo tee /proc/sys/vm/drop_caches
//! PHASE=query DIR=/path/bench ENGINE=diskann|resident|clustered|hnsw|ivfpq EFFORT=100 \
//!   PROFILE=server|embedded cargo test --release -p db --test vector -- \
//!   vector_disk_cost --ignored --nocapture
//! ```
//!
//! For a DiskANN build with `RESIDENT_BUILD=1`, query with `ENGINE=resident`.
//! That build writes only the resident layout.
//!
//! On macOS, copy the store with `ditto --nocache` instead of dropping caches.
//! Pass 0 of a query process is cold, and for resident codes it includes
//! loading them; later passes are warm. `EFFORT` is the engine's own knob: `L`
//! for DiskANN, `ef` for HNSW, probes for IVF-PQ; unset takes its default.
//! `THREADS=8` then measures warm queries per second with 8 searches in flight.
//! `BUDGET=<bytes>` gives the shared cache a node's vector memory budget of
//! that size (unset: unlimited), and the run reports the bytes it held.
//! `WARMUP=<file>` first runs the vectors in that file (same format as
//! `queries.f32`) unmeasured, so pass 0 is warm on queries it has not seen.
//! A build with `SPLIT=1` writes the resident layout into its own store,
//! `db-resident`, which a query process opens with `DB=db-resident`.
//!
//! `ENGINE=resident` reads records keyed by id, the layout written before
//! clusters, converted from the build with codes. `ENGINE=clustered` reads
//! the resident layout a resident-codes build writes itself, records keyed by
//! cluster: `ENGINES=clustered` builds it, into `db-clustered` with `SPLIT=1`.
//! `tools/vector-bench` holds the corpus converter, the memory-capped runner,
//! the warm-up query generator and the usearch reference.
//!
//! `PHASE=catchup` merges the backlog a build left in `db-resident`, as the
//! background sweep does: a plan on a read snapshot, then the merge on its own
//! write transaction, one commit per merge, until nothing is pending. Build
//! with `RESIDENT_BUILD=1 SPLIT=1 PENDING=<n>`, copy the store (`cp -R`, once
//! per run: a catch-up writes it), then
//!
//! ```text
//! PHASE=catchup DIR=/path/copy [CACHE=1] [WORKERS=<n>] \
//!   cargo test --release -p db --test vector -- vector_disk_cost --ignored --nocapture
//! ```
//!
//! `CACHE=1` gives the merge the node's shared code cache, loaded by a plan
//! whose merge reads enough codes to pay for it.
//! `WORKERS=<n>` runs each merge on `n` threads, as the sweep does (unset: 1).
//! It prints each merge's time and the entries it read from its transaction,
//! the totals, the CPU time of the merge's threads (Linux), and a digest of
//! the graph, which neither `CACHE` nor `WORKERS` may change.
//!
//! `PHASE=interfere` times searches while that backlog merges, on the worker
//! pool a node starts by default, with the store placed on it as a node's is:
//!
//! ```text
//! PHASE=interfere DIR=/path/copy [CLIENTS=<n>|workers] [MERGE=<threads>] \
//!   [PLACE=index-merge|periodic] [SECONDS=30] cargo test --release ...
//! ```
//!
//! `CLIENTS` threads (default one per worker), placed as edge threads, each
//! submit one search at a time to the least loaded worker. `MERGE=0`
//! (default) merges nothing and measures for `SECONDS`; else the backlog is
//! merged once on that many threads, as the sweep runs it: one thread on a
//! worker, more on a thread of their own placed as `PLACE` says, and the
//! searches submitted and done while it ran are measured. It prints their
//! p50, p95, p99 and rate, the merge's wall time, and the graph's digest.
//! `CLIENTS=0` only times the merge.
//!
//! `PHASE=digest DIR=/path/store [DB=<subdirectory>]` opens a store read-only,
//! a node's or one built here, unencrypted, and prints for each vector index
//! epoch and tag the number of entries and a digest of every key and value:
//! `graph`, `code`, `state`, `log` (the pending log, with its head), `nodes`,
//! and `meta`, `trained`, `codebook`, `deleted` where the index has them. It
//! prints the graph state (with its generation), the trained state (with its
//! training number) and the live epoch pointer decoded beside them.
//!
//! Two stores merged from copies of one start copy, with the same engine and
//! merge budget settings and no document written in between, agree on every
//! line, whatever the number of merge threads, the code cache, or restarts
//! between merges: the generation counts the merges that committed, and the
//! training number is the start copy's. Lines may differ when:
//!
//! * a run wrote or deleted documents: any tag, and the generation;
//! * the merges split the backlog differently (another merge budget):
//!   `graph`, `code`, `deleted`, and the generation in `state`;
//! * a run stopped with entries still pending: `log`, and all the above;
//! * a run trained the index itself (an untrained start copy, a rebuild, a
//!   truncate): the training number in `trained`, drawn at random, and with a
//!   rebuild the epoch.
//!
//! The corpus is synthetic and clustered unless `CORPUS_DIR` holds `base.f32`
//! and `queries.f32` (little-endian, `DIMS` floats per vector, as
//! `ivf_real_corpus` reads them). The build writes the queries and their exact
//! top `K` next to the store, so a query process never holds the corpus and
//! its RSS is the index's.

use std::collections::BTreeMap;
use std::ops::ControlFlow;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use crate::support::Corpus;
use db::index::vector::budget::MemoryBudget;
use db::index::vector::engine::ann::VectorIndexEngine;
use db::index::vector::engine::diskann::codec;
use db::index::vector::engine::diskann::{CodeCache, DiskAnn, DiskAnnParams, MergeCrew};
use db::index::vector::engine::hnsw::Hnsw;
use db::index::vector::engine::ivf::pq::{IvfPq, IvfPqParams};
use db::index::vector::index::{VectorIndex, LIVE_EPOCH};
use db::index::vector::params::{Params, DEFAULT_M};
use db::index::vector::store::{KvNodeStore, MemoryNodeStore, Meta, Node, NodeId, VectorNodeStore};
use db::{DbOptions, DB};
use defra_core::vector::Metric;
use regolith::{Statistics, Ticker};
use storage::backends::regolith::RegolithTxn;
use storage::corekv::{IterOptions, Reader, Store, Writer};
use storage::keys::utils::decode_uvarint_ascending;
use storage::{RegolithStore, RegolithStoreOptions};

const SEED: u64 = 0xD15C_C057;
const CLUSTERS: usize = 100;
const SPREAD: f32 = 0.6;
const K: usize = 10;
const COLLECTION: u32 = 1;
/// Each engine's index is written under its own id in the one store.
const RECORDS: u32 = 1;
const RESIDENT: u32 = 2;
const HNSW: u32 = 3;
const IVFPQ: u32 = 4;
const CLUSTERED: u32 = 5;

type Aux = Vec<(u8, Vec<u8>, Vec<u8>)>;

fn params(resident_codes: bool) -> DiskAnnParams {
    DiskAnnParams {
        resident_codes,
        ..Default::default()
    }
}

fn env(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_string())
}

fn read_f32(path: &Path, dims: usize) -> Vec<Vec<f32>> {
    let bytes = std::fs::read(path).unwrap();
    let floats: Vec<f32> = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect();
    floats.chunks_exact(dims).map(<[f32]>::to_vec).collect()
}

/// `n` corpus vectors and `q` queries: from `CORPUS_DIR` when set, else
/// clustered vectors with the queries drawn around the same centres.
fn corpus(n: usize, q: usize, dims: usize) -> (Vec<Vec<f32>>, Vec<Vec<f32>>) {
    match std::env::var("CORPUS_DIR") {
        Ok(dir) => {
            let dir = Path::new(&dir);
            let mut base = read_f32(&dir.join("base.f32"), dims);
            base.truncate(n);
            let mut queries = read_f32(&dir.join("queries.f32"), dims);
            queries.truncate(q);
            (base, queries)
        }
        Err(_) => {
            let mut vectors = Corpus::new(SEED).clustered(n + q, dims, CLUSTERS, SPREAD);
            let queries = vectors.split_off(n);
            (vectors, queries)
        }
    }
}

/// The exact top `K` ids per query, the queries split across every core.
fn truth(vectors: &[Vec<f32>], queries: &[Vec<f32>]) -> Vec<Vec<u64>> {
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let chunk = queries.len().div_ceil(threads).max(1);
    let exact = |query: &Vec<f32>| -> Vec<u64> {
        let mut scored: Vec<(u64, f64)> = vectors
            .iter()
            .enumerate()
            .map(|(i, v)| (i as u64 + 1, Metric::Cosine.distance(query, v)))
            .collect();
        scored.sort_unstable_by(|a, b| a.1.total_cmp(&b.1));
        scored.into_iter().take(K).map(|(id, _)| id).collect()
    };
    std::thread::scope(|scope| {
        let handles: Vec<_> = queries
            .chunks(chunk)
            .map(|part| scope.spawn(move || part.iter().map(exact).collect::<Vec<_>>()))
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap())
            .collect()
    })
}

async fn write(
    store: &RegolithStore,
    index: u32,
    nodes: &[Node],
    aux: &Aux,
    log: &[Vec<u8>],
    meta: Option<Meta>,
) {
    for batch in nodes.chunks(5_000) {
        let mut txn = store.new_txn(false).await.unwrap();
        let mut kv = KvNodeStore::new(&mut txn, COLLECTION, index, 0);
        for node in batch {
            kv.put_node(node.clone()).await.unwrap();
        }
        txn.commit().await.unwrap();
    }
    for batch in aux.chunks(5_000) {
        let mut txn = store.new_txn(false).await.unwrap();
        let mut kv = KvNodeStore::new(&mut txn, COLLECTION, index, 0);
        for (kind, key, value) in batch {
            kv.put_aux(*kind, key, value).await.unwrap();
        }
        txn.commit().await.unwrap();
    }
    for batch in log.chunks(5_000) {
        let mut txn = store.new_txn(false).await.unwrap();
        let mut kv = KvNodeStore::new(&mut txn, COLLECTION, index, 0);
        for entry in batch {
            kv.append_pending_log(entry).await.unwrap();
        }
        txn.commit().await.unwrap();
    }
    if let Some(meta) = meta {
        let mut txn = store.new_txn(false).await.unwrap();
        let mut kv = KvNodeStore::new(&mut txn, COLLECTION, index, 0);
        kv.put_meta(meta).await.unwrap();
        txn.commit().await.unwrap();
    }
}

/// Every node, every aux entry, the pending log in order, and the meta of an
/// index built in memory.
async fn snapshot(mem: &MemoryNodeStore) -> (Vec<Node>, Aux, Vec<Vec<u8>>, Option<Meta>) {
    let mut nodes = Vec::new();
    mem.iterate_nodes(&mut |node| {
        nodes.push(node);
        Ok(())
    })
    .await
    .unwrap();
    let mut aux = Vec::new();
    for kind in 0..=u8::MAX {
        mem.iterate_aux(kind, b"", &mut |key, value| {
            aux.push((kind, key.to_vec(), value.to_vec()));
            Ok(())
        })
        .await
        .unwrap();
    }
    let mut log = Vec::new();
    mem.iterate_pending_log(&mut |_, entry| {
        log.push(entry.to_vec());
        Ok(ControlFlow::Continue(()))
    })
    .await
    .unwrap();
    (nodes, aux, log, mem.get_meta().await.unwrap())
}

/// One round of what `build` does for a trained index, as the sweep runs it:
/// plan, load the codes the shared cache lacks for the plan, merge. Training is
/// `build`'s own.
async fn merge_round(engine: &mut DiskAnn<MemoryNodeStore>) {
    if engine.state().await.unwrap().is_none() {
        return engine.build().await.unwrap();
    }
    let plan = engine.merge_plan().await.unwrap();
    engine.load_codes(&plan).await.unwrap();
    engine.merge(plan).await.unwrap();
}

/// Writes the graph in both layouts: records that carry their neighbours'
/// codes into `store`, and records of ids only with every code kept once
/// beside them into `resident_store`.
///
/// `LIVE=<n>` grows the graph as a live database does: the quantizer trains
/// on the write that reaches the training threshold, and pending inserts are
/// merged every `n` inserts, as the background sweep merges whatever arrived
/// since its last pass. Unset, the graph is built once at the end.
/// `PENDING=<n>` leaves the last `n` inserts unmerged.
///
/// `RESIDENT_BUILD=1` grows the graph with resident codes instead, `CACHE=1`
/// with the shared code cache a node's engine carries, and writes it into
/// `resident_store` as built. Query this layout with `ENGINE=resident`.
/// It prints the time spent merging and a digest of every record and code,
/// excluding training's random tag, so two builds can be compared.
async fn build_diskann(
    vectors: &[Vec<f32>],
    store: &RegolithStore,
    resident_store: &RegolithStore,
) {
    let start = Instant::now();
    let resident_build = std::env::var("RESIDENT_BUILD").is_ok();
    let mut engine = DiskAnn::try_new(
        MemoryNodeStore::new(),
        Metric::Cosine,
        params(resident_build),
        7,
    )
    .unwrap();
    if std::env::var("CACHE").is_ok() {
        engine = engine.with_codes(Arc::new(CodeCache::default()));
    }
    let live: usize = env("LIVE", "0").parse().unwrap();
    let pending: usize = env("PENDING", "0").parse().unwrap();
    let merged = vectors.len() - pending;
    let mut merges = 0;
    let mut merging = std::time::Duration::ZERO;
    let mut trained = false;
    for (i, v) in vectors.iter().enumerate() {
        engine.insert(NodeId(i as u64 + 1), v).await.unwrap();
        let n = i + 1;
        let due = live > 0 && n < merged && (!trained || n % live == 0);
        if n == merged || due {
            let merge = Instant::now();
            while engine.should_build().await.unwrap() {
                merge_round(&mut engine).await;
                merges += 1;
            }
            if trained {
                merging += merge.elapsed();
            }
            trained = trained || engine.state().await.unwrap().is_some();
        }
    }
    let m = engine.state().await.unwrap().unwrap().m as usize;
    eprintln!(
        "BUILD diskann m={m} live={live} pending={pending} merges={merges} in {:.1?}, \
         merging after training {merging:.1?}",
        start.elapsed()
    );

    let (nodes, aux, log, _) = snapshot(engine.store()).await;
    if resident_build {
        let digest = aux
            .iter()
            .filter(|(kind, _, _)| *kind != codec::TRAINED)
            .fold(0xcbf2_9ce4_8422_2325u64, |hash, (kind, key, value)| {
                [&[*kind][..], key, value]
                    .into_iter()
                    .flatten()
                    .fold(hash, |h, b| {
                        (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3)
                    })
            });
        eprintln!("RECORDS digest={digest:016x} entries={}", aux.len());
        drop(engine);
        write(resident_store, RESIDENT, &nodes, &aux, &log, None).await;
        return;
    }
    drop(engine);
    let (records, shared): (Aux, Aux) = aux
        .into_iter()
        .partition(|(kind, _, _)| *kind == codec::GRAPH);
    let mut resident = shared.clone();
    for (_, key, value) in &records {
        let record = codec::decode_record(value, m).unwrap();
        resident.push((
            codec::GRAPH,
            key.clone(),
            codec::encode_ids(&record.neighbors),
        ));
        resident.push((codec::CODE, key.clone(), record.code));
    }
    let graph_mib = |aux: &Aux| {
        aux.iter()
            .filter(|(kind, _, _)| *kind == codec::GRAPH)
            .map(|(_, _, v)| v.len())
            .sum::<usize>()
            >> 20
    };
    eprintln!(
        "RECORDS with codes={} MiB ids only={} MiB resident codes={} MiB",
        graph_mib(&records),
        graph_mib(&resident),
        (vectors.len() * m) >> 20
    );

    let mut with_codes = shared;
    with_codes.extend(records);
    write(store, RECORDS, &nodes, &with_codes, &log, None).await;
    write(resident_store, RESIDENT, &nodes, &resident, &log, None).await;
}

/// Builds the graph with resident codes from the start, as an index created
/// with `residentCodes` does, so its records are keyed by cluster. `LIVE` and
/// `PENDING` mean what they do for [`build_diskann`].
async fn build_clustered(vectors: &[Vec<f32>], store: &RegolithStore) {
    let start = Instant::now();
    let mut engine =
        DiskAnn::try_new(MemoryNodeStore::new(), Metric::Cosine, params(true), 7).unwrap();
    let live: usize = env("LIVE", "0").parse().unwrap();
    let pending: usize = env("PENDING", "0").parse().unwrap();
    let merged = vectors.len() - pending;
    let (mut merges, mut merging) = (0, std::time::Duration::ZERO);
    let mut trained = false;
    for (i, v) in vectors.iter().enumerate() {
        engine.insert(NodeId(i as u64 + 1), v).await.unwrap();
        let n = i + 1;
        let due = live > 0 && n < merged && (!trained || n % live == 0);
        if n == merged || due {
            let started = Instant::now();
            while engine.should_build().await.unwrap() {
                engine.build().await.unwrap();
                merges += 1;
            }
            if trained {
                merging += started.elapsed();
            }
            trained = trained || engine.state().await.unwrap().is_some();
        }
    }
    let (nodes, aux, log, _) = snapshot(engine.store()).await;
    let mut clusters = std::collections::BTreeSet::new();
    for (kind, key, _) in &aux {
        if *kind == codec::GRAPH && key.len() == 12 {
            clusters.insert(key[..4].to_vec());
        }
    }
    eprintln!(
        "BUILD clustered live={live} pending={pending} merges={merges} merging={merging:.1?} \
         clusters={} in {:.1?}",
        clusters.len(),
        start.elapsed()
    );
    drop(engine);
    write(store, CLUSTERED, &nodes, &aux, &log, None).await;
}

async fn build_hnsw(vectors: &[Vec<f32>], store: &RegolithStore) {
    let start = Instant::now();
    let mut engine = Hnsw::new(
        MemoryNodeStore::new(),
        Metric::Cosine,
        Params::new(DEFAULT_M),
        7,
    );
    for (i, v) in vectors.iter().enumerate() {
        engine.insert(NodeId(i as u64 + 1), v).await.unwrap();
    }
    eprintln!("BUILD hnsw in {:.1?}", start.elapsed());
    let (nodes, aux, log, meta) = snapshot(engine.store()).await;
    write(store, HNSW, &nodes, &aux, &log, meta).await;
}

async fn build_ivfpq(vectors: &[Vec<f32>], store: &RegolithStore) {
    let start = Instant::now();
    let mut engine = IvfPq::try_new(
        MemoryNodeStore::new(),
        Metric::Cosine,
        IvfPqParams::default(),
        7,
    )
    .unwrap();
    for (i, v) in vectors.iter().enumerate() {
        engine.insert(NodeId(i as u64 + 1), v).await.unwrap();
    }
    engine.build().await.unwrap();
    eprintln!("BUILD ivfpq in {:.1?}", start.elapsed());
    let (nodes, aux, log, meta) = snapshot(engine.store()).await;
    write(store, IVFPQ, &nodes, &aux, &log, meta).await;
}

async fn build(n: usize, q: usize, dims: usize, dir: &Path) {
    let (vectors, queries) = corpus(n, q, dims);
    let start = Instant::now();
    let truth = truth(&vectors, &queries);
    eprintln!(
        "TRUTH {} queries over {}x{dims} in {:.1?}",
        queries.len(),
        vectors.len(),
        start.elapsed()
    );
    if let Ok(published) = std::env::var("CORPUS_DIR").map(|d| Path::new(&d).join("gt10.u64")) {
        if let Ok(bytes) = std::fs::read(published) {
            let ids: Vec<u64> = bytes
                .as_chunks::<8>()
                .0
                .iter()
                .map(|b| u64::from_le_bytes(*b))
                .collect();
            let agree: usize = ids
                .as_chunks::<K>()
                .0
                .iter()
                .zip(&truth)
                .map(|(theirs, ours)| ours.iter().filter(|id| theirs.contains(id)).count())
                .sum();
            eprintln!(
                "TRUTH agrees with the published top {K} on {:.4}",
                agree as f64 / (K * truth.len()) as f64
            );
        }
    }
    let floats: Vec<u8> = queries
        .iter()
        .flatten()
        .flat_map(|f| f.to_le_bytes())
        .collect();
    std::fs::write(dir.join("queries.f32"), floats).unwrap();
    let ids: Vec<u8> = truth
        .iter()
        .flatten()
        .flat_map(|id| id.to_le_bytes())
        .collect();
    std::fs::write(dir.join("truth.u64"), ids).unwrap();
    std::fs::write(dir.join("dims"), dims.to_string()).unwrap();
    std::fs::write(dir.join("count"), vectors.len().to_string()).unwrap();

    let store =
        RegolithStore::open_with_options(dir.join("db"), RegolithStoreOptions::new()).unwrap();
    let split = std::env::var("SPLIT").is_ok();
    let open_split = |name: &str| {
        split.then(|| {
            RegolithStore::open_with_options(dir.join(name), RegolithStoreOptions::new()).unwrap()
        })
    };
    let resident = open_split("db-resident");
    let clustered = open_split("db-clustered");
    for engine in env("ENGINES", "diskann,hnsw,ivfpq").split(',') {
        match engine {
            "diskann" => build_diskann(&vectors, &store, resident.as_ref().unwrap_or(&store)).await,
            "clustered" => build_clustered(&vectors, clustered.as_ref().unwrap_or(&store)).await,
            "hnsw" => build_hnsw(&vectors, &store).await,
            "ivfpq" => build_ivfpq(&vectors, &store).await,
            other => panic!("unknown engine {other}"),
        }
    }
    for split in [resident, clustered].into_iter().flatten() {
        split.close().await.ok();
    }
    store.close().await.ok();
}

/// Peak resident set in MiB from `VmHWM` on Linux; elsewhere only the current
/// RSS from `ps`, which the label says.
fn rss() -> String {
    let peak_kib = std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status
                .lines()
                .find_map(|l| l.strip_prefix("VmHWM:"))
                .and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
        });
    if let Some(kib) = peak_kib {
        return format!("peak={}MiB", kib >> 10);
    }
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .unwrap();
    match String::from_utf8_lossy(&out.stdout).trim().parse::<u64>() {
        Ok(kib) => format!("current={}MiB", kib >> 10),
        Err(_) => "unknown".to_string(),
    }
}

/// Builds `engine`'s index over `txn` as `$e` and evaluates `$body` with it;
/// `codes` is the cache every DiskANN search on the store shares, as a node
/// shares it: resident codes, and the pending list copy.
macro_rules! with_engine {
    ($engine:expr, $txn:expr, $codes:expr, $e:ident => $body:expr) => {
        match $engine {
            "diskann" => {
                let kv = KvNodeStore::new($txn, COLLECTION, RECORDS, 0);
                let $e = DiskAnn::try_new(kv, Metric::Cosine, params(false), 7)
                    .unwrap()
                    .with_codes($codes.clone());
                $body
            }
            "resident" => {
                let kv = KvNodeStore::new($txn, COLLECTION, RESIDENT, 0);
                let $e = DiskAnn::try_new(kv, Metric::Cosine, params(true), 7)
                    .unwrap()
                    .with_codes($codes.clone());
                $body
            }
            "clustered" => {
                let kv = KvNodeStore::new($txn, COLLECTION, CLUSTERED, 0);
                let $e = DiskAnn::try_new(kv, Metric::Cosine, params(true), 7)
                    .unwrap()
                    .with_codes($codes.clone());
                $body
            }
            "hnsw" => {
                let kv = KvNodeStore::new($txn, COLLECTION, HNSW, 0);
                let $e = Hnsw::new(kv, Metric::Cosine, Params::new(DEFAULT_M), 7);
                $body
            }
            "ivfpq" => {
                let kv = KvNodeStore::new($txn, COLLECTION, IVFPQ, 0);
                let $e = IvfPq::try_new(kv, Metric::Cosine, IvfPqParams::default(), 7).unwrap();
                $body
            }
            other => panic!("unknown engine {other}"),
        }
    };
}

struct Run {
    label: String,
    effort: Option<usize>,
    passes: usize,
    queries: Arc<Vec<Vec<f32>>>,
    truth: Vec<Vec<u64>>,
    warmup: Vec<Vec<f32>>,
    stats: Arc<Statistics>,
}

impl Run {
    async fn measure<E>(&self, engine: &E)
    where
        E: VectorIndexEngine,
    {
        let q = self.queries.len();
        let effort = self
            .effort
            .map_or_else(|| "default".to_string(), |e| e.to_string());
        for query in &self.warmup {
            engine
                .search(query.as_slice(), K, self.effort)
                .await
                .unwrap();
        }
        for pass in 0..self.passes {
            self.stats.reset();
            let mut latencies = Vec::with_capacity(q);
            let mut hits = 0;
            for (query, want) in self.queries.iter().zip(&self.truth) {
                let start = Instant::now();
                let got = engine
                    .search(query.as_slice(), K, self.effort)
                    .await
                    .unwrap();
                latencies.push(start.elapsed().as_nanos());
                hits += got.iter().filter(|n| want.contains(&n.id.0)).count();
            }
            let total: u128 = latencies.iter().sum();
            latencies.sort();
            let ms = |nanos: u128| nanos as f64 / 1e6;
            eprintln!(
                "RESULT {} effort={effort} pass{pass}: recall@{K}={:.4} mean={:.2}ms \
                 p50={:.2}ms p99={:.2}ms cache_misses={}",
                self.label,
                hits as f64 / (K * q) as f64,
                ms(total) / q as f64,
                ms(latencies[q / 2]),
                ms(latencies[q * 99 / 100]),
                self.stats.get_ticker(Ticker::BlockCacheMiss) / q as u64,
            );
        }
        eprintln!("RSS {} {}", self.label, rss());
    }

    /// Queries per second with `threads` searches in flight, each a task on
    /// its own worker of a pool and its own read transaction, after the
    /// latency passes.
    async fn throughput(
        &self,
        store: &Arc<RegolithStore>,
        engine: &str,
        codes: &Arc<CodeCache>,
        threads: usize,
    ) {
        let pool = workers::Pool::start(workers::Config::unplaced(threads)).unwrap();
        let start = Instant::now();
        let mut done = Vec::with_capacity(threads);
        for worker in 0..threads {
            let (store, codes) = (Arc::clone(store), Arc::clone(codes));
            let (queries, effort) = (Arc::clone(&self.queries), self.effort);
            let engine = engine.to_string();
            done.push(
                pool.submit(workers::Target::Worker(worker), move || async move {
                    let mut txn = store.new_txn(true).await.unwrap();
                    let mut latencies = Vec::with_capacity(queries.len());
                    with_engine!(engine.as_str(), &mut txn, codes, e => {
                        for query in queries.iter() {
                            let start = Instant::now();
                            e.search(query.as_slice(), K, effort).await.unwrap();
                            latencies.push(start.elapsed().as_nanos());
                        }
                    });
                    txn.discard();
                    latencies
                })
                .await
                .unwrap(),
            );
        }
        let mut latencies = Vec::with_capacity(threads * self.queries.len());
        for completion in done {
            latencies.extend(completion.await.unwrap());
        }
        let qps = (threads * self.queries.len()) as f64 / start.elapsed().as_secs_f64();
        latencies.sort();
        let q = latencies.len();
        let ms = |nanos: u128| nanos as f64 / 1e6;
        pool.stop().await.unwrap();
        eprintln!(
            "QPS {} effort={} threads={threads}: {qps:.0} p50={:.2}ms p99={:.2}ms",
            self.label,
            self.effort
                .map_or_else(|| "default".to_string(), |e| e.to_string()),
            ms(latencies[q / 2]),
            ms(latencies[q * 99 / 100]),
        );
    }
}

async fn query(dir: &Path, engine: &str, profile: &str, effort: Option<usize>, passes: usize) {
    let dims: usize = std::fs::read_to_string(dir.join("dims"))
        .unwrap()
        .parse()
        .unwrap();
    let ids: Vec<u64> = std::fs::read(dir.join("truth.u64"))
        .unwrap()
        .as_chunks::<8>()
        .0
        .iter()
        .map(|b| u64::from_le_bytes(*b))
        .collect();
    let stats = Arc::new(Statistics::new());
    let run = Run {
        label: format!("{profile}/{engine}"),
        effort,
        passes,
        queries: Arc::new(read_f32(&dir.join("queries.f32"), dims)),
        truth: ids.as_chunks::<K>().0.iter().map(|t| t.to_vec()).collect(),
        warmup: std::env::var("WARMUP")
            .map_or_else(|_| Vec::new(), |p| read_f32(Path::new(&p), dims)),
        stats: stats.clone(),
    };

    let mut options = match profile {
        "server" => RegolithStoreOptions::new(),
        _ => RegolithStoreOptions::embedded(),
    };
    options.engine = options.engine.statistics(Some(stats));
    let store =
        Arc::new(RegolithStore::open_with_options(dir.join(env("DB", "db")), options).unwrap());
    let budget = std::env::var("BUDGET").map_or_else(
        |_| MemoryBudget::unlimited(),
        |bytes| MemoryBudget::new(bytes.parse().unwrap()),
    );
    let codes = Arc::new(CodeCache::with_budget(budget.clone()));
    let mut txn = store.new_txn(true).await.unwrap();
    with_engine!(engine, &mut txn, codes, e => run.measure(&e).await);
    txn.discard();
    let threads: usize = env("THREADS", "0").parse().unwrap();
    if threads > 0 {
        run.throughput(&store, engine, &codes, threads).await;
    }
    eprintln!(
        "BUDGET {} limit={} used={} codes={}",
        run.label,
        budget.limit(),
        budget.used(),
        codes.resident_bytes()
    );
    store.close().await.ok();
}

/// Every GRAPH and CODE entry and the graph state, folded into one number: two
/// catch-ups of one backlog must end with the same graph whatever they read
/// their codes from.
async fn graph_digest(store: &RegolithStore) -> (u64, usize) {
    let mut txn = store.new_txn(true).await.unwrap();
    let kv = KvNodeStore::new(&mut txn, COLLECTION, RESIDENT, 0);
    let (mut digest, mut entries) = (0xcbf2_9ce4_8422_2325u64, 0);
    for kind in [codec::GRAPH, codec::CODE, codec::GRAPH_STATE] {
        kv.iterate_aux(kind, b"", &mut |key, value| {
            entries += 1;
            digest = [&[kind][..], key, value]
                .into_iter()
                .flatten()
                .fold(digest, |h, b| {
                    (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3)
                });
            Ok(())
        })
        .await
        .unwrap();
    }
    drop(kv);
    txn.discard();
    (digest, entries)
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

/// FNV-1a over `part` after its length, so no two sequences of parts run
/// together and one changed byte always changes the result.
fn fnv(digest: u64, part: &[u8]) -> u64 {
    (part.len() as u64)
        .to_le_bytes()
        .iter()
        .chain(part)
        .fold(digest, |h, b| {
            (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3)
        })
}

/// The entries of one tag of one vector index epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Tally {
    entries: u64,
    digest: u64,
}

impl Default for Tally {
    fn default() -> Self {
        Self {
            entries: 0,
            digest: FNV_OFFSET,
        }
    }
}

/// Collection short id, index id, and the epoch a key names, if it names one.
type Epoch = (u32, u32, Option<u32>);

/// What [`digest_indexes`] reads of a store's vector indexes.
#[derive(Default)]
struct IndexDigests {
    tags: BTreeMap<(Epoch, String), Tally>,
    /// The graph state, trained state and epoch pointers, decoded.
    decoded: Vec<String>,
}

/// A number in a key and the separator after it.
fn component(key: &[u8]) -> Option<(&[u8], u32)> {
    let (rest, value) = decode_uvarint_ascending(key).ok()?;
    Some((rest.strip_prefix(b"/")?, u32::try_from(value).ok()?))
}

/// The epoch and tag of a vector index key, its namespace stripped. `None` for
/// any other key: a document's has a letter where these have an index id.
fn vector_key(key: &[u8]) -> Option<(Epoch, String)> {
    if let Some(rest) = key.strip_prefix(b"/vplog/") {
        let mut parts = std::str::from_utf8(rest).ok()?.splitn(4, '/');
        let mut number = || parts.next()?.parse().ok();
        return Some(((number()?, number()?, Some(number()?)), "log".into()));
    }
    if let Some(rest) = key.strip_prefix(b"/vmeta/") {
        let (rest, collection) = component(rest)?;
        let (pointer, index) = component(rest)?;
        let pointer = String::from_utf8_lossy(pointer).into_owned();
        return Some(((collection, index, None), pointer));
    }
    let (rest, collection) = component(key.strip_prefix(b"/")?)?;
    let (rest, index) = component(rest)?;
    let (rest, epoch) = component(rest)?;
    let tag = match *rest.first()? {
        codec::GRAPH => "graph",
        codec::CODE => "code",
        codec::GRAPH_STATE => "state",
        codec::TRAINED => "trained",
        codec::CODEBOOK => "codebook",
        codec::DELETED => "deleted",
        b'n' => "nodes",
        b'm' => "meta",
        other => return Some(((collection, index, Some(epoch)), format!("0x{other:02x}"))),
    };
    Some(((collection, index, Some(epoch)), tag.into()))
}

/// Every vector index entry of the store at `path`, opened read-only: a
/// node's, under its datastore namespace, or one this harness built, under
/// none.
fn digest_indexes(path: &Path) -> IndexDigests {
    let txn = RegolithTxn::open_read_only(path, RegolithStoreOptions::new()).unwrap();
    let mut found = IndexDigests::default();
    workers::block_on(async {
        for namespace in [&b"d"[..], b""] {
            let prefix = [namespace, b"/"].concat();
            let mut entries = txn
                .iterator(IterOptions::default().with_prefix(prefix))
                .await
                .unwrap();
            while let Some(pair) = entries.next().await.unwrap() {
                let key = &pair.key[namespace.len()..];
                let Some((epoch, tag)) = vector_key(key) else {
                    continue;
                };
                let (collection, index, build) = epoch;
                let at = format!("collection={collection} index={index}");
                match (tag.as_str(), build) {
                    ("state", Some(build)) => {
                        let state = codec::decode_graph_state(&pair.value).unwrap();
                        found.decoded.push(format!(
                            "STATE {at} epoch={build} generation={} live={} entry={:?}",
                            state.generation, state.live, state.entry
                        ));
                    }
                    ("trained", Some(build)) => {
                        let trained = codec::decode_trained(&pair.value).unwrap();
                        found.decoded.push(format!(
                            "TRAINED {at} epoch={build} dimensions={} m={} training={:?}",
                            trained.dimensions, trained.m, trained.training
                        ));
                    }
                    (pointer, None) => found
                        .decoded
                        .push(format!("EPOCH {at} {pointer}={:02x?}", &pair.value[..])),
                    _ => {}
                }
                let tally = found.tags.entry((epoch, tag)).or_default();
                tally.entries += 1;
                tally.digest = fnv(fnv(tally.digest, key), &pair.value);
            }
        }
    })
    .unwrap();
    // A tag with nothing in it is printed too, so two reports line up.
    let epochs: Vec<Epoch> = found.tags.keys().map(|(epoch, _)| *epoch).collect();
    for epoch in epochs.into_iter().filter(|epoch| epoch.2.is_some()) {
        for tag in ["graph", "code", "state", "log", "nodes"] {
            found.tags.entry((epoch, tag.into())).or_default();
        }
    }
    found
}

/// `PHASE=digest`.
fn digest(path: &Path) {
    let found = digest_indexes(path);
    let (mut entries, mut all) = (0, FNV_OFFSET);
    for ((epoch, tag), tally) in &found.tags {
        let (collection, index, build) = *epoch;
        let build = build.map_or_else(|| "-".to_string(), |build| build.to_string());
        let line = format!(
            "collection={collection} index={index} epoch={build} tag={tag} entries={} \
             digest={:016x}",
            tally.entries, tally.digest
        );
        entries += tally.entries;
        all = fnv(all, line.as_bytes());
        println!("VECTOR {line}");
    }
    for line in &found.decoded {
        println!("{line}");
    }
    println!("ALL entries={entries} digest={all:016x}");
}

/// The digest phase reads every tag of a node's store, and one changed byte
/// changes the digest of the tag it is under and no other.
#[test]
fn the_digest_finds_one_changed_byte() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    workers::block_on(async {
        let store = RegolithStore::open(path).unwrap();
        let db = Arc::new(DB::with_options(store, DbOptions::default()).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type Digest { embedding: [Float32!] @index(vector: {dimensions: 4, \
             diskann: {R: 8, m: 2, residentCodes: true}}) }",
        )
        .await
        .unwrap();
        let collection = db.get_collection("Digest").unwrap().unwrap();
        let desc = collection.get_indexes()[0].clone();
        let index = VectorIndex::try_new(collection.resolved_root_id(), desc.clone()).unwrap();
        let txn = db.new_txn(false).await.unwrap();
        {
            let mut data = txn.datastore().unwrap();
            let store = KvNodeStore::new(
                &mut data,
                collection.resolved_root_id(),
                desc.id,
                LIVE_EPOCH,
            );
            let mut graph =
                DiskAnn::try_new(store, Metric::Cosine, index.diskann_params(), 7).unwrap();
            let vector = |id: u64| [1.0, id as f32, (id * 7 % 13) as f32, 1.0];
            for id in 1..=300 {
                graph.insert(NodeId(id), &vector(id)).await.unwrap();
            }
            graph.build().await.unwrap();
            for id in 301..=320 {
                graph.insert(NodeId(id), &vector(id)).await.unwrap();
            }
        }
        txn.commit().await.unwrap();
        db.close().await.unwrap();
    })
    .unwrap();

    let before = digest_indexes(path);
    for tag in ["graph", "code", "state", "log", "nodes"] {
        let found =
            |((_, found), tally): (&(Epoch, String), &Tally)| found == tag && tally.entries > 0;
        assert!(before.tags.iter().any(found), "no {tag} entry");
    }
    assert!(digest_indexes(path).tags == before.tags);

    workers::block_on(async {
        let store = RegolithStore::open(path).unwrap();
        let mut txn = store.new_txn(false).await.unwrap();
        let mut entries = txn
            .iterator(IterOptions::default().with_prefix(b"d/".to_vec()))
            .await
            .unwrap();
        let (key, mut value) = loop {
            let pair = entries.next().await.unwrap().expect("a graph record");
            if vector_key(&pair.key[1..]).is_some_and(|(_, tag)| tag == "graph") {
                break (pair.key.to_vec(), pair.value.to_vec());
            }
        };
        drop(entries);
        *value.last_mut().unwrap() ^= 1;
        txn.set(&key, &value).await.unwrap();
        txn.commit().await.unwrap();
        store.close().await.unwrap();
    })
    .unwrap();

    let after = digest_indexes(path);
    let changed: Vec<&str> = before
        .tags
        .iter()
        .filter(|(at, tally)| after.tags.get(at) != Some(tally))
        .map(|((_, tag), _)| tag.as_str())
        .collect();
    assert_eq!(changed, ["graph"]);
    assert_eq!(before.tags.len(), after.tags.len());
}

/// The CPU time, in clock ticks, that a process or thread `stat` file reports.
fn stat_ticks(path: &Path) -> Option<u64> {
    let stat = std::fs::read_to_string(path).ok()?;
    // The command name may hold spaces; the fields after it do not.
    let fields: Vec<&str> = stat.rsplit_once(") ")?.1.split(' ').collect();
    Some(fields.get(11)?.parse::<u64>().ok()? + fields.get(12)?.parse::<u64>().ok()?)
}

/// The ticks the process has run, less those of its live threads but this one:
/// around a merge, what the calling thread and the threads the merge started
/// and ended took.
fn merge_ticks() -> Option<u64> {
    let this = std::fs::read_link("/proc/thread-self").ok()?;
    let mut ticks = stat_ticks(Path::new("/proc/self/stat"))?;
    for task in std::fs::read_dir("/proc/self/task").ok()? {
        let task = task.ok()?;
        if this.file_name() != Some(&task.file_name()) {
            ticks = ticks.saturating_sub(stat_ticks(&task.path().join("stat")).unwrap_or(0));
        }
    }
    Some(ticks)
}

/// The clock ticks of a second in `/proc` CPU times.
const TICKS_PER_SECOND: f64 = 100.0;

async fn catchup(dir: &Path) {
    use std::sync::atomic::{AtomicU64, Ordering};

    let store = RegolithStore::open_with_options(
        dir.join(env("DB", "db-resident")),
        RegolithStoreOptions::new(),
    )
    .unwrap();
    let cache = std::env::var("CACHE").is_ok().then(|| {
        let budget = std::env::var("BUDGET").map_or_else(
            |_| MemoryBudget::unlimited(),
            |bytes| MemoryBudget::new(bytes.parse().unwrap()),
        );
        Arc::new(CodeCache::with_budget(budget))
    });
    fn engine<S>(kv: S, cache: &Option<Arc<CodeCache>>) -> DiskAnn<S>
    where
        S: VectorNodeStore,
    {
        let engine = DiskAnn::try_new(kv, Metric::Cosine, params(true), 7).unwrap();
        match cache {
            Some(cache) => engine.with_codes(cache.clone()),
            None => engine,
        }
    }

    let workers: usize = env("WORKERS", "1").parse().unwrap();
    let reads = AtomicU64::new(0);
    let (mut merges, mut vectors) = (0, 0);
    let mut cpu = Some(0);
    let (mut planning, mut merging, mut committing) = (
        std::time::Duration::ZERO,
        std::time::Duration::ZERO,
        std::time::Duration::ZERO,
    );
    loop {
        let started = Instant::now();
        let mut snapshot = store.new_txn(true).await.unwrap();
        let plan = {
            let planner = engine(
                KvNodeStore::new(&mut snapshot, COLLECTION, RESIDENT, 0),
                &cache,
            );
            let plan = planner.merge_plan().await.unwrap();
            if !plan.is_empty() {
                planner.load_codes(&plan).await.unwrap();
            }
            plan
        };
        snapshot.discard();
        planning += started.elapsed();
        if plan.is_empty() {
            break;
        }

        let started = Instant::now();
        let ticks = merge_ticks();
        let before = reads.load(Ordering::Relaxed);
        let mut txn = if workers > 1 {
            store.new_blocking_txn().await.unwrap()
        } else {
            store.new_txn(false).await.unwrap()
        };
        let outcome = {
            let kv = KvNodeStore::new(&mut txn, COLLECTION, RESIDENT, 0).counting_reads(&reads);
            engine(kv, &cache)
                .with_merge_crew(MergeCrew::new(workers))
                .merge(plan)
                .await
                .unwrap()
        };
        let merged = started.elapsed();
        merging += merged;
        cpu = cpu
            .zip(ticks.zip(merge_ticks()))
            .map(|(total, (start, end))| total + end.saturating_sub(start));
        let started = Instant::now();
        txn.commit().await.unwrap();
        committing += started.elapsed();
        merges += 1;
        vectors += outcome.consumed;
        eprintln!(
            "MERGE {merges}: {} vectors in {merged:.1?}, {} entries read from the transaction",
            outcome.consumed,
            reads.load(Ordering::Relaxed) - before,
        );
    }
    let total = planning + merging + committing;
    let (digest, entries) = graph_digest(&store).await;
    eprintln!(
        "CATCHUP workers={workers} cache={} merges={merges} vectors={vectors} total={total:.1?} \
         plan={planning:.1?} merge={merging:.1?} merge_cpu={} commit={committing:.1?} reads={} \
         per_vector={:.0} \
         rate={:.0}/s digest={digest:016x} entries={entries} cache_bytes={}",
        cache.is_some(),
        cpu.map_or_else(
            || "n/a".to_string(),
            |ticks| format!("{:.1}s", ticks as f64 / TICKS_PER_SECOND)
        ),
        reads.load(Ordering::Relaxed),
        reads.load(Ordering::Relaxed) as f64 / vectors.max(1) as f64,
        vectors as f64 / total.as_secs_f64(),
        cache.as_ref().map_or(0, |cache| cache.resident_bytes()),
    );
    store.close().await.ok();
}

/// One search as a request runs it: a read transaction on a worker, and the
/// node's shared cache.
async fn search_once(store: &RegolithStore, codes: &Arc<CodeCache>, query: &[f32]) {
    let mut txn = store.new_txn(true).await.unwrap();
    {
        let kv = KvNodeStore::new(&mut txn, COLLECTION, RESIDENT, 0);
        let engine = DiskAnn::try_new(kv, Metric::Cosine, params(true), 7)
            .unwrap()
            .with_codes(codes.clone());
        engine.search(query, K, None).await.unwrap();
    }
    txn.discard();
}

/// Merges the whole backlog as the sweep does, on the worker it is called on:
/// one thread merges there, and more on a thread of their own, placed by
/// `class`. How many vectors it took in.
async fn merge_backlog(
    store: Arc<RegolithStore>,
    codes: Arc<CodeCache>,
    threads: usize,
    class: workers::ThreadClass,
    pool: workers::Pool,
) -> usize {
    let mut vectors = 0;
    loop {
        let mut snapshot = store.new_txn(true).await.unwrap();
        let plan = {
            let kv = KvNodeStore::new(&mut snapshot, COLLECTION, RESIDENT, 0);
            let planner = DiskAnn::try_new(kv, Metric::Cosine, params(true), 7)
                .unwrap()
                .with_codes(codes.clone());
            let plan = planner.merge_plan().await.unwrap();
            if !plan.is_empty() {
                planner.load_codes(&plan).await.unwrap();
            }
            plan
        };
        snapshot.discard();
        if plan.is_empty() {
            return vectors;
        }
        let merge = {
            let (store, codes) = (store.clone(), codes.clone());
            async move {
                let mut txn = if threads > 1 {
                    store.new_blocking_txn().await.unwrap()
                } else {
                    store.new_txn(false).await.unwrap()
                };
                let outcome = {
                    let kv = KvNodeStore::new(&mut txn, COLLECTION, RESIDENT, 0);
                    DiskAnn::try_new(kv, Metric::Cosine, params(true), 7)
                        .unwrap()
                        .with_codes(codes)
                        .with_merge_crew(MergeCrew::new(threads))
                        .merge(plan)
                        .await
                        .unwrap()
                };
                txn.commit().await.unwrap();
                outcome.consumed
            }
        };
        vectors += if threads > 1 {
            let (report, merged) = futures::channel::oneshot::channel();
            let pool = pool.clone();
            let thread = std::thread::spawn(move || {
                pool.place_current_thread(class);
                let _ = report.send(workers::block_on(merge).unwrap());
            });
            let merged = merged.await.unwrap();
            thread.join().unwrap();
            merged
        } else {
            merge.await
        };
    }
}

fn load_average() -> String {
    std::fs::read_to_string("/proc/loadavg").map_or_else(
        |_| "n/a".to_string(),
        |load| load.split(' ').take(3).collect::<Vec<_>>().join(" "),
    )
}

async fn interfere(dir: &Path) {
    use std::sync::atomic::{AtomicBool, Ordering};

    let pool = storage::start_pool(workers::Config::default(), None).unwrap();
    let store = Arc::new(
        RegolithStore::open_with_options(
            dir.join(env("DB", "db-resident")),
            RegolithStoreOptions::new().placed_on(&pool),
        )
        .unwrap(),
    );
    let dims: usize = std::fs::read_to_string(dir.join("dims"))
        .unwrap()
        .parse()
        .unwrap();
    let queries = Arc::new(read_f32(&dir.join("queries.f32"), dims));
    let codes = Arc::new(CodeCache::default());
    let clients = match env("CLIENTS", "workers").as_str() {
        "workers" => pool.workers(),
        count => count.parse().unwrap(),
    };
    let threads: usize = env("MERGE", "0").parse().unwrap();
    let class = match env("PLACE", "index-merge").as_str() {
        "index-merge" => workers::ThreadClass::IndexMerge,
        "periodic" => workers::ThreadClass::Periodic,
        other => panic!("unknown placement {other}"),
    };
    eprintln!("POOL {}", pool.report());

    let stop = Arc::new(AtomicBool::new(false));
    let running: Vec<_> = (0..clients)
        .map(|client| {
            let (pool, store, codes) = (pool.clone(), store.clone(), codes.clone());
            let (queries, stop) = (queries.clone(), stop.clone());
            std::thread::spawn(move || {
                pool.place_current_thread(workers::ThreadClass::Edge);
                let mut samples = Vec::new();
                for query in (client * 7..).map(|i| i % queries.len()) {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    let (store, codes, queries) = (store.clone(), codes.clone(), queries.clone());
                    let submitted = Instant::now();
                    let done = pool
                        .submit_and_wait(workers::Target::LeastLoaded, move || async move {
                            search_once(&store, &codes, &queries[query]).await;
                            Instant::now()
                        })
                        .unwrap();
                    samples.push((submitted, done));
                }
                samples
            })
        })
        .collect();
    if clients > 0 {
        std::thread::sleep(std::time::Duration::from_secs(5));
    }

    let load_before = load_average();
    let start = Instant::now();
    let mut merged = None;
    if threads > 0 {
        let (store, codes, inner) = (store.clone(), codes.clone(), pool.clone());
        let vectors = pool
            .submit(workers::Target::LeastLoaded, move || {
                merge_backlog(store, codes, threads, class, inner)
            })
            .await
            .unwrap()
            .await
            .unwrap();
        merged = Some((vectors, start.elapsed()));
    } else {
        let seconds = env("SECONDS", "30").parse().unwrap();
        std::thread::sleep(std::time::Duration::from_secs(seconds));
    }
    let end = Instant::now();
    let load_after = load_average();
    stop.store(true, Ordering::Relaxed);
    let mut latencies: Vec<u128> = running
        .into_iter()
        .flat_map(|client| client.join().unwrap())
        .filter(|(submitted, done)| *submitted >= start && *done <= end)
        .map(|(submitted, done)| done.duration_since(submitted).as_nanos())
        .collect();
    latencies.sort_unstable();
    let percentile = |percent: usize| match latencies.get(latencies.len() * percent / 100) {
        Some(nanos) => format!("{:.2}", *nanos as f64 / 1e6),
        None => "n/a".to_string(),
    };
    let (digest, entries) = graph_digest(&store).await;
    eprintln!(
        "INTERFERE merge={threads} place={class:?} clients={clients} searches={} rate={:.0}/s \
         p50={} p95={} p99={} ms merge_wall={} vectors={} digest={digest:016x} entries={entries} \
         load_before={load_before:?} load_after={load_after:?}",
        latencies.len(),
        latencies.len() as f64 / end.duration_since(start).as_secs_f64(),
        percentile(50),
        percentile(95),
        percentile(99),
        merged.map_or_else(
            || "n/a".to_string(),
            |(_, wall)| format!("{:.1}s", wall.as_secs_f64())
        ),
        merged.map_or(0, |(vectors, _)| vectors),
    );
    store.close().await.ok();
    pool.stop().await.unwrap();
}

#[test]
#[ignore]
fn vector_disk_cost() {
    workers::block_on(run_vector_disk_cost()).unwrap();
}

async fn run_vector_disk_cost() {
    let dir = std::path::PathBuf::from(env("DIR", "target/vector-disk-cost"));
    std::fs::create_dir_all(&dir).unwrap();
    match env("PHASE", "query").as_str() {
        "build" => {
            build(
                env("N", "100000").parse().unwrap(),
                env("Q", "200").parse().unwrap(),
                env("DIMS", "384").parse().unwrap(),
                &dir,
            )
            .await
        }
        "catchup" => catchup(&dir).await,
        "interfere" => interfere(&dir).await,
        "digest" => digest(&dir.join(env("DB", ""))),
        _ => {
            query(
                &dir,
                &env("ENGINE", "diskann"),
                &env("PROFILE", "server"),
                std::env::var("EFFORT")
                    .ok()
                    .filter(|e| !e.is_empty())
                    .map(|e| e.parse().unwrap()),
                env("PASSES", "2").parse().unwrap(),
            )
            .await
        }
    }
}
