//! Exact duplicate vectors stay reachable in a DiskANN graph
//! (`defra.index.vector.diskann.duplicates`).
//!
//! A pruned edge between two identical vectors is the only route to the other
//! copies, so a prune that treats a clone as covered by its twin strands them.

use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};
use std::collections::VecDeque;

use crate::diskann_engine::{index, DIMENSIONS};
use db::index::vector::engine::ann::VectorIndexEngine;
use db::index::vector::engine::diskann::{codec, DiskAnn, TRAIN_THRESHOLD};
use db::index::vector::store::{MemoryNodeStore, NodeId, VectorNodeStore};

const COPIES: usize = 5;
const UNIQUE: usize = TRAIN_THRESHOLD as usize / COPIES + 40;

/// `UNIQUE` clustered vectors, each repeated `COPIES` times; copy `c` of vector
/// `u` has id `u * COPIES + c + 1`.
fn duplicated() -> Vec<Vec<f32>> {
    let mut corpus = crate::support::Corpus::new(0x0D00_B1E5);
    let unique = corpus.clustered(UNIQUE, DIMENSIONS, 12, 0.3);
    unique
        .iter()
        .flat_map(|vector| std::iter::repeat_n(vector.clone(), COPIES))
        .collect()
}

async fn built_with_duplicates(vectors: &[Vec<f32>]) -> DiskAnn<MemoryNodeStore> {
    let mut index = index();
    for (i, vector) in vectors.iter().enumerate() {
        index.insert(NodeId(i as u64 + 1), vector).await.unwrap();
    }
    assert!(index.should_build().await.unwrap());
    index.build().await.unwrap();
    index
}

/// The nodes a walk from the entry point can reach by following out-edges.
async fn reachable(index: &DiskAnn<MemoryNodeStore>) -> RapidHashSet<u64> {
    let m = index.state().await.unwrap().unwrap().m as usize;
    let mut edges = RapidHashMap::new();
    index
        .store()
        .iterate_aux(codec::GRAPH, b"", |key, value| {
            let ids = codec::decode_record(value, m)?
                .neighbors
                .into_iter()
                .map(|(id, _)| id.0)
                .collect::<Vec<_>>();
            edges.insert(codec::graph_id(key)?.0, ids);
            Ok(())
        })
        .await
        .unwrap();

    let entry = index.state().await.unwrap().unwrap().entry.unwrap().0;
    let mut seen = RapidHashSet::new();
    seen.insert(entry);
    let mut queue = VecDeque::from([entry]);
    while let Some(id) = queue.pop_front() {
        for &next in edges.get(&id).into_iter().flatten() {
            if seen.insert(next) {
                queue.push_back(next);
            }
        }
    }
    seen
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.duplicates")]
fn every_copy_of_a_repeated_vector_is_reachable() {
    workers::block_on(async {
        let vectors = duplicated();
        let index = built_with_duplicates(&vectors).await;

        let reached = reachable(&index).await;
        let stranded = vectors.len() - reached.len();
        assert_eq!(
            stranded,
            0,
            "{stranded} of {} nodes cannot be reached from the entry point",
            vectors.len()
        );
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.duplicates")]
fn a_search_returns_every_copy_of_the_vector_it_names() {
    workers::block_on(async {
        let vectors = duplicated();
        let index = built_with_duplicates(&vectors).await;

        let mut missed = Vec::new();
        for (u, vector) in vectors.iter().step_by(COPIES).enumerate() {
            let want: RapidHashSet<u64> =
                (0..COPIES).map(|c| (u * COPIES + c + 1) as u64).collect();
            let got: RapidHashSet<u64> = index
                .search(vector.as_slice(), COPIES, None)
                .await
                .unwrap()
                .into_iter()
                .map(|hit| hit.id.0)
                .collect();
            if got != want {
                missed.push(u);
            }
        }
        assert!(
            missed.is_empty(),
            "{} of {UNIQUE} vectors came back without all {COPIES} copies, first {:?}",
            missed.len(),
            &missed[..missed.len().min(5)]
        );
    })
    .unwrap()
}
