//! DiskANN recall against an exact scan once writes have outrun the merge.
//!
//! `a_trained_graph_meets_the_recall_gate` in `diskann_engine.rs` covers a
//! graph built over the whole corpus. This covers what a search sees when the
//! background sweep has not merged: the graph on the training cohort and a
//! pending set holding every insert since. That is the state a bulk load
//! spends most of its time in.
//!
//! Recall is measured against `Flat` over the same corpus, so a loss is the
//! index's, never the fixture's. The thresholds catch regressions rather than
//! predict a real corpus.

use db::index::vector::engine::ann::VectorIndexEngine;
use db::index::vector::engine::diskann::{DiskAnn, DiskAnnParams, TRAIN_THRESHOLD};
use db::index::vector::engine::flat::Flat;
use db::index::vector::store::{MemoryNodeStore, NodeId};
use defra_core::vector::Metric;

const DIMENSIONS: usize = 8;
const K: usize = 10;
const QUERIES: usize = 20;
const CLUSTERS: usize = 20;

/// Four times the training cohort, so the backlog outnumbers the graph 3 to
/// 1. Small enough to run in seconds: nothing here reads a disk.
const CORPUS: usize = 4_000;

/// Seeds the gate holds for. The thresholds sit below every one of them and
/// above what the single-`LSearch` pool produced for any of them.
const SEEDS: [u64; 4] = [0x4318, 0x5EED, 0xABCD, 0x1234];

/// A trained index with every later insert pending, as the write path leaves
/// it: training fires inline at [`TRAIN_THRESHOLD`], merges wait for the
/// background sweep, and no sweep runs inside a test.
///
/// The queries come from the same clusters as the corpus, held out of it: a
/// nearest neighbour question is only as hard as the vectors around it.
async fn trained_with_a_backlog(
    seed: u64,
    l_search: u32,
) -> (Vec<Vec<f32>>, Vec<Vec<f32>>, DiskAnn<MemoryNodeStore>) {
    let mut corpus = crate::support::Corpus::new(seed);
    let mut vectors = corpus.clustered(CORPUS + QUERIES, DIMENSIONS, CLUSTERS, 0.1);
    let queries = vectors.split_off(CORPUS);
    let params = DiskAnnParams {
        l_search,
        ..DiskAnnParams::default()
    };
    let mut index = DiskAnn::try_new(MemoryNodeStore::new(), Metric::Cosine, params, seed).unwrap();
    for (i, vector) in vectors[..TRAIN_THRESHOLD as usize].iter().enumerate() {
        index.insert(NodeId(i as u64 + 1), vector).await.unwrap();
    }
    assert!(index.should_build_inline().await.unwrap());
    index.build().await.unwrap();
    for (i, vector) in vectors[TRAIN_THRESHOLD as usize..].iter().enumerate() {
        index
            .insert(NodeId(TRAIN_THRESHOLD + i as u64 + 1), vector)
            .await
            .unwrap();
    }
    let state = index.state().await.unwrap().expect("trained");
    assert_eq!(
        state.live, TRAIN_THRESHOLD,
        "only the training cohort is in the graph"
    );
    assert!(
        index.should_build().await.unwrap(),
        "a backlog is due a merge"
    );
    (vectors, queries, index)
}

/// recall@K of `index` against an exact scan over the same vectors.
async fn recall(
    index: &DiskAnn<MemoryNodeStore>,
    vectors: &[Vec<f32>],
    queries: &[Vec<f32>],
) -> f64 {
    let mut flat = Flat::new(MemoryNodeStore::new(), Metric::Cosine);
    for (i, vector) in vectors.iter().enumerate() {
        flat.insert(NodeId(i as u64 + 1), vector).await.unwrap();
    }
    let (mut hit, mut total) = (0, 0);
    for query in queries {
        let want: Vec<NodeId> = flat
            .search(query.as_slice(), K, None)
            .await
            .unwrap()
            .into_iter()
            .map(|n| n.id)
            .collect();
        let got = index.search(query.as_slice(), K, None).await.unwrap();
        hit += got.iter().filter(|n| want.contains(&n.id)).count();
        total += want.len();
    }
    hit as f64 / total as f64
}

