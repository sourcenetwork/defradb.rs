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
async fn merge_fresh_copies(copies: u64) {
    let mut index = built_with_duplicates(&clustered(1024)).await;
    let fresh = crate::support::Corpus::new(0x9911).vector(DIMENSIONS);
    for c in 0..copies {
        index.insert(NodeId(1025 + c), &fresh).await.unwrap();
    }
    assert!(
        index.should_build().await.unwrap(),
        "the copies are pending"
    );
    index.build().await.unwrap();

    let reached = reachable(&index).await;
    let stranded: Vec<u64> = (1025..1025 + copies)
        .filter(|id| !reached.contains(id))
        .collect();
    assert!(
        stranded.is_empty(),
        "{} of {copies} copies cannot be reached from the entry point",
        stranded.len(),
    );
    let got = ids(&index
        .search(fresh.as_slice(), copies as usize, None)
        .await
        .unwrap());
    let want: RapidHashSet<u64> = (1025..1025 + copies).collect();
    assert_eq!(got, want, "a search must return all {copies} copies");
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.duplicates")]
fn copies_inserted_after_training_stay_reachable_after_a_merge() {
    workers::block_on(merge_fresh_copies(20)).unwrap()
}

/// A fresh copy group of `R` or more is linked before any back-edge lands, so
/// its copies know nothing of each other and every neighbour is owed all of
/// them.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.duplicates")]
fn a_fresh_copy_group_of_r_or_more_stays_reachable_after_a_merge() {
    workers::block_on(async {
        for copies in [24, 33] {
            merge_fresh_copies(copies).await;
        }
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

/// `copies` identical vectors placed ahead of distinct ones fill a 1,024-node
/// first build, so the copies hold the medoid and with it the entry point.
async fn copies_at_the_entry(copies: usize) {
    let distinct = clustered(1024 - copies);
    let mut mean = vec![0.0f32; DIMENSIONS];
    for vector in &distinct {
        for (sum, x) in mean.iter_mut().zip(vector) {
            *sum += x;
        }
    }
    for x in &mut mean {
        *x /= distinct.len() as f32;
    }
    let mut vectors = Vec::with_capacity(1024);
    vectors.extend(std::iter::repeat_n(mean.clone(), copies));
    vectors.extend(distinct);

    let index = built_with_duplicates(&vectors).await;
    let entry = index.state().await.unwrap().unwrap().entry.unwrap();
    assert!(
        entry.0 <= copies as u64,
        "the entry point is one of the copies"
    );

    let reached = reachable(&index).await;
    let stranded: Vec<u64> = (1..=vectors.len() as u64)
        .filter(|id| !reached.contains(id))
        .collect();
    assert!(
        stranded.is_empty(),
        "{} of {} nodes cannot be reached from the entry point, copies stranded: {:?}",
        stranded.len(),
        vectors.len(),
        stranded
            .iter()
            .filter(|&&id| id <= copies as u64)
            .collect::<Vec<_>>()
    );
    let far = crate::support::Corpus::new(0xF00D).vector(DIMENSIONS);
    let hits = index.search(far.as_slice(), 10, None).await.unwrap();
    assert!(
        hits.iter().any(|hit| hit.id.0 > copies as u64),
        "a search must reach distinct nodes, got {:?}",
        hits.iter().map(|hit| hit.id.0).collect::<Vec<_>>()
    );
}

/// A group of `R + 1` copies at the entry point must not fill every edge list:
/// copies take at most half the slots, leaving edges to distinct nodes.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.duplicates")]
fn more_copies_than_r_leave_the_entry_navigable() {
    workers::block_on(copies_at_the_entry(25)).unwrap()
}

/// Past the slack limit (`R` plus its slack) a copy's pool holds only some of
/// its group, and a window that always began at the group's first member left
/// every later copy without an in-edge.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.duplicates")]
fn a_copy_group_past_the_slack_limit_stays_reachable() {
    workers::block_on(async {
        for copies in [34, 40] {
            copies_at_the_entry(copies).await;
        }
    })
    .unwrap()
}

/// Copies of a neighbour must not displace distinct neighbours: the copy group
/// of another vector is one candidate for the cover test like any other. On
/// the 300 x 5 corpus the distinct ten nearest to a query are found at
/// `RECALL_FLOOR` or better; a representative kept without that test crowded
/// them out and recall fell to 0.895. Copies that are all reachable share the
/// search's `LSearch` slots, so the figure stays below the 0.97 of an index
/// that leaves the copies stranded.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.duplicates")]
fn copies_of_a_neighbour_do_not_crowd_out_distinct_neighbours() {
    const QUERIES: usize = 20;
    const NEAREST: usize = 10;
    const RECALL_FLOOR: f64 = 0.93;
    workers::block_on(async {
        let mut corpus = crate::support::Corpus::new(crate::diskann_engine::SEED);
        let unique = corpus.clustered(UNIQUE, DIMENSIONS, 12, 0.3);
        let queries = corpus.clustered(QUERIES, DIMENSIONS, 12, 0.3);
        let vectors: Vec<Vec<f32>> = unique
            .iter()
            .flat_map(|vector| std::iter::repeat_n(vector.clone(), COPIES))
            .collect();
        let index = built_with_duplicates(&vectors).await;

        let (mut hit, mut total) = (0, 0);
        for query in &queries {
            let mut exact: Vec<(f64, usize)> = unique
                .iter()
                .enumerate()
                .map(|(u, vector)| {
                    (
                        defra_core::vector::Metric::Cosine.distance(query, vector),
                        u,
                    )
                })
                .collect();
            exact.sort_by(|a, b| a.0.total_cmp(&b.0));
            let want: RapidHashSet<usize> = exact.iter().take(NEAREST).map(|&(_, u)| u).collect();

            let mut got = Vec::new();
            for neighbor in index
                .search(query.as_slice(), NEAREST * COPIES, None)
                .await
                .unwrap()
            {
                let group = (neighbor.id.0 as usize - 1) / COPIES;
                if !got.contains(&group) {
                    got.push(group);
                }
            }
            got.truncate(NEAREST);
            hit += got.iter().filter(|group| want.contains(group)).count();
            total += NEAREST;
        }
        let recall = hit as f64 / total as f64;
        assert!(
            recall >= RECALL_FLOOR,
            "distinct recall@{NEAREST} is {recall}, below {RECALL_FLOOR}"
        );
    })
    .unwrap()
}
