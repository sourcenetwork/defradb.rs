//! A Single view's full build, with and without its view-level tree.
//!
//! ```text
//! cargo bench -p benches --bench view_build
//! ```
//!
//! `refresh_views` rebuilds the view into a new generation: its query, its
//! view blocks and position keys, a page per transaction. Under
//! `Materialized` each page also edits the generation's kept view-level tree;
//! under `MaterializedPerPull` it keeps none, as every build did before the
//! tree existed, so the gap between the two is the tree's cost.
//!
//! Each build leaves the generation it replaced to the sweep. It is swept
//! between builds, outside the time measured, so no build runs beside the
//! sweep of the one before or over a store that grows with the iterations.

use std::sync::Arc;
use std::time::{Duration, Instant};

use criterion::{criterion_group, criterion_main, BenchmarkId, Criterion, Throughput};
use db::DB;
use document::Document;
use query::mutator::DocMutator;
use storage::RegolithStore;

mod common;

const SOURCES: [usize; 2] = [256, 2048];
const MODES: [&str; 2] = ["MaterializedPerPull", "Materialized"];
const USERS: &str = "type Users { name: String }";

/// A node holding `sources` users and a Single view over their names.
async fn fixture(sources: usize, mode: &str) -> Arc<DB> {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    db.add_collection(&defra_core::RequestContext::ambient(), USERS)
        .await
        .unwrap();
    let schema = query::parse_sdl(USERS).unwrap().remove(0);
    let mutator = db::AutoCommitMutator::new(Arc::clone(&db));
    for index in 0..sources {
        let mut doc = Document::new(schema.clone());
        doc.set("name", format!("user {index}")).unwrap();
        mutator.create("Users", doc).await.unwrap();
    }
    db::DbTransactionRegistry::new(Arc::clone(&db))
        .add_view(
            &defra_core::RequestContext::ambient(),
            "Users { name }",
            &format!("type UserView @storage(mode: {mode}) {{ name: String }}"),
            None,
            query::QueryLimits::default(),
        )
        .await
        .unwrap();
    db
}

fn bench_view_build(c: &mut Criterion) {
    let rt = common::runtime(0);
    let mut group = c.benchmark_group("view_build");
    for sources in SOURCES {
        group.throughput(Throughput::Elements(sources as u64));
        for mode in MODES {
            let db = rt.block_on(fixture(sources, mode));
            group.bench_with_input(BenchmarkId::new(mode, sources), &db, |b, db| {
                b.iter_custom(|iters| {
                    rt.block_on(async {
                        let mut timed = Duration::ZERO;
                        for _ in 0..iters {
                            let started = Instant::now();
                            db.refresh_views(db::CollectionSelector::default())
                                .await
                                .unwrap();
                            timed += started.elapsed();
                            db.drain_view_sweep().await.unwrap();
                        }
                        timed
                    })
                });
            });
        }
    }
    group.finish();
}

criterion_group!(benches, bench_view_build);
criterion_main!(benches);
