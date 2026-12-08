//! Compare the same searches with first-come admission and with reclamation.

use std::sync::Arc;
use std::time::Instant;

use db::index::vector::budget::MemoryBudget;
use db::index::vector::engine::ann::{Neighbor, VectorIndexEngine};
use db::index::vector::engine::diskann::{CodeCache, CodeCaches, DiskAnn, DiskAnnParams};
use db::index::vector::store::{MemoryNodeStore, NodeId};
use defra_core::vector::Metric;

use super::diskann_engine::{corpus, params, Counting, K, SEED};

const QUERIES: usize = 24;

async fn build(vectors: &[Vec<f32>]) -> DiskAnn<Counting> {
    let params = DiskAnnParams {
        resident_codes: true,
        ..params()
    };
    let mut index = DiskAnn::try_new(
        Counting::new(MemoryNodeStore::new()),
        Metric::Cosine,
        params,
        SEED,
    )
    .unwrap();
    for (offset, vector) in vectors.iter().enumerate() {
        index
            .insert(NodeId(offset as u64 + 1), vector)
            .await
            .unwrap();
    }
    index.build().await.unwrap();
    index
}

struct Run {
    hits: Vec<Vec<Neighbor>>,
    reads: Vec<usize>,
    nanos: Vec<u128>,
}

impl Run {
    fn report(&self, policy: &str) {
        let mut nanos = self.nanos.clone();
        nanos.sort_unstable();
        eprintln!(
            "{policy}: {} code point reads over {QUERIES} searches (last {}), p50 {:.3} ms, p99 {:.3} ms",
            self.reads.iter().sum::<usize>(),
            self.reads[QUERIES - 1],
            nanos[QUERIES.div_ceil(2) - 1] as f64 / 1e6,
            nanos[(QUERIES * 99).div_ceil(100) - 1] as f64 / 1e6,
        );
    }
}

async fn search(index: &DiskAnn<Counting>, budget: &MemoryBudget, query: &[f32]) -> Run {
    let mut run = Run {
        hits: Vec::new(),
        reads: Vec::new(),
        nanos: Vec::new(),
    };
    for _ in 0..QUERIES {
        let before = index.store().code_reads();
        let start = Instant::now();
        run.hits.push(index.search(query, K, None).await.unwrap());
        run.nanos.push(start.elapsed().as_nanos());
        run.reads.push(index.store().code_reads() - before);
        assert!(budget.used() <= budget.limit());
    }
    run
}

/// The cold index is searched first and uses almost the entire node budget.
/// The second index then gets repeated searches for the same working set.
#[test]
fn cold_first_hot_later_uses_fewer_code_reads_with_reclamation() {
    workers::block_on(async {
        let (vectors, queries) = corpus();
        let query = &queries[0];
        let mut cold = build(&vectors).await;
        let mut hot = build(&vectors).await;
        let unlimited = Arc::new(CodeCache::default());
        cold = cold.with_codes(unlimited.clone());
        let expected = cold.search(query.as_slice(), K, None).await.unwrap();
        // Leave room for the bulk loader's conservative reservation, but
        // little enough room after settlement to put the hot walk under pressure.
        let limit = unlimited.resident_bytes() + 400;
        let before = MemoryBudget::new(limit);
        let cold_first = Arc::new(CodeCache::with_budget(before.clone()));
        cold = cold.with_codes(cold_first.clone());
        hot = hot.with_codes(Arc::new(CodeCache::with_budget(before.clone())));
        assert_eq!(
            cold.search(query.as_slice(), K, None).await.unwrap(),
            expected
        );
        assert!(cold_first.resident_bytes() > limit * 9 / 10);
        let first_come = search(&hot, &before, query).await;
        first_come.report("first come");

        let after = MemoryBudget::new(limit);
        let caches = CodeCaches::new(after.clone());
        let cold_cache = caches.get(1, 1);
        cold = cold.with_codes(cold_cache.clone());
        assert_eq!(
            cold.search(query.as_slice(), K, None).await.unwrap(),
            expected
        );
        assert_eq!(cold_cache.resident_bytes(), cold_first.resident_bytes());
        hot = hot.with_codes(caches.get(2, 1));
        let reclaim = search(&hot, &after, query).await;
        reclaim.report("reclamation");
        assert_eq!(reclaim.hits, first_come.hits);
        assert_eq!(cold_cache.resident_bytes(), 0);
        assert!(first_come.reads[QUERIES - 1] > 0);
        assert_eq!(reclaim.reads[QUERIES - 1], 0);
        assert!(reclaim.reads.iter().sum::<usize>() < first_come.reads.iter().sum());
        assert_eq!(
            cold.search(query.as_slice(), K, None).await.unwrap(),
            expected
        );
    })
    .unwrap();
}
