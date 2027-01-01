//! A DiskANN merge ranks by codes it reads from the node's shared code cache
//! wherever the cache holds the codes of the version the merge reads, and
//! from its own transaction otherwise and for every code it writes itself. It
//! writes the graph it writes without the cache, keeps what it has not
//! committed out of the cache, and stays inside the node's memory budget.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use futures::FutureExt;
use schema::{
    DistanceMetric, IndexDescription, IndexedFieldDescription, VectorAlgorithm,
    VectorIndexDescription,
};
use storage::corekv::Store;
use storage::index::CollectionIndex;
use storage::RegolithStore;

use crate::diskann_engine::{
    corpus, params, Counting, Write, WriteProbe, CORPUS, DIMENSIONS, SEED,
};
use crate::diskann_streaming::{fresh, value};
use db::index::vector::budget::MemoryBudget;
use db::index::vector::engine::ann::VectorIndexEngine;
use db::index::vector::engine::diskann::{
    codec, CodeCache, CodeCaches, Coded, Codes, DiskAnn, DiskAnnParams, MergePlan, Version,
    MAX_PLAN_PENDING, MERGE_TXN_BYTES, SCANNED_CODES_PER_READ,
};
use db::index::vector::index::{VectorIndex, LIVE_EPOCH};
use db::index::vector::store::{KvNodeStore, MemoryNodeStore, NodeId, VectorNodeStore};
use defra_core::vector::Metric;

type Aux = Vec<(u8, Vec<u8>, Vec<u8>)>;

/// Small enough that the backlog below takes several merges.
const SMALL_BUDGET: u64 = 96 * 1024;

/// Nodes the backlog adds: more than one slice of a merge (256), so a later
/// slice walks through nodes an earlier one linked.
const NEW: u64 = 600;
/// Nodes the backlog re-embeds as vectors far from where they were: their
/// codes change, and the merge writes the new ones over the old.
const MOVED: std::ops::Range<u64> = 500..540;
/// Nodes the backlog deletes: more than a tenth of the graph, so the merge
/// consolidates.
const GONE: std::ops::RangeInclusive<u64> = 1..=140;

fn resident() -> DiskAnnParams {
    DiskAnnParams {
        resident_codes: true,
        ..params()
    }
}

fn engine<S>(store: S) -> DiskAnn<S>
where
    S: VectorNodeStore,
{
    DiskAnn::try_new(store, Metric::Cosine, resident(), SEED).unwrap()
}

/// A trained resident-codes graph with a backlog of new nodes, re-embedded
/// nodes and deletes, which is the store a merge starts from.
async fn backlog() -> MemoryNodeStore {
    let (vectors, _) = corpus();
    let mut index = engine(MemoryNodeStore::new());
    for (i, vector) in vectors.iter().enumerate() {
        index.insert(NodeId(i as u64 + 1), vector).await.unwrap();
    }
    index.build().await.unwrap();
    // A second merge, so the graph is past generation 0 and a cache of the
    // generation before it exists.
    for id in 0..30 {
        index
            .insert(NodeId(10_000 + id), &fresh(0xFEED + id))
            .await
            .unwrap();
    }
    index.build().await.unwrap();
    for id in 1..=NEW {
        let vector = fresh(0x5EED + id);
        index
            .insert(NodeId(CORPUS as u64 + id), &vector)
            .await
            .unwrap();
    }
    for id in MOVED {
        index.insert(NodeId(id), &fresh(0xB0B0 + id)).await.unwrap();
    }
    for id in GONE {
        assert!(index.delete(NodeId(id)).await.unwrap());
    }
    assert!(index.should_build().await.unwrap());
    assert!(
        index.state().await.unwrap().unwrap().generation >= 1,
        "the graph has been merged before, so an older generation exists"
    );
    index.store().clone()
}

/// How a merge finds its codes.
#[derive(Clone, Copy, PartialEq)]
enum Plans {
    /// The cache is loaded as the sweep's plan loads it.
    Loading,
    /// Whatever the cache holds is what the merge has.
    AsIs,
}

struct Merged {
    index: DiskAnn<Counting>,
    rounds: usize,
}

