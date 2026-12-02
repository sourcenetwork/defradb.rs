//! A cold resident-code cache competes with an index that is actively searched.

use std::sync::Arc;

use crate::diskann_engine::{corpus, params, Counting, K, SEED};
use db::index::vector::budget::MemoryBudget;
use db::index::vector::engine::ann::VectorIndexEngine;
use db::index::vector::engine::diskann::{CodeCache, CodeCaches, DiskAnn, DiskAnnParams};
use db::index::vector::store::NodeId;
use defra_core::vector::Metric;

#[test]
fn a_busy_index_reclaims_an_idle_index_without_changing_hits() {
    workers::block_on(async {
        cold_old_hot_new(true, 48, 4).await;
    })
    .unwrap();
}

#[test]
#[ignore = "measures two resident indexes competing for one budget"]
fn benchmark_cold_old_hot_new() {
    workers::block_on(async {
        for reclaim in [false, true, false, true, false, true] {
            cold_old_hot_new(reclaim, 500, 1).await;
        }
    })
    .unwrap();
}

async fn cold_old_hot_new(reclaim: bool, searches: usize, threads: usize) {
    let (vectors, queries) = corpus();
    let params = DiskAnnParams {
        resident_codes: true,
        ..params()
    };
    let mut index = DiskAnn::try_new(Counting::new(), Metric::Cosine, params, SEED).unwrap();
    for (i, vector) in vectors.iter().enumerate() {
        index.insert(NodeId(i as u64 + 1), vector).await.unwrap();
    }
    index.build().await.unwrap();

    let sizing = Arc::new(CodeCache::default());
    index = index.with_codes(sizing.clone());
    let expected = index.search(&queries[0], K, None).await.unwrap();
    let budget = MemoryBudget::new(sizing.resident_bytes());
    let caches = CodeCaches::new(budget.clone());
    // Independent cache handles sharing only the budget implement first-come.
    let make_cache = |id| {
        if reclaim {
            caches.get(id, 1)
        } else {
            Arc::new(CodeCache::with_budget(budget.clone()))
        }
    };
    let cold = make_cache(1);
    let hot = make_cache(2);
    let cold_index = index.with_codes(cold.clone());
    cold_index.search(&queries[0], K, None).await.unwrap();
    assert_eq!(budget.used(), budget.limit());

    let index = DiskAnn::try_new(cold_index.store().fork(), Metric::Cosine, params, SEED)
        .unwrap()
        .with_codes(hot.clone());
    let before = index.store().code_reads();
    let mut elapsed = std::thread::scope(|scope| {
        let (index, expected, budget, query) = (&index, &expected, &budget, &queries[0]);
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(move || {
                    workers::block_on(async {
                        let mut elapsed = Vec::with_capacity(searches / threads);
                        for _ in 0..searches / threads {
                            let start = std::time::Instant::now();
                            let found = index.search(query, K, None).await.unwrap();
                            elapsed.push(start.elapsed().as_micros());
                            assert_eq!(&found, expected);
                            assert!(budget.used() <= budget.limit());
                        }
                        elapsed
                    })
                    .unwrap()
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|worker| worker.join().unwrap())
            .collect::<Vec<_>>()
    });
    let reads = index.store().code_reads() - before;
    elapsed.sort_unstable();
    eprintln!(
        "reclaim={reclaim} queries={searches} reads={reads} p50={}us p99={}us used={}/{} cold={} hot={}",
        elapsed[searches / 2],
        elapsed[searches * 99 / 100],
        budget.used(),
        budget.limit(),
        cold.resident_bytes(),
        hot.resident_bytes(),
    );
    if reclaim {
        assert_eq!(cold.resident_bytes(), 0);
        assert!(hot.resident_bytes() > 0);
        let before = index.store().code_reads();
        assert_eq!(index.search(&queries[0], K, None).await.unwrap(), expected);
        assert_eq!(index.store().code_reads(), before);
        caches.evict_collection(1);
        let hot_bytes = hot.resident_bytes();
        let spare = budget.charge(budget.limit() - budget.used()).unwrap();
        for _ in 0..16 {
            assert_eq!(
                cold_index.search(&queries[0], K, None).await.unwrap(),
                expected,
            );
        }
        assert_eq!(hot.resident_bytes(), hot_bytes);
        drop(spare);
    } else {
        assert_eq!(cold.resident_bytes(), budget.limit());
        assert_eq!(hot.resident_bytes(), 0);
    }
    caches.evict(2, 1);
    drop((index, cold_index, hot, cold));
    kovan::flush();
    assert_eq!(budget.used(), 0);
}
