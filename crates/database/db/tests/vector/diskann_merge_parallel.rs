//! A DiskANN merge on several threads commits byte for byte what the merge on
//! one thread commits: the same nodes, records, codes, graph state and pending
//! log, stopping at the same insert when its budget runs out.

use std::path::Path;
use std::sync::Arc;

use db::index::vector::budget::MemoryBudget;
use db::index::vector::engine::ann::VectorIndexEngine;
use db::index::vector::engine::diskann::{
    codec, CodeCache, DiskAnn, DiskAnnParams, MergeCrew, MergeOutcome, MERGE_TXN_BYTES,
};
use db::index::vector::engine::diskann::{Codes, Version};
use db::index::vector::merge_workers::VectorMergeWorkers;
use db::index::vector::store::{MemoryNodeStore, NodeId, VectorNodeStore};
use db::{DbDocMutator, DbOptions, DB};
use defra_core::vector::Metric;
use document::{Document, NormalValue};
use query::mutator::DocMutator;
use storage::corekv::{IterOptions, Store};
use storage::index::CollectionIndex;
use storage::RegolithStore;

use crate::diskann_engine::{corpus, params, CORPUS, DIMENSIONS, SEED};
use crate::diskann_streaming::{fresh, trained_store, value};

/// The threads the parallel side runs on.
const THREADS: usize = 4;

/// Small enough that a backlog below takes several merges.
const SMALL_BUDGET: u64 = 96 * 1024;

/// Room for every code of every version a test's merges load.
const AMPLE_ROOM: u64 = 1 << 30;

/// Room for a handful of the codes, not for the graph's.
const LITTLE_ROOM: u64 = 2 * 1024;

fn layout(resident_codes: bool) -> DiskAnnParams {
    DiskAnnParams {
        resident_codes,
        ..params()
    }
}

fn engine(store: MemoryNodeStore, resident_codes: bool) -> DiskAnn<MemoryNodeStore> {
    DiskAnn::try_new(store, Metric::Cosine, layout(resident_codes), SEED).unwrap()
}

/// A trained graph over the corpus, nothing pending.
async fn graph(resident_codes: bool) -> DiskAnn<MemoryNodeStore> {
    let (vectors, _) = corpus();
    let mut index = engine(MemoryNodeStore::new(), resident_codes);
    for (i, vector) in vectors.iter().enumerate() {
        index.insert(NodeId(i as u64 + 1), vector).await.unwrap();
    }
    index.build().await.unwrap();
    index
}

/// A vector near `center`, closer to it than to the rest of the corpus.
fn near(center: &[f32], seed: u64) -> Vec<f32> {
    center
        .iter()
        .zip(fresh(seed))
        .map(|(c, noise)| c + 0.05 * noise)
        .collect()
}

/// What the backlog of a test holds when its merges start.
#[derive(Debug, Clone, Copy)]
enum Backlog {
    /// Nodes the graph does not hold.
    New,
    /// New vectors for nodes of one neighbourhood, so one insert's walk reads
    /// the records and codes that inserts before it rewrite.
    Moved,
    /// Enough tombstones to consolidate, half of them inserted again before
    /// the merge, among new nodes.
    ReInserted,
    /// Every node deleted and consolidated by the merge that links new ones,
    /// which therefore starts from an empty graph.
    Emptied,
}

async fn backlog(resident_codes: bool, backlog: Backlog) -> MemoryNodeStore {
    let (vectors, _) = corpus();
    let mut index = graph(resident_codes).await;
    let new = |id: u64| NodeId(CORPUS as u64 + id);
    match backlog {
        Backlog::New => {
            for id in 1..=400 {
                index.insert(new(id), &fresh(0x5EED + id)).await.unwrap();
            }
        }
        Backlog::Moved => {
            // Nodes of the corpus, moved to around one of its vectors, and
            // new ones among them.
            for id in 1..=300 {
                index
                    .insert(NodeId(id), &near(&vectors[7], 0xB0B0 + id))
                    .await
                    .unwrap();
            }
            for id in 1..=100 {
                index
                    .insert(new(id), &near(&vectors[7], 0x5EED + id))
                    .await
                    .unwrap();
            }
        }
        Backlog::ReInserted => {
            for id in 1..=200 {
                assert!(index.delete(NodeId(id)).await.unwrap());
            }
            for id in 1..=100 {
                index.insert(NodeId(id), &fresh(0xD1E + id)).await.unwrap();
                index.insert(new(id), &fresh(0x5EED + id)).await.unwrap();
            }
        }
        Backlog::Emptied => {
            for id in 1..=CORPUS as u64 {
                assert!(index.delete(NodeId(id)).await.unwrap());
            }
            for id in 1..=300 {
                index.insert(new(id), &fresh(0x5EED + id)).await.unwrap();
            }
        }
    }
    index.store().clone()
}