/// Merges `store`'s backlog to exhaustion, a plan and a merge per round as
/// the sweep runs them, on a copy of it.
async fn merge_all(
    store: &MemoryNodeStore,
    cache: Option<&Arc<CodeCache>>,
    budget: u64,
    plans: Plans,
) -> Merged {
    let mut index = engine(Counting::new(store.clone())).with_merge_budget(budget);
    if let Some(cache) = cache {
        index = index.with_codes(cache.clone());
    }
    let mut rounds = 0;
    loop {
        let plan = index.merge_plan().await.unwrap();
        if plan.is_empty() {
            return Merged { index, rounds };
        }
        if plans == Plans::Loading {
            index.load_codes(&plan).await.unwrap();
        }
        index.merge(plan).await.unwrap();
        rounds += 1;
        assert!(rounds < 500, "the merge is not making progress");
    }
}

/// Every aux entry of the merged index.
async fn dump(index: &DiskAnn<Counting>) -> Aux {
    let mut aux = Vec::new();
    for kind in 0..=u8::MAX {
        index
            .store()
            .inner
            .iterate_aux(kind, b"", &mut |key, value| {
                aux.push((kind, key.to_vec(), value.to_vec()));
                Ok(())
            })
            .await
            .unwrap();
    }
    aux
}

/// Panics, naming the first difference, unless the two dumps are equal.
fn assert_same(what: &str, left: &Aux, right: &Aux) {
    assert_eq!(left.len(), right.len(), "{what}: entries");
    for (l, r) in left.iter().zip(right) {
        assert!(
            l == r,
            "{what}: kind {} key {:02x?} differs: {:02x?} against {:02x?}",
            l.0,
            l.1,
            l.2,
            r.2
        );
    }
}

/// A node's code and cluster as a store holds them.
async fn stored(store: &MemoryNodeStore, m: usize, id: u64) -> Option<Coded> {
    let bytes = store
        .get_aux(codec::CODE, &codec::record_key(NodeId(id)))
        .await
        .unwrap()?;
    let (code, cluster) = codec::decode_code(&bytes, m).unwrap();
    Some((code.to_vec(), cluster))
}

async fn width(store: &MemoryNodeStore) -> usize {
    engine(store.clone()).state().await.unwrap().unwrap().m as usize
}

/// What every test below holds a merge to: the same graph as a merge without
/// the cache, every new vector found.
async fn assert_merges_like_plain(what: &str, plain: &Merged, cached: &Merged) {
    assert_eq!(plain.rounds, cached.rounds, "{what}: rounds");
    assert_eq!(
        cached.index.state().await.unwrap(),
        plain.index.state().await.unwrap(),
        "{what}: graph state"
    );
    assert_same(what, &dump(&cached.index).await, &dump(&plain.index).await);
    for id in (1..=NEW).step_by(11) {
        let vector = fresh(0x5EED + id);
        let hits = cached
            .index
            .search(vector.as_slice(), 1, None)
            .await
            .unwrap();
        assert_eq!(hits[0].id, NodeId(CORPUS as u64 + id), "{what}: {id}");
    }
}

/// The merge writes every record and code, in the same layout, that a merge
/// without the cache writes: through one merge of several slices, with
/// consolidation and re-embedded nodes, and through many small ones, each at
/// a generation after the one whose codes the cache loaded.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
fn a_merge_over_the_shared_cache_writes_what_a_merge_without_it_writes() {
    workers::block_on(async {
        let store = backlog().await;
        for budget in [MERGE_TXN_BYTES, SMALL_BUDGET] {
            let plain = merge_all(&store, None, budget, Plans::Loading).await;
            let cache = Arc::new(CodeCache::default());
            let cached = merge_all(&store, Some(&cache), budget, Plans::Loading).await;
            if budget == SMALL_BUDGET {
                assert!(plain.rounds >= 4, "{} rounds", plain.rounds);
            }
            assert_merges_like_plain(&format!("budget {budget}"), &plain, &cached).await;
        }
    })
    .unwrap()
}

