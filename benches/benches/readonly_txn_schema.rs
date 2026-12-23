//! Short read-only transactions resolving collections, on a Gents-sized schema.
//!
//! ```text
//! cargo bench -p benches --bench readonly_txn_schema
//! ```
//!
//! A Gents node holds ~100 collections and reads through short read-only
//! transactions whose statements declare `$variables`. Two costs sit on that
//! path before the model call, and both were unmeasured:
//!
//! - `TxnCollectionProvider::get_collection` resolved a collection from the
//!   system store on every statement of a read-only transaction, so each one
//!   paid a name read, a definition read and an index-status load per
//!   collection it touched.
//! - `QueryRunner::request_schema` needs a schema to check a statement's
//!   `$variables` positions against. It listed and loaded every collection the
//!   transaction could see, because a transaction provider reported no schema
//!   epoch to key a built schema on.
//!
//! Each row is one short read-only transaction that runs one statement with
//! variables, opened fresh the way Gents opens one. The collection count is
//! the multiplier: the per-statement cost is flat in it on the fixed path and
//! grows with it on the old one.

use std::hint::black_box;
use std::sync::Arc;

use criterion::{criterion_group, criterion_main, BenchmarkId, Criterion, Throughput};
use db::{DbCollectionProvider, DbTransactionRegistry, LensedAutoCommitFetcher, DB};
use defra_core::RequestContext;
use query::{QueryExecutor, QueryRequest, QueryRunner};
use serde_json::json;
use storage::RegolithStore;

mod common;

/// Collections in the node's schema. Gents holds 97 core types plus pack
/// collections, so 100 is the size to measure; 17 brackets a small node.
const COLLECTIONS: [usize; 2] = [17, 100];

/// A schema of `count` collections, each a handful of scalar fields, as Gents
/// core types are.
fn schema(count: usize) -> String {
    let mut sdl = String::new();
    for index in 0..count {
        sdl.push_str(&format!(
            "type C{index} {{ name: String city: String age: Int active: Boolean }}\n"
        ));
    }
    sdl
}

/// The statement Gents issues: one filter, one variable, one field.
///
/// Declares `$city` and uses it, so the runner has to check its position
/// against a request schema before it can run.
const STATEMENT: &str =
    r#"query Find($city: String) { C0(filter: {city: {_eq: $city}}) { name } }"#;

fn variables() -> serde_json::Value {
    json!({ "city": "city-3" })
}

async fn fixture(count: usize) -> Arc<dyn QueryExecutor> {
    let store = Arc::new(RegolithStore::in_memory().expect("an in-memory store"));
    let db = Arc::new(DB::open_from_arc(store).await.expect("a database"));
    db.add_collection(&RequestContext::ambient(), &schema(count))
        .await
        .expect("the schema to register");
    let provider = DbCollectionProvider::new_arc(Arc::clone(&db));
    let registry = Arc::new(DbTransactionRegistry::new(Arc::clone(&db)));
    Arc::new(QueryRunner::with_arc_registry_and_provider(
        LensedAutoCommitFetcher::new(db),
        provider,
        registry,
    ))
}

fn bench(c: &mut Criterion) {
    let rt = common::owned_runtime();
    let mut group = c.benchmark_group("readonly_txn_schema");
    group.sample_size(20);

    for count in COLLECTIONS {
        let runner = rt.block_on(fixture(count));
        group.throughput(Throughput::Elements(1));
        group.bench_with_input(BenchmarkId::new("short_read_txn", count), &count, |b, _| {
            b.iter(|| {
                let response = rt.block_on(async {
                    let handle = runner.begin_txn(true).await.expect("a transaction begins");
                    let mut request = QueryRequest::new(STATEMENT);
                    request.variables = Some(variables());
                    let response = runner.execute_in_txn(request, &handle).await;
                    runner
                        .discard_txn(&handle)
                        .await
                        .expect("the transaction ends");
                    response
                });
                assert!(
                    response.errors.is_empty(),
                    "the statement failed: {:?}",
                    response.errors
                );
                black_box(response)
            })
        });
    }
    group.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