#[derive(Debug, Clone, Copy)]
struct Merging {
    resident_codes: bool,
    threads: usize,
    budget: u64,
    /// The bytes of a shared code cache, if any.
    cache: Option<u64>,
    fill: Fill,
}

/// How the cache gets the codes a merge may rank by.
#[derive(Debug, Clone, Copy)]
enum Fill {
    /// The plan loads them, where its merge reads enough to pay for it.
    Plan,
    /// It starts each merge empty at the merge's version, and the walks keep
    /// what they read.
    Walks,
}

/// Merges `store`'s backlog to exhaustion, a plan and a merge per round as the
/// sweep runs them, on a copy of it. What each merge did, everything the store
/// holds after, and the most bytes the cache held after a merge.
async fn merged(store: &MemoryNodeStore, how: Merging) -> (Vec<MergeOutcome>, String, u64) {
    let mut index = engine(store.clone(), how.resident_codes)
        .with_merge_budget(how.budget)
        .with_merge_crew(MergeCrew::new(how.threads));
    let cache = how
        .cache
        .map(|room| Arc::new(CodeCache::with_budget(MemoryBudget::new(room))));
    if let Some(cache) = &cache {
        index = index.with_codes(cache.clone());
    }
    let mut rounds = Vec::new();
    let mut held = 0;
    loop {
        let plan = index.merge_plan().await.unwrap();
        if plan.is_empty() {
            return (rounds, format!("{:?}", index.store()), held);
        }
        match (how.fill, &cache) {
            (Fill::Walks, Some(cache)) => {
                let version = version(index.store()).await;
                cache.replace(version, Codes::default());
            }
            _ => index.load_codes(&plan).await.unwrap(),
        }
        rounds.push(index.merge(plan).await.unwrap());
        held = held.max(cache.as_ref().map_or(0, |cache| cache.resident_bytes()));
        assert!(rounds.len() < 500, "the merge is not making progress");
    }
}

/// The version a merge of `store` reads codes at.
async fn version(store: &MemoryNodeStore) -> Version {
    let trained = store.get_aux(codec::TRAINED, b"").await.unwrap().unwrap();
    let graph = store
        .get_aux(codec::GRAPH_STATE, b"")
        .await
        .unwrap()
        .unwrap();
    codec::decode_trained(&trained)
        .unwrap()
        .version(store.epoch(), &codec::decode_graph_state(&graph).unwrap())
}

/// Merges `what`'s backlog on one thread and on several, in both layouts, and
/// requires the same merges and the same store.
async fn assert_parity(what: Backlog, budget: u64) -> usize {
    let mut rounds = 0;
    for resident_codes in [false, true] {
        let store = backlog(resident_codes, what).await;
        let how = Merging {
            resident_codes,
            threads: 1,
            budget,
            cache: None,
            fill: Fill::Plan,
        };
        let (serial_rounds, serial, _) = merged(&store, how).await;
        {
            let threads = THREADS;
            let (parallel_rounds, parallel, _) = merged(&store, Merging { threads, ..how }).await;
            assert_eq!(
                parallel_rounds, serial_rounds,
                "{what:?}, resident codes {resident_codes}, {threads} threads: other merges"
            );
            assert!(
                parallel == serial,
                "{what:?}, resident codes {resident_codes}, {threads} threads: another store"
            );
        }
        rounds = serial_rounds.len();
    }
    rounds
}