/// With the codes in the cache, a merge asks storage only whether a node it is
/// about to add has a code: those of the committed graph come from the shared
/// copy, and those it wrote itself from the merge's own record of them.
/// Without the cache the same merge reads thousands.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
fn a_merge_reads_from_storage_only_the_codes_of_nodes_it_adds() {
    workers::block_on(async {
        let store = backlog().await;
        let plain = merge_all(&store, None, MERGE_TXN_BYTES, Plans::Loading).await;
        let cache = Arc::new(CodeCache::default());
        let cached = merge_all(&store, Some(&cache), MERGE_TXN_BYTES, Plans::Loading).await;

        let without = plain.index.store().code_reads();
        assert!(
            without > 5_000,
            "the merge without the cache read {without}"
        );
        let read = cached.index.store().take_code_read_ids();
        let added = |id: &NodeId| id.0 > CORPUS as u64;
        let strays: Vec<_> = read.iter().filter(|id| !added(id)).collect();
        assert!(
            strays.is_empty(),
            "{} codes of nodes already in the graph were read from storage: {:?}",
            strays.len(),
            &strays[..strays.len().min(8)]
        );
        assert!(
            read.len() <= 2 * (NEW as usize + 30),
            "{} codes read from storage for {} added nodes",
            read.len(),
            NEW + 30
        );
    })
    .unwrap()
}

/// Codes the merge has not committed never reach the cache: a re-embedded
/// node's new code, a new node's, nor any read of a code the merge itself
/// wrote. A cache entry is a code of the committed graph, whatever the merge
/// then does with the transaction.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
fn a_merge_leaves_the_codes_it_wrote_out_of_the_cache() {
    workers::block_on(async {
        let store = backlog().await;
        let m = width(&store).await;
        let cache = Arc::new(CodeCache::default());
        let merged = merge_all(&store, Some(&cache), MERGE_TXN_BYTES, Plans::Loading).await;

        let mut held = 0;
        for id in 1..=CORPUS as u64 + NEW {
            if let Some(coded) = cache.get(NodeId(id)) {
                held += 1;
                assert_eq!(
                    Some(coded),
                    stored(&store, m, id).await,
                    "node {id}'s cached code is not the one the graph held before the merge"
                );
            }
        }
        assert!(held > 1_000, "the cache holds {held} codes");

        let moved = NodeId(MOVED.start);
        let after = stored(&merged.index.store().inner, m, moved.0).await;
        assert_ne!(
            after,
            stored(&store, m, moved.0).await,
            "the merge rewrote {moved:?}'s code"
        );
        assert!(
            cache.get(NodeId(CORPUS as u64 + 1)).is_none(),
            "a node the merge added is not in the cache"
        );
    })
    .unwrap()
}

/// A cache holding the codes of any other generation than the merge's is not
/// read and not filled: the merge falls back to its transaction and writes
/// what it would without a cache. The codes here would rank every walk by
/// nothing, so a merge that used them would write another graph.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
fn a_merge_ignores_a_cache_loaded_at_another_generation() {
    workers::block_on(async {
        let store = backlog().await;
        let m = width(&store).await;
        let state = engine(store.clone()).state().await.unwrap().unwrap();
        let generation = state.generation;
        let at = |generation| Version {
            epoch: state.epoch,
            training: state.training,
            generation,
        };
        let plain = merge_all(&store, None, MERGE_TXN_BYTES, Plans::Loading).await;

        let other_training = Version {
            training: state.training.map(|id| !id),
            ..at(generation)
        };
        let other_epoch = Version {
            epoch: state.epoch + 1,
            ..at(generation)
        };
        for (stale, plans) in [
            (at(generation - 1), Plans::AsIs),
            (at(generation + 1), Plans::AsIs),
            // A cache newer than the plan's snapshot is not reloaded either.
            (at(generation + 1), Plans::Loading),
            (other_training, Plans::AsIs),
            (other_epoch, Plans::AsIs),
            // A later epoch's codes stay for the readers of that epoch.
            (other_epoch, Plans::Loading),
        ] {
            let cache = Arc::new(CodeCache::default());
            let mut codes = Codes::default();
            for id in 1..=CORPUS as u64 {
                codes.insert(NodeId(id), &vec![0xAB; m], None).unwrap();
            }
            cache.replace(stale, codes);

            let merged = merge_all(&store, Some(&cache), MERGE_TXN_BYTES, plans).await;
            assert_same(
                &format!("cache at {stale:?}, merge at {generation}"),
                &dump(&merged.index).await,
                &dump(&plain.index).await,
            );
            assert_eq!(
                cache.get(NodeId(7)),
                Some((vec![0xAB; m], None)),
                "the merge left the other version's code alone"
            );
            assert!(
                cache.get(NodeId(CORPUS as u64 + 1)).is_none(),
                "the merge filled a cache of another version"
            );
        }
    })
    .unwrap()
}

