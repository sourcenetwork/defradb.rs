//! Exact duplicate vectors stay reachable in a DiskANN graph
//! (`defra.index.vector.diskann.duplicates`).
//!
//! A pruned edge between two identical vectors is the only route to the other
//! copies, so a prune that treats a clone as covered by its twin strands them.

use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};
use std::collections::VecDeque;

use crate::diskann_engine::{index, DIMENSIONS};
use db::index::vector::engine::ann::VectorIndexEngine;
use db::index::vector::engine::diskann::{codec, DiskAnn};
use db::index::vector::store::{MemoryNodeStore, NodeId, VectorNodeStore};

const COPIES: usize = 5;
/// More than the 256 distinct vectors PQ encodes exactly, so decoded
/// distances are lossy.
const UNIQUE: usize = 300;

fn clustered(count: usize) -> Vec<Vec<f32>> {
    crate::support::Corpus::new(0x0D00_B1E5).clustered(count, DIMENSIONS, 12, 0.3)
}

/// `UNIQUE` clustered vectors, each repeated `COPIES` times; copy `c` of vector
/// `u` has id `u * COPIES + c + 1`.
fn duplicated() -> Vec<Vec<f32>> {
    clustered(UNIQUE)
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

fn ids(hits: &[db::index::vector::engine::ann::Neighbor]) -> RapidHashSet<u64> {
    hits.iter().map(|hit| hit.id.0).collect()
}

/// The nodes a walk from the entry point can reach by following out-edges.
async fn reachable(index: &DiskAnn<MemoryNodeStore>) -> RapidHashSet<u64> {
    let m = index.state().await.unwrap().unwrap().m as usize;
    let mut edges = RapidHashMap::new();
    index
        .store()
        .iterate_aux(codec::GRAPH, b"", &mut |key, value| {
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

/// Copies inserted after training land in the pending log. A merge links them
/// one slice at a time and patches their back-edges; the prune that runs when
/// a neighbour's record overflows must still keep the copies reachable.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.duplicates")]
fn copies_inserted_after_training_stay_reachable_after_a_merge() {
    workers::block_on(async {
        let mut index = built_with_duplicates(&clustered(1024)).await;
        let fresh = crate::support::Corpus::new(0x9911).vector(DIMENSIONS);
        for c in 0..20u64 {
            index.insert(NodeId(1025 + c), &fresh).await.unwrap();
        }
        assert!(
            index.should_build().await.unwrap(),
            "the copies are pending"
        );
        index.build().await.unwrap();

        let reached = reachable(&index).await;
        let stranded: Vec<u64> = (1025..=1044).filter(|id| !reached.contains(id)).collect();
        assert!(
            stranded.is_empty(),
            "{} of 20 copies cannot be reached from the entry point",
            stranded.len()
        );
        let got = ids(&index.search(fresh.as_slice(), 20, None).await.unwrap());
        let want: RapidHashSet<u64> = (1025..=1044).collect();
        assert_eq!(got, want, "a search must return all 20 copies");
    })
    .unwrap()
}

/// With more than 256 distinct vectors PQ decoding is lossy: a copy's decoded
/// distance to the base is positive, so the prune must still protect the copy
/// after an update of one member of its group is merged.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.duplicates")]
fn a_lossy_update_and_merge_keeps_every_copy_reachable() {
    workers::block_on(async {
        let unique = clustered(UNIQUE);
        let vectors: Vec<Vec<f32>> = unique
            .iter()
            .flat_map(|vector| std::iter::repeat_n(vector.clone(), COPIES))
            .collect();
        let mut index = built_with_duplicates(&vectors).await;

        let far = crate::support::Corpus::new(0xF00D).vector(DIMENSIONS);
        index.insert(NodeId(1), &far).await.unwrap();
        index.build().await.unwrap();

        let reached = reachable(&index).await;
        let stranded: Vec<u64> = (1..=vectors.len() as u64)
            .filter(|id| !reached.contains(id))
            .collect();
        assert!(
            stranded.is_empty(),
            "{} of {} nodes cannot be reached from the entry point: {:?}",
            stranded.len(),
            vectors.len(),
            &stranded[..stranded.len().min(10)]
        );
        let got = ids(&index.search(unique[0].as_slice(), 4, None).await.unwrap());
        let want: RapidHashSet<u64> = (2..=5).collect();
        assert_eq!(got, want, "the remaining copies of the updated vector");
    })
    .unwrap()
}

/// A group of `R + 1` copies at the entry point must not fill every edge list:
/// copies take at most half the slots, leaving edges to distinct nodes.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.duplicates")]
fn more_copies_than_r_leave_the_entry_navigable() {
    workers::block_on(async {
        let distinct = clustered(999);
        let mut mean = vec![0.0f32; DIMENSIONS];
        for vector in &distinct {
            for (sum, x) in mean.iter_mut().zip(vector) {
                *sum += x;
            }
        }
        for x in &mut mean {
            *x /= distinct.len() as f32;
        }
        // Placed first, the mean copies hold the medoid and so the entry point.
        let mut vectors = Vec::with_capacity(1024);
        vectors.extend(std::iter::repeat_n(mean.clone(), 25));
        vectors.extend(distinct);

        let index = built_with_duplicates(&vectors).await;
        let entry = index.state().await.unwrap().unwrap().entry.unwrap();
        assert!(entry.0 <= 25, "the entry point is one of the copies");

        let reached = reachable(&index).await;
        assert_eq!(
            reached.len(),
            vectors.len(),
            "{} of {} nodes cannot be reached from the entry point",
            vectors.len() - reached.len(),
            vectors.len()
        );
        let far = crate::support::Corpus::new(0xF00D).vector(DIMENSIONS);
        let hits = index.search(far.as_slice(), 10, None).await.unwrap();
        assert!(
            hits.iter().any(|hit| hit.id.0 > 25),
            "a search must reach distinct nodes, got {:?}",
            hits.iter().map(|hit| hit.id.0).collect::<Vec<_>>()
        );
    })
    .unwrap()
}