/// A backlog makes the search re-rank twice `LSearch` full vectors.
///
/// A coarse product-quantization code puts true neighbours past the first
/// `LSearch` codes once a pending backlog is in the pool, and most of those
/// missed neighbours are pending documents. Re-ranking `LSearch` of them
/// measures 0.575-0.605 across these seeds; `2 * LSearch` gives 0.82-0.89.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.backlog-recall")]
fn a_pending_backlog_reranks_deeper_for_recall() {
    workers::block_on(async {
        for seed in SEEDS {
            let (vectors, queries, index) = trained_with_a_backlog(seed, 40).await;
            let recall = recall(&index, &vectors, &queries).await;
            assert!(
                recall >= 0.75,
                "seed {seed:#x}: recall@{K} behind a backlog is {recall}"
            );
        }
    })
    .unwrap();
}

/// The default `LSearch` a real index runs with, over the same backlog: the
/// shape a user's index actually has. `LSearch` of re-ranking measures
/// 0.895-0.95 across these seeds; twice that reaches 1.000.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.backlog-recall")]
fn the_default_l_search_holds_its_recall_behind_a_backlog() {
    workers::block_on(async {
        let l_search = DiskAnnParams::default().l_search;
        for seed in SEEDS {
            let (vectors, queries, index) = trained_with_a_backlog(seed, l_search).await;
            let recall = recall(&index, &vectors, &queries).await;
            assert!(
                recall >= 0.97,
                "seed {seed:#x}: recall@{K} at the default LSearch is {recall}"
            );
        }
    })
    .unwrap();
}

/// Guard: a document both in the graph and in the pending set - an update
/// not yet merged - is answered once, at its current vector. The deeper
/// re-rank must respect the one `seen` set shared with the walk.
#[test]
fn an_updated_document_is_returned_once() {
    workers::block_on(async {
        let (vectors, _, mut index) = trained_with_a_backlog(0x4318, 60).await;
        let mut corpus = crate::support::Corpus::new(0x4318);
        let dims = vectors[0].len();
        // The first cluster's centre, which the first document was drawn
        // around: the updated document stays near where the graph has it, so
        // the walk still reaches it and the pending set holds it too.
        let moved = corpus.vector(dims);
        let id = NodeId(1);
        assert!(index.should_build().await.unwrap(), "a backlog is due");
        index.insert(id, &moved).await.unwrap();

        let hits = index.search(moved.as_slice(), K, None).await.unwrap();
        assert_eq!(hits.len(), K, "a full k comes back");
        assert_eq!(hits[0].id, id, "the updated document leads its own probe");
        assert!(
            hits[0].distance < 1e-6,
            "the updated document is scored at its current vector: {}",
            hits[0].distance
        );
        let returned = hits.iter().filter(|hit| hit.id == id).count();
        assert_eq!(returned, 1, "the update is returned {returned} times");
        let mut ids = hits.iter().map(|hit| hit.id.0).collect::<Vec<u64>>();
        ids.sort_unstable();
        let before = ids.len();
        ids.dedup();
        assert_eq!(before, ids.len(), "the answer repeats a document: {ids:?}");
    })
    .unwrap()
}

/// Guard: a filter that admits the graph's documents plus one pending
/// document finds that document behind a backlog, though it ranks past more
/// refused pending entries (`2 * LSearch` of them) than the deeper re-rank
/// scans by code distance. The re-rank depth counts admitted documents, not
/// scanned ones.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.backlog-recall")]
fn a_selective_filter_behind_a_backlog_finds_its_nearest() {
    workers::block_on(async {
        let (vectors, _, mut index) = trained_with_a_backlog(0x4318, 60).await;
        let mut corpus = crate::support::Corpus::new(0x4318);
        let dims = vectors[0].len();
        let probe = corpus.vector(dims);
        // Refused, and nearer the probe by code than the admitted document:
        // 140 is past the `2 * 60` codes this index's deeper re-rank scans,
        // and their ids precede `target`'s so they also sort first on a tie.
        for i in 0..140u64 {
            index
                .insert(NodeId(TRAIN_THRESHOLD + 1 + i), &probe)
                .await
                .unwrap();
        }
        let target = NodeId(TRAIN_THRESHOLD + 200);
        let beside = probe
            .iter()
            .enumerate()
            .map(|(i, x)| x + if i == 0 { 0.001 } else { 0.0 })
            .collect::<Vec<f32>>();
        index.insert(target, &beside).await.unwrap();

        let admit = |id: NodeId| id.0 <= TRAIN_THRESHOLD || id == target;
        let hits = index
            .search_where(probe.as_slice(), K, None, &admit)
            .await
            .unwrap();
        assert!(
            hits.iter().any(|hit| hit.id == target),
            "the one admitted pending document is dropped: {hits:?}"
        );
        assert_eq!(hits.len(), K, "a full k survives the filter");
        assert!(hits.iter().all(|hit| admit(hit.id)), "{hits:?}");
    })
    .unwrap();
}