/// A plan loads the committed codes once per generation, and only for an
/// engine that has a cache.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
fn a_plan_loads_the_codes_once_per_generation() {
    workers::block_on(async {
        let store = backlog().await;
        let mut total = 0;
        store
            .iterate_aux(codec::CODE, b"", &mut |_, _| {
                total += 1;
                Ok(())
            })
            .await
            .unwrap();

        let plan = engine(store.clone()).merge_plan().await.unwrap();
        let bare = engine(Counting::new(store.clone()));
        bare.load_codes(&plan).await.unwrap();
        assert_eq!(bare.store().code_visits(), 0, "no cache, nothing to load");

        let cache = Arc::new(CodeCache::default());
        let index = engine(Counting::new(store.clone())).with_codes(cache.clone());
        index.load_codes(&plan).await.unwrap();
        assert_eq!(index.store().code_visits(), total);
        index.load_codes(&plan).await.unwrap();
        assert_eq!(
            index.store().code_visits(),
            total,
            "a cache of this generation is not loaded again"
        );
        let version = index.state().await.unwrap().unwrap().version();
        assert!(cache.is_current(version));
    })
    .unwrap()
}

/// Parameters under which a plan of a few inserts is too small to pay for
/// loading the codes of a graph of [`CORPUS`] vectors.
fn narrow() -> DiskAnnParams {
    DiskAnnParams {
        r: 8,
        l_build: 8,
        ..resident()
    }
}

fn narrow_engine<S>(store: S) -> DiskAnn<S>
where
    S: VectorNodeStore,
{
    DiskAnn::try_new(store, Metric::Cosine, narrow(), SEED).unwrap()
}

/// A trained graph of the corpus under [`narrow`], nothing pending.
async fn narrow_graph() -> DiskAnn<MemoryNodeStore> {
    let (vectors, _) = corpus();
    let mut index = narrow_engine(MemoryNodeStore::new());
    for (i, vector) in vectors.iter().enumerate() {
        index.insert(NodeId(i as u64 + 1), vector).await.unwrap();
    }
    index.build().await.unwrap();
    index
}

/// The fewest inserts whose merge into a [`narrow_graph`] pays for a load.
fn line() -> u64 {
    let per_insert = u64::from(narrow().l_build * narrow().r) * SCANNED_CODES_PER_READ;
    let line = (CORPUS as u64).div_ceil(per_insert);
    assert!(line > 1, "no plan falls under a line of {line}");
    line
}

/// What the sweep's next plan of `store` scanned and charged to load codes,
/// after checking that the merge behind it writes what a merge without a cache
/// writes.
async fn narrow_load(store: &MemoryNodeStore) -> (MergePlan, usize, u64) {
    let mut plain = narrow_engine(Counting::new(store.clone()));
    let plan = plain.merge_plan().await.unwrap();
    plain.merge(plan.clone()).await.unwrap();

    let budget = MemoryBudget::new(ROOM);
    let cache = Arc::new(CodeCache::with_budget(budget.clone()));
    let mut index = narrow_engine(Counting::new(store.clone())).with_codes(cache);
    index.load_codes(&plan).await.unwrap();
    let (scanned, charged) = (index.store().code_visits(), budget.used());
    index.merge(plan.clone()).await.unwrap();
    assert_same("after the plan", &dump(&index).await, &dump(&plain).await);
    (plan, scanned, charged)
}

