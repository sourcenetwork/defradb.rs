//! GraphQL execution end to end, over a real database.
//!
//! ```text
//! cargo bench -p benches --bench query_e2e
//! ```
//!
//! [`parsing`](../parsing.rs) times the parser and [`planner`](../planner.rs)
//! times plan construction. [`transport`](../transport.rs) times the HTTP layer
//! against a stub executor that does no database work at all. Between them, the
//! thing a user actually waits for, a query running against documents on disk,
//! was never measured.
//!
//! This drives `QueryRunner` over the real fetcher and the real store, so a row
//! here is the whole cost: parse, plan, index selection, scan, filter, sort,
//! aggregate and render. Parameterized by result-set size, because a query
//! shape that is fine over ten documents is not automatically fine over ten
//! thousand.

use std::hint::black_box;
use std::sync::Arc;

use criterion::{criterion_group, criterion_main, BenchmarkId, Criterion, Throughput};
use db::DB;
use document::{Document, NormalValue};
use query::mutator::DocMutator;
use query::{QueryExecutor, QueryRequest, QueryRunner};
use storage::RegolithStore;

mod common;

const COLLECTION: &str = "User";
const CORPUS: [usize; 3] = [100, 1_000, 5_000];

const COLLECTION_SDL: &str = "type User { name: String city: String age: Int }";

/// The same collection with a secondary index on `city`, so an `_eq` on it
/// is an index ExactMatch.
const INDEXED_COLLECTION_SDL: &str =
    r#"type User { name: String city: String @index(name: "city_idx") age: Int }"#;

/// A database holding `count` documents, and a runner over it.
async fn fixture(count: usize) -> impl QueryExecutor {
    fixture_of(count, COLLECTION_SDL).await
}

/// A database holding `count` documents of the collection `sdl` defines, and
/// a runner over it.
async fn fixture_of(count: usize, sdl: &str) -> impl QueryExecutor {
    let store = Arc::new(RegolithStore::in_memory().expect("an in-memory store"));
    let db = Arc::new(DB::open_from_arc(store).await.expect("a database"));
    let version = db
        .add_collection(&defra_core::RequestContext::ambient(), sdl)
        .await
        .expect("the collection to register")
        .remove(0);

    let mutator = Arc::new(db::write::autocommit::AutoCommitMutator::new(db.clone()));
    // Ten cities and a spread of ages, so a filter selects a tenth of the
    // corpus rather than all of it or none: a predicate nothing matches
    // measures the scan and never the rest of the pipeline.
    for seq in 0..count {
        let mut doc = Document::new(version.clone());
        doc.set("name", NormalValue::String(format!("person-{seq}")))
            .unwrap();
        doc.set("city", NormalValue::String(format!("city-{}", seq % 10)))
            .unwrap();
        doc.set("age", NormalValue::Int((seq % 80) as i64 + 18))
            .unwrap();
        mutator
            .create(COLLECTION, doc)
            .await
            .expect("the seed create to succeed");
    }

    let fetcher = db::AutoCommitFetcher::new(db.clone());
    QueryRunner::new(fetcher, vec![version]).with_mutator(mutator as Arc<dyn DocMutator>)
}

/// Every shape a read-heavy application actually issues.
const SHAPES: [(&str, &str); 7] = [
    ("scan_all", "query { User { name city age } }"),
    ("count_all", "query { COUNT(User: {}) }"),
    (
        "filter_eq",
        r#"query { User(filter: {city: {_eq: "city-3"}}) { name age } }"#,
    ),
    (
        "filter_range",
        "query { User(filter: {age: {_gt: 40, _lt: 60}}) { name age } }",
    ),
    (
        "order_limit",
        "query { User(order: {age: DESC}, limit: 20) { name age } }",
    ),
    (
        "filter_order_limit",
        r#"query { User(filter: {city: {_eq: "city-3"}}, order: {age: ASC}, limit: 10) { name age } }"#,
    ),
    (
        "offset_page",
        "query { User(limit: 20, offset: 200) { name age } }",
    ),
];

fn shapes(c: &mut Criterion) {
    let rt = common::owned_runtime();
    let mut group = c.benchmark_group("query_e2e");
    group.sample_size(20);

    for count in CORPUS {
        let runner = rt.block_on(fixture(count));
        for (name, query) in SHAPES {
            if name == "count_all" {
                let response = rt.block_on(runner.execute(QueryRequest::new(query)));
                assert!(
                    response.errors.is_empty(),
                    "{name} failed: {:?}",
                    response.errors
                );
                assert_eq!(
                    response
                        .data
                        .as_ref()
                        .and_then(|data| data.get("COUNT"))
                        .and_then(|value| value.as_u64()),
                    Some(count as u64),
                    "count_all must count every seeded document"
                );
            }
            group.throughput(Throughput::Elements(count as u64));
            group.bench_with_input(BenchmarkId::new(name, count), &query, |b, query| {
                b.iter(|| {
                    let response =
                        rt.block_on(runner.execute(QueryRequest::new(black_box(*query))));
                    // A query that errored did no work, and timing it would
                    // report the error path as if it were the query.
                    assert!(
                        response.errors.is_empty(),
                        "{name} failed: {:?}",
                        response.errors
                    );
                    black_box(response)
                })
            });
        }
    }
    group.finish();
}

/// An index `_eq` matches a tenth of the corpus. With a limit, only the page
/// needs its short IDs resolved to DocIDs; without one, all of them do.
const INDEXED_SHAPES: [(&str, &str); 3] = [
    (
        "index_eq",
        r#"query { User(filter: {city: {_eq: "city-3"}}) { name age } }"#,
    ),
    (
        "index_eq_limit_1",
        r#"query { User(filter: {city: {_eq: "city-3"}}, limit: 1) { name age } }"#,
    ),
    (
        "index_eq_limit_10",
        r#"query { User(filter: {city: {_eq: "city-3"}}, limit: 10) { name age } }"#,
    ),
];

fn indexed(c: &mut Criterion) {
    let rt = common::owned_runtime();
    let mut group = c.benchmark_group("query_e2e_indexed");
    group.sample_size(20);

    for count in CORPUS {
        let runner = rt.block_on(fixture_of(count, INDEXED_COLLECTION_SDL));
        for (name, query) in INDEXED_SHAPES {
            group.throughput(Throughput::Elements(count as u64));
            group.bench_with_input(BenchmarkId::new(name, count), &query, |b, query| {
                b.iter(|| {
                    let response =
                        rt.block_on(runner.execute(QueryRequest::new(black_box(*query))));
                    assert!(
                        response.errors.is_empty(),
                        "{name} failed: {:?}",
                        response.errors
                    );
                    black_box(response)
                })
            });
        }
    }
    group.finish();
}

/// A mutation through the same surface, so the write path is comparable with
/// the read one at the level a user sees rather than at the mutator's.
fn mutation(c: &mut Criterion) {
    let rt = common::owned_runtime();
    let runner = rt.block_on(fixture(100));
    let mut group = c.benchmark_group("query_e2e_mutation");
    group.sample_size(20);
    let mut seq = 0usize;
    group.bench_function("create", |b| {
        b.iter(|| {
            seq += 1;
            let query = format!(
                r#"mutation {{ create_User(input: {{name: "new-{seq}", city: "city-9", age: 33}}) {{ name }} }}"#
            );
            let response = rt.block_on(runner.execute(QueryRequest::new(query)));
            assert!(
                response.errors.is_empty(),
                "create failed: {:?}",
                response.errors
            );
            black_box(response)
        })
    });
    group.finish();
}

criterion_group!(benches, shapes, indexed, mutation);
criterion_main!(benches);