#[test]
#[mantra_macros::req_test("defra.node.vector_merge_workers")]
fn new_vectors_merge_the_same_on_any_thread_count() {
    workers::block_on(async {
        assert_parity(Backlog::New, MERGE_TXN_BYTES).await;
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.node.vector_merge_workers")]
fn updates_of_nearby_nodes_merge_the_same_on_any_thread_count() {
    workers::block_on(async {
        assert_parity(Backlog::Moved, MERGE_TXN_BYTES).await;
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.node.vector_merge_workers")]
fn re_inserted_tombstones_merge_the_same_on_any_thread_count() {
    workers::block_on(async {
        assert_parity(Backlog::ReInserted, MERGE_TXN_BYTES).await;
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.node.vector_merge_workers")]
fn an_emptied_graph_merges_the_same_on_any_thread_count() {
    workers::block_on(async {
        let store = backlog(false, Backlog::Emptied).await;
        let mut index = engine(store, false);
        let plan = index.merge_plan().await.unwrap();
        assert_eq!(plan.deleted.len(), CORPUS, "the merge empties the graph");
        index.merge(plan).await.unwrap();
        assert!(index.state().await.unwrap().is_some());
        assert_parity(Backlog::Emptied, MERGE_TXN_BYTES).await;
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.node.vector_merge_workers")]
fn a_budget_stops_every_thread_count_at_the_same_insert() {
    workers::block_on(async {
        for what in [Backlog::New, Backlog::Moved, Backlog::ReInserted] {
            let rounds = assert_parity(what, SMALL_BUDGET).await;
            assert!(rounds > 1, "{what:?}: the budget never stopped a merge");
        }
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.node.vector_merge_workers")]
fn a_cache_the_budget_cannot_fill_merges_the_same_on_any_thread_count() {
    workers::block_on(async {
        let store = backlog(true, Backlog::Moved).await;
        let how = Merging {
            resident_codes: true,
            threads: 1,
            budget: MERGE_TXN_BYTES,
            cache: Some(LITTLE_ROOM),
            fill: Fill::Plan,
        };
        let (serial_rounds, serial, _) = merged(&store, how).await;
        let plain = merged(&store, Merging { cache: None, ..how }).await;
        assert!(serial == plain.1, "the cache changes nothing on one thread");
        let (parallel_rounds, parallel, _) = merged(
            &store,
            Merging {
                threads: THREADS,
                ..how
            },
        )
        .await;
        assert_eq!(parallel_rounds, serial_rounds);
        assert!(parallel == serial, "another store");
        let graph = index_codes(&store).await;
        assert!(
            graph as u64 * (DIMENSIONS as u64 / 2) > LITTLE_ROOM,
            "the budget holds every code"
        );
    })
    .unwrap()
}

/// The production setting: resident codes and a shared cache with room for
/// them all, loaded by the plan or filled by the walks, several at once.
#[test]
#[mantra_macros::req_test("defra.node.vector_merge_workers")]
fn a_cache_with_room_merges_the_same_on_any_thread_count() {
    workers::block_on(async {
        for what in [Backlog::Moved, Backlog::ReInserted] {
            let store = backlog(true, what).await;
            let how = Merging {
                resident_codes: true,
                threads: 1,
                budget: MERGE_TXN_BYTES,
                cache: None,
                fill: Fill::Plan,
            };
            let (serial_rounds, serial, _) = merged(&store, how).await;
            for fill in [Fill::Plan, Fill::Walks] {
                for threads in [1, THREADS] {
                    let cached = Merging {
                        threads,
                        cache: Some(AMPLE_ROOM),
                        fill,
                        ..how
                    };
                    let (rounds, merged, held) = merged(&store, cached).await;
                    let at = format!("{what:?}, {fill:?}, {threads} threads");
                    assert_eq!(rounds, serial_rounds, "{at}: other merges");
                    assert!(merged == serial, "{at}: another store");
                    assert!(held > 0, "{at}: the cache held no code");
                }
            }
        }
    })
    .unwrap()
}

/// How many codes `store` holds.
async fn index_codes(store: &MemoryNodeStore) -> usize {
    let mut codes = 0;
    store
        .iterate_aux(codec::CODE, b"", &mut |_, _| {
            codes += 1;
            Ok(())
        })
        .await
        .unwrap();
    codes
}

/// The documents the conflict tests add to a trained index, pending a merge.
const PENDING: std::ops::Range<u64> = 9_000..9_040;

/// Merges [`PENDING`] on `threads` threads within `budget`, deletes `deleted`
/// after the merge has read what it reads and before it commits, and says how
/// many entries the merge consumed and whether its commit was refused.
async fn merge_under_a_delete(threads: usize, budget: u64, deleted: u64) -> (usize, bool) {
    let (store, index) = trained_store().await;
    let index = index.with_merge_budget(budget);
    let mut write = store.new_txn(false).await.unwrap();
    for id in PENDING {
        index
            .save(&mut write, id, &value(&fresh(id)))
            .await
            .unwrap();
    }
    write.commit().await.unwrap();
    let mut snapshot = store.new_txn(true).await.unwrap();
    let plan = index.merge_plan(&mut snapshot).await.unwrap().unwrap();
    snapshot.discard();
    assert_eq!(plan.pending.len() as u64, PENDING.end - PENDING.start);

    let mut merge = store.new_txn(false).await.unwrap();
    let outcome = index
        .merge_with_crew(&mut merge, plan, MergeCrew::new(threads))
        .await
        .unwrap();
    let mut delete = store.new_txn(false).await.unwrap();
    index
        .delete(&mut delete, deleted, &value(&fresh(deleted)))
        .await
        .unwrap();
    delete.commit().await.unwrap();
    (outcome.consumed, merge.commit().await.is_err())
}

#[test]
#[mantra_macros::req_test("defra.node.vector_merge_workers")]
fn a_node_a_merge_links_is_validated_on_any_thread_count() {
    workers::block_on(async {
        for threads in [1, THREADS] {
            let (consumed, refused) =
                merge_under_a_delete(threads, MERGE_TXN_BYTES, PENDING.start).await;
            assert_eq!(consumed as u64, PENDING.end - PENDING.start);
            assert!(refused, "{threads} threads: a linked node changed");
        }
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.node.vector_merge_workers")]
fn a_node_past_the_budget_fails_no_commit_on_any_thread_count() {
    workers::block_on(async {
        let past = PENDING.start + 24;
        for threads in [1, THREADS] {
            let (consumed, refused) = merge_under_a_delete(threads, 32 * 1024, past).await;
            assert!(
                (1..24).contains(&consumed),
                "{threads} threads: the budget stopped after {consumed}"
            );
            assert!(!refused, "{threads} threads: a node the merge left changed");
        }
    })
    .unwrap()
}

/// Creates a document per vector of `vectors` in one transaction.
async fn create(db: &Arc<DB>, vectors: &[Vec<f32>]) {
    let collection = db.get_collection("Notes").unwrap().unwrap();
    let version = Arc::new(collection.schema().clone());
    let mut txn = db.new_txn(false).await.unwrap();
    txn.make_explicit();
    let mutator = DbDocMutator::new(Arc::clone(db), txn);
    for vector in vectors {
        let mut doc = Document::new(Arc::clone(&version));
        doc.set("embedding", NormalValue::Float32Array(vector.clone()))
            .unwrap();
        mutator.create("Notes", doc).await.unwrap();
    }
    mutator
        .take_txn()
        .await
        .unwrap()
        .force_commit()
        .await
        .unwrap();
}

async fn open(path: &Path, threads: usize) -> Arc<DB> {
    let options = DbOptions::new()
        .with_vector_merge_workers(VectorMergeWorkers::Count(threads.try_into().unwrap()));
    let store = RegolithStore::open(path).unwrap();
    Arc::new(DB::open_with_options(store, options).await.unwrap())
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// Every key of the store at `path` and its value.
async fn dump(path: &Path) -> Vec<(Vec<u8>, Vec<u8>)> {
    let store = RegolithStore::open(path).unwrap();
    let txn = store.new_txn(true).await.unwrap();
    let mut entries = Vec::new();
    {
        let mut keys = txn.iterator(IterOptions::default()).await.unwrap();
        while let Some(pair) = keys.next().await.unwrap() {
            entries.push((pair.key, Vec::from(pair.value)));
        }
    }
    txn.discard();
    store.close().await.unwrap();
    entries
}

/// The sweep over a store on disk: the documents hold the vectors, the graph
/// none, and one sweep merges what is pending on the database's threads.
#[test]
#[mantra_macros::req_test("defra.node.vector_merge_workers")]
fn a_sweep_leaves_the_same_store_on_any_thread_count() {
    workers::block_on(async {
        let (vectors, _) = corpus();
        let dir = tempfile::tempdir().unwrap();
        let backlog = dir.path().join("backlog");
        let db = open(&backlog, 1).await;
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            &format!(
                "type Notes {{ embedding: [Float32!] @index(name: \"by_embedding\", \
                 vector: {{dimensions: {DIMENSIONS}, diskann: {{R: 24, m: 8, codesOnly: true, \
                 residentCodes: true}}}}) }}"
            ),
        )
        .await
        .unwrap();
        create(&db, &vectors).await;
        let moved: Vec<Vec<f32>> = (0..200).map(|i| near(&vectors[7], 0x5EED + i)).collect();
        create(&db, &moved).await;
        db.close().await.unwrap();
        drop(db);

        let mut stores = Vec::new();
        for threads in [1, THREADS] {
            let path = dir.path().join(format!("threads-{threads}"));
            copy(&backlog, &path);
            let db = open(&path, threads).await;
            db.rebuild_due_vector_indexes().await.unwrap();
            db.close().await.unwrap();
            drop(db);
            stores.push(dump(&path).await);
        }
        let before = dump(&backlog).await;
        assert!(stores[0] != before, "the sweep merged nothing");
        assert_eq!(stores[0].len(), stores[1].len());
        for (one, many) in stores[0].iter().zip(&stores[1]) {
            assert_eq!(one, many);
        }
    })
    .unwrap()
}