/// A load scans every code, so a plan whose merge reads only a few leaves them
/// where they are.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
fn a_plan_too_small_to_pay_for_a_load_loads_nothing() {
    workers::block_on(async {
        let mut graph = narrow_graph().await;
        for id in 1..line() {
            let vector = fresh(0x5EED + id);
            graph
                .insert(NodeId(CORPUS as u64 + id), &vector)
                .await
                .unwrap();
        }
        let (plan, scanned, charged) = narrow_load(graph.store()).await;
        assert_eq!(plan.pending.len() as u64, line() - 1);
        assert_eq!((scanned, charged), (0, 0), "the plan loaded codes");
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
fn a_plan_that_reaches_the_line_loads_the_codes() {
    workers::block_on(async {
        let mut graph = narrow_graph().await;
        for id in 1..=line() {
            let vector = fresh(0x5EED + id);
            graph
                .insert(NodeId(CORPUS as u64 + id), &vector)
                .await
                .unwrap();
        }
        let (plan, scanned, charged) = narrow_load(graph.store()).await;
        assert_eq!(plan.pending.len() as u64, line());
        assert_eq!(scanned, CORPUS);
        assert!(charged > 0);
    })
    .unwrap()
}

/// A consolidation reads codes around every node it patches, so a plan with no
/// insert loads them once it patches enough.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
fn a_plan_that_only_consolidates_loads_the_codes() {
    workers::block_on(async {
        let mut graph = narrow_graph().await;
        for id in GONE {
            assert!(graph.delete(NodeId(id)).await.unwrap());
        }
        let (plan, scanned, charged) = narrow_load(graph.store()).await;
        assert!(plan.pending.is_empty());
        assert!(!plan.affected.is_empty());
        assert_eq!(scanned, CORPUS);
        assert!(charged > 0);
    })
    .unwrap()
}

/// A bulk catch-up reads far more codes than pay for a load however large the
/// graph, here one whose state says it holds ten million vectors, while one
/// insert into the same graph does not.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
fn a_bulk_catch_up_loads_the_codes_of_ten_million_vectors() {
    workers::block_on(async {
        let mut store = backlog().await;
        let bytes = store.get_aux(codec::GRAPH_STATE, b"").await.unwrap();
        let mut graph = codec::decode_graph_state(&bytes.unwrap()).unwrap();
        let codes = graph.live as usize;
        graph.live = 10_000_000;
        store
            .put_aux(codec::GRAPH_STATE, b"", &codec::encode_graph_state(&graph))
            .await
            .unwrap();

        let defaults = DiskAnnParams {
            resident_codes: true,
            ..DiskAnnParams::default()
        };
        for (inserts, scanned) in [(1, 0), (MAX_PLAN_PENDING, codes)] {
            let plan = MergePlan {
                pending: (1..=inserts as u64).map(NodeId).collect(),
                ..MergePlan::default()
            };
            let index =
                DiskAnn::try_new(Counting::new(store.clone()), Metric::Cosine, defaults, SEED)
                    .unwrap()
                    .with_codes(Arc::new(CodeCache::default()));
            index.load_codes(&plan).await.unwrap();
            assert_eq!(index.store().code_visits(), scanned, "{inserts} inserts");
        }
    })
    .unwrap()
}

/// A cache the budget cannot fill leaves the merge's reads of the codes it
/// lacks to the transaction: the same graph, and the budget is never passed.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
fn a_merge_over_a_cache_the_budget_cannot_fill_writes_the_same_graph() {
    workers::block_on(async {
        let store = backlog().await;
        let plain = merge_all(&store, None, MERGE_TXN_BYTES, Plans::Loading).await;
        let full = merge_all(
            &store,
            Some(&Arc::new(CodeCache::default())),
            MERGE_TXN_BYTES,
            Plans::Loading,
        )
        .await;

        for limit in [0, 2 * 1024, 16 * 1024] {
            let budget = MemoryBudget::new(limit);
            let cache = Arc::new(CodeCache::with_budget(budget.clone()));
            let merged = merge_all(&store, Some(&cache), MERGE_TXN_BYTES, Plans::Loading).await;
            assert_merges_like_plain(&format!("budget {limit}"), &plain, &merged).await;
            assert!(
                budget.used() <= limit,
                "{} bytes held against a budget of {limit}",
                budget.used()
            );
            assert!(
                merged.index.store().code_reads() > full.index.store().code_reads(),
                "a budget of {limit} left the codes in the cache"
            );
        }
    })
    .unwrap()
}

// --- Through `VectorIndex` on regolith, where merges commit and conflict. ---

const COLLECTION: u32 = 41;
const INDEX_ID: u32 = 4;

fn description() -> IndexDescription {
    IndexDescription {
        name: "by_embedding".to_string(),
        id: INDEX_ID,
        fields: vec![IndexedFieldDescription {
            name: "embedding".to_string(),
            descending: false,
        }],
        unique: false,
        kind: None,
        auto_generated: false,
    }
    .as_vector(VectorIndexDescription {
        algorithm: VectorAlgorithm::DiskAnn,
        metric: DistanceMetric::Cosine,
        dimensions: DIMENSIONS as u32,
        hnsw: None,
        ivfpq: None,
        ivfflat: None,
        ssg: None,
        diskann: Some(schema::DiskAnnParams {
            r: params().r,
            l_build: params().l_build,
            l_search: params().l_search,
            m: params().m,
            resident_codes: true,
            ..Default::default()
        }),
        maintenance: Default::default(),
        deferred: None,
    })
}

/// A merge over the shared cache reads no code the transaction would have
/// validated, so what keeps it from committing over a merge that committed
/// first is the graph state both read and write. It still conflicts, nothing
/// it wrote reaches the cache, and the vectors the first merge linked are found.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
fn a_merge_over_the_shared_cache_conflicts_with_a_concurrent_merge() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let caches = CodeCaches::default();
        let index = VectorIndex::try_new(COLLECTION, description())
            .unwrap()
            .with_code_caches(&caches);
        let (vectors, _) = corpus();
        let mut write = store.new_txn(false).await.unwrap();
        for (i, vector) in vectors.iter().enumerate() {
            index
                .save(&mut write, i as u64 + 1, &value(vector))
                .await
                .unwrap();
        }
        write.commit().await.unwrap();
        while merge_due(&store, &index).await {}

        let added = 9_000..9_040u64;
        let mut write = store.new_txn(false).await.unwrap();
        for id in added.clone() {
            index
                .save(&mut write, id, &value(&fresh(id)))
                .await
                .unwrap();
        }
        write.commit().await.unwrap();

        let mut snapshot = store.new_txn(true).await.unwrap();
        let plan = index.merge_plan(&mut snapshot).await.unwrap().unwrap();
        snapshot.discard();
        let cache = caches.get(COLLECTION, INDEX_ID);
        let mut read = store.new_txn(true).await.unwrap();
        let nodes = KvNodeStore::new(&mut read, COLLECTION, INDEX_ID, LIVE_EPOCH);
        let merged_once = engine(nodes).state().await.unwrap().unwrap();
        assert_eq!(merged_once.generation, 1);
        assert!(
            cache.is_current(merged_once.version()),
            "the plan loaded the committed codes"
        );
        read.discard();

        let mut first = store.new_txn(false).await.unwrap();
        let mut second = store.new_txn(false).await.unwrap();
        index.merge(&mut first, plan.clone()).await.unwrap();
        index.merge(&mut second, plan).await.unwrap();
        first.commit().await.expect("the first merge commits");
        let err = second
            .commit()
            .await
            .expect_err("the second merge read a graph the first replaced");
        assert!(err.to_string().contains("onflict"), "got: {err}");
        for id in added.clone() {
            assert!(
                cache.get(NodeId(id)).is_none(),
                "node {id}'s code reached the cache before a plan loaded it"
            );
        }

        assert!(
            !merge_due(&store, &index).await,
            "the first merge took in the whole backlog"
        );
        let mut read = store.new_txn(true).await.unwrap();
        for id in added {
            let hits = index.search(&mut read, &fresh(id), 1, None).await.unwrap();
            assert_eq!(hits[0].id.0, id);
        }
    })
    .unwrap()
}

