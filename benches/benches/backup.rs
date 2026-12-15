//! Database export and import.
//!
//! ```text
//! cargo bench -p benches --bench backup
//! ```
//!
//! Backup is the one operation whose cost scales with the whole database
//! rather than with a request, so it is the operation most likely to be
//! discovered to be slow at exactly the wrong moment. Export writes every
//! document's blocks into a block backup; import writes every document of a
//! JSON backup back through the mutator. Neither had a number.
//!
//! Swept by document count, because the question is whether either side grows
//! worse than linearly.

use std::hint::black_box;
use std::sync::Arc;

use criterion::{criterion_group, criterion_main, BenchmarkId, Criterion, Throughput};
use db::DB;
use document::{Document, NormalValue};
use query::mutator::DocMutator;
use query::{QueryExecutor, QueryRunner};
use storage::RegolithStore;

mod common;

const COLLECTION: &str = "User";
const CORPUS: [usize; 3] = [100, 1_000, 5_000];

const COLLECTION_SDL: &str = "type User { name: String city: String age: Int }";

struct Fixture {
    db: Arc<DB<RegolithStore>>,
    runner: Arc<dyn QueryExecutor>,
}

/// A database in development mode, the only one that exports and imports.
async fn fixture(count: usize) -> Fixture {
    let store = Arc::new(RegolithStore::in_memory().expect("an in-memory store"));
    let options = db::DbOptions::new().with_development(true);
    let db = Arc::new(
        DB::open_from_arc_with_options(store, options)
            .await
            .expect("a database"),
    );
    let version = db
        .add_collection(&defra_core::RequestContext::ambient(), COLLECTION_SDL)
        .await
        .expect("the collection to register")
        .remove(0);

    let mutator = Arc::new(db::write::autocommit::AutoCommitMutator::new(db.clone()));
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
    let runner: Arc<dyn QueryExecutor> = Arc::new(
        QueryRunner::new(fetcher, vec![version]).with_mutator(mutator as Arc<dyn DocMutator>),
    );
    Fixture { db, runner }
}

/// The JSON backup an import reads, holding the documents [`fixture`] adds.
fn json_dump(count: usize) -> String {
    let users: Vec<_> = (0..count)
        .map(|seq| {
            serde_json::json!({
                "name": format!("person-{seq}"),
                "city": format!("city-{}", seq % 10),
                "age": (seq % 80) as i64 + 18,
            })
        })
        .collect();
    serde_json::json!({ (COLLECTION): users }).to_string()
}

/// A block backup of the collection, read to its end.
fn export(c: &mut Criterion) {
    let rt = common::owned_runtime();
    let mut group = c.benchmark_group("backup_export");
    group.sample_size(10);
    for count in CORPUS {
        let fixture = rt.block_on(fixture(count));
        group.throughput(Throughput::Elements(count as u64));
        group.bench_with_input(BenchmarkId::from_parameter(count), &count, |b, _| {
            b.iter(|| {
                let options = db::backup::ExportOptions {
                    collections: vec![COLLECTION.to_string()],
                    include_keys: false,
                };
                let bytes = rt
                    .block_on(async {
                        let mut stream = db::backup::export_backup(&fixture.db, options).await?;
                        let mut bytes = 0;
                        while let Some(chunk) = stream.next().await? {
                            bytes += chunk.len();
                        }
                        db::Result::Ok(bytes)
                    })
                    .expect("the export to succeed");
                black_box(bytes)
            })
        });
    }
    group.finish();
}

/// Restore, into an empty database.
///
/// Not into a populated one: `import_database` refuses a document whose id is
/// already present ("a document with the given ID already exists"), so restore
/// is a fresh-database operation and timing it against a populated one would
/// measure the rejection path. A fresh database per batch, built outside the
/// measured region, is what keeps the row honest.
fn import(c: &mut Criterion) {
    let rt = common::owned_runtime();
    let mut group = c.benchmark_group("backup_import");
    group.sample_size(10);
    for count in CORPUS {
        let dump = json_dump(count);
        group.throughput(Throughput::Elements(count as u64));
        group.bench_with_input(BenchmarkId::from_parameter(count), &dump, |b, dump| {
            b.iter_batched_ref(
                || rt.block_on(fixture(0)),
                |target| {
                    black_box(
                        rt.block_on(db::backup::import_database(
                            &target.db,
                            &target.runner,
                            black_box(dump),
                        ))
                        .expect("the import to succeed"),
                    )
                },
                criterion::BatchSize::LargeInput,
            )
        });
    }
    group.finish();
}

/// Restore through a signing node's own request path, into an empty node:
/// what `defradb client backup import` costs once every block is signed.
fn import_signed_node(c: &mut Criterion) {
    let rt = common::owned_runtime();
    let mut group = c.benchmark_group("backup_import_signed_node");
    group.sample_size(10);
    for count in CORPUS {
        let dump = json_dump(count);
        group.throughput(Throughput::Elements(count as u64));
        group.bench_with_input(BenchmarkId::from_parameter(count), &dump, |b, dump| {
            b.iter_batched_ref(
                || {
                    rt.block_on(async {
                        let node = defra_node::Node::builder()
                            .enable_signing()
                            .with_development(true)
                            .build()
                            .await
                            .expect("a signing node");
                        node.anonymous()
                            .add_collection("type User { name: String city: String age: Int }")
                            .await
                            .expect("the collection to register");
                        node
                    })
                },
                |node| {
                    rt.block_on(node.anonymous().import_backup(black_box(dump)))
                        .expect("the import to succeed")
                },
                criterion::BatchSize::LargeInput,
            )
        });
    }
    group.finish();
}

criterion_group!(benches, export, import, import_signed_node);
criterion_main!(benches);