/// Plans on a snapshot and merges on a write, the way the sweep does.
async fn merge_due(store: &RegolithStore, index: &VectorIndex) -> bool {
    let mut snapshot = store.new_txn(true).await.unwrap();
    let plan = index.merge_plan(&mut snapshot).await.unwrap();
    snapshot.discard();
    let Some(plan) = plan else {
        return false;
    };
    let mut write = store.new_txn(false).await.unwrap();
    index.merge(&mut write, plan).await.unwrap();
    write.commit().await.unwrap();
    true
}

// --- The codes a merge keeps of its own writes, in the memory budget. ---

/// Room for every code of the backlog's graph, and more.
const ROOM: u64 = 1 << 20;

/// Watches the budget at each write of a merge.
struct Watch {
    budget: Arc<MemoryBudget>,
    /// What becomes of the merge's last write, the graph state.
    at_end: Write,
    codes_put: AtomicU64,
    /// The bytes held as the first code was written.
    first: AtomicU64,
    /// The bytes held as the graph state was written.
    end: AtomicU64,
    /// The most held at any write.
    peak: AtomicU64,
}

impl WriteProbe for Watch {
    fn before_write(&self, kind: u8, deletes: bool) -> Write {
        let used = self.budget.used();
        self.peak.fetch_max(used, Ordering::Relaxed);
        if kind == codec::CODE && !deletes && self.codes_put.fetch_add(1, Ordering::Relaxed) == 0 {
            self.first.store(used, Ordering::Relaxed);
        }
        if kind != codec::GRAPH_STATE {
            return Write::Pass;
        }
        self.end.store(used, Ordering::Relaxed);
        self.at_end
    }
}

/// A planned merge of `store`'s backlog over a cache loaded as the plan loads
/// it, on an engine whose writes are watched.
struct Planned {
    index: DiskAnn<Counting>,
    plan: MergePlan,
    cache: Arc<CodeCache>,
    budget: Arc<MemoryBudget>,
    watch: Arc<Watch>,
}

async fn planned(store: &MemoryNodeStore, at_end: Write) -> Planned {
    let budget = MemoryBudget::new(ROOM);
    let cache = Arc::new(CodeCache::with_budget(budget.clone()));
    let watch = Arc::new(Watch {
        budget: budget.clone(),
        at_end,
        codes_put: Default::default(),
        first: Default::default(),
        end: Default::default(),
        peak: Default::default(),
    });
    let index =
        engine(Counting::new(store.clone()).probed(watch.clone())).with_codes(cache.clone());
    let plan = index.merge_plan().await.unwrap();
    index.load_codes(&plan).await.unwrap();
    Planned {
        index,
        plan,
        cache,
        budget,
        watch,
    }
}

/// Where the budget has no room for the codes the merge writes, it reads them
/// back from its transaction. It never takes the cache's code for one of them:
/// a re-embedded node's old code is in memory all the while.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
fn a_merge_without_room_for_the_codes_it_writes_writes_the_same_graph() {
    workers::block_on(async {
        let store = backlog().await;
        let m = width(&store).await;
        let plain = merge_all(&store, None, MERGE_TXN_BYTES, Plans::Loading).await;
        assert_eq!(plain.rounds, 1);
        let moved = NodeId(MOVED.start);

        // Room for none of the merge's codes, then for a few of them.
        for spare in [0, 1024] {
            let Planned {
                mut index,
                plan,
                cache,
                budget,
                watch,
            } = planned(&store, Write::Pass).await;
            let old = stored(&store, m, moved.0).await;
            assert_eq!(cache.get(moved), old, "the old code is in memory");
            let _rest = budget.charge(ROOM - budget.used() - spare).unwrap();
            let before = budget.used();

            index.merge(plan).await.unwrap();

            assert!(budget.refusals() > 0, "spare {spare}: nothing was refused");
            assert!(watch.peak.load(Ordering::Relaxed) <= ROOM, "spare {spare}");
            assert_eq!(budget.used(), before, "spare {spare}: after the merge");
            assert_ne!(stored(&index.store().inner, m, moved.0).await, old);
            assert!(index.merge_plan().await.unwrap().is_empty());
            let merged = Merged { index, rounds: 1 };
            assert_merges_like_plain(&format!("spare {spare}"), &plain, &merged).await;
        }
    })
    .unwrap()
}

/// While a merge runs, the budget holds what the merge keeps of the codes it
/// writes; once it ends, what it held before.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
fn a_merge_counts_the_codes_it_keeps_in_the_budget() {
    workers::block_on(async {
        let store = backlog().await;
        let m = width(&store).await;
        let Planned {
            mut index,
            plan,
            budget,
            watch,
            ..
        } = planned(&store, Write::Pass).await;
        let before = budget.used();

        index.merge(plan).await.unwrap();

        let codes = watch.codes_put.load(Ordering::Relaxed);
        assert_eq!(codes, NEW + (MOVED.end - MOVED.start));
        let held = watch.end.load(Ordering::Relaxed) - before;
        let each = watch.first.load(Ordering::Relaxed) - before;
        assert!(each > m as u64, "{each} bytes for a code of {m}");
        assert_eq!(held, codes * each);
        assert_eq!(budget.used(), before);
    })
    .unwrap()
}

/// A merge that fails, and one dropped where it stands, give their room back
/// while the engine lives on.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
fn a_merge_that_fails_or_is_cancelled_gives_its_room_back() {
    workers::block_on(async {
        let store = backlog().await;
        for (what, at_end) in [("failed", Write::Fail), ("cancelled", Write::Stall)] {
            let Planned {
                mut index,
                plan,
                budget,
                watch,
                ..
            } = planned(&store, at_end).await;
            let before = budget.used();

            if matches!(at_end, Write::Stall) {
                // Polled as far as the write that never completes, then
                // dropped.
                assert!(index.merge(plan).now_or_never().is_none());
            } else {
                index.merge(plan).await.expect_err("the last write fails");
            }

            assert!(
                watch.end.load(Ordering::Relaxed) > before,
                "{what}: the merge held codes where it stopped"
            );
            assert_eq!(budget.used(), before, "{what}");
        }
    })
    .unwrap()
}

/// A reload dropped the old codes to have their room, so a merge running
/// beside it keeps none of the codes it writes, and writes the same graph.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
fn a_merge_takes_no_room_for_its_codes_while_a_reload_runs() {
    workers::block_on(async {
        let store = backlog().await;
        let plain = merge_all(&store, None, MERGE_TXN_BYTES, Plans::Loading).await;
        let Planned {
            mut index,
            plan,
            cache,
            budget,
            watch,
        } = planned(&store, Write::Pass).await;
        let state = index.state().await.unwrap().unwrap();
        let reload = cache
            .begin_reload(Version {
                epoch: state.epoch,
                training: state.training,
                generation: state.generation + 1,
            })
            .unwrap();
        let before = budget.used();

        index.merge(plan).await.unwrap();

        assert!(watch.codes_put.load(Ordering::Relaxed) > 0);
        assert_eq!(watch.peak.load(Ordering::Relaxed), before);
        drop(reload);
        assert_same(
            "beside a reload",
            &dump(&index).await,
            &dump(&plain.index).await,
        );
    })
    .unwrap()
}

// --- Codes of a build that is gone. ---

/// A graph trained over `vectors`, documents 1, 2, and so on.
async fn trained_over(vectors: &[Vec<f32>]) -> DiskAnn<MemoryNodeStore> {
    let mut index = engine(MemoryNodeStore::new());
    for (i, vector) in vectors.iter().enumerate() {
        index.insert(NodeId(i as u64 + 1), vector).await.unwrap();
    }
    index.build().await.unwrap();
    index
}

/// A clear and rebuild trains again and starts the generations over, so codes
/// loaded before it can be at the very generation the merge reads. They are
/// not the codes of this training: the merge ranks by none of them, and loads
/// this training's rather than point-reading every code beside a copy it
/// takes for current.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
fn a_merge_after_a_retrain_ranks_by_no_code_of_the_training_before() {
    workers::block_on(async {
        let (vectors, _) = corpus();
        let before = trained_over(&vectors).await;
        let reversed: Vec<_> = vectors.iter().rev().cloned().collect();
        let mut rebuilt = trained_over(&reversed).await;
        for id in 1..=NEW {
            rebuilt
                .insert(NodeId(CORPUS as u64 + id), &fresh(0x5EED + id))
                .await
                .unwrap();
        }
        assert_eq!(
            before.state().await.unwrap().unwrap().generation,
            rebuilt.state().await.unwrap().unwrap().generation,
            "only the training tells the two builds apart"
        );
        let rebuilt = rebuilt.store().clone();

        let cache = Arc::new(CodeCache::default());
        engine(before.store().clone())
            .with_codes(cache.clone())
            .search(vectors[0].as_slice(), 1, None)
            .await
            .unwrap();
        let plain = merge_all(&rebuilt, None, MERGE_TXN_BYTES, Plans::Loading).await;
        let cached = merge_all(&rebuilt, Some(&cache), MERGE_TXN_BYTES, Plans::Loading).await;
        let strays = cached
            .index
            .store()
            .take_code_read_ids()
            .into_iter()
            .filter(|id| id.0 <= CORPUS as u64)
            .count();
        assert_eq!(strays, 0, "codes of this training read one by one");
        assert_merges_like_plain("cache of the training before", &plain, &cached).await;
    })
    .unwrap()
}
