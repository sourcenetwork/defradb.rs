//! Database export and import.
//!
//! ```text
//! cargo bench -p benches --bench backup
//! ```
//!
//! Backup is the one operation whose cost scales with the whole database
//! rather than with a request, so it is the operation most likely to be
//! discovered to be slow at exactly the wrong moment. Export writes every
//! document's blocks into a block backup; import reads that backup back and
//! merges every block. Neither had a number.
//!
//! Swept by document count, because the question is whether either side grows
//! worse than linearly.

use std::hint::black_box;
use std::sync::Arc;

use criterion::{criterion_group, criterion_main, BenchmarkId, Criterion, Throughput};
use db::DB;
use document::{Document, NormalValue};
use query::mutator::DocMutator;
use storage::RegolithStore;

mod common;

const COLLECTION: &str = "User";
const CORPUS: [usize; 3] = [100, 1_000, 5_000];

const COLLECTION_SDL: &str = "type User { name: String city: String age: Int }";

struct Fixture {
    db: Arc<DB<RegolithStore>>,
}

/// A database in development mode, the only one that exports and imports.
async fn empty() -> Arc<DB<RegolithStore>> {
    let store = Arc::new(RegolithStore::in_memory().expect("an in-memory store"));
    let options = db::DbOptions::new().with_development(true);
    Arc::new(
        DB::open_from_arc_with_options(store, options)
            .await
            .expect("a database"),
    )
}

/// A development database holding `count` users.
async fn fixture(count: usize) -> Fixture {
    let db = empty().await;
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

    Fixture { db }
}

/// The export options both benchmarks use: the one collection, no keys.
fn options() -> db::backup::ExportOptions {
    db::backup::ExportOptions {
        collections: vec![COLLECTION.to_string()],
        include_keys: false,
    }
}

/// The block backup of `fixture`'s collection, read to its end.
async fn backup(fixture: &Fixture) -> db::Result<Vec<u8>> {
    let mut stream = db::backup::export_backup(&fixture.db, options()).await?;
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.next().await? {
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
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
                let bytes = rt
                    .block_on(async {
                        let mut stream = db::backup::export_backup(&fixture.db, options()).await?;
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
/// Into an empty one: a node that holds the backup's blocks already skips
/// them, so timing an import into a populated one would measure the skip. A
/// fresh database and its copy of the file per batch, built outside the
/// measured region, keep the row honest.
fn import(c: &mut Criterion) {
    let rt = common::owned_runtime();
    let mut group = c.benchmark_group("backup_import");
    group.sample_size(10);
    for count in CORPUS {
        let file = rt
            .block_on(async { backup(&fixture(count).await).await })
            .expect("the export to succeed");
        group.throughput(Throughput::Elements(count as u64));
        group.bench_with_input(BenchmarkId::from_parameter(count), &file, |b, file| {
            b.iter_batched_ref(
                || (rt.block_on(empty()), file.clone()),
                |(target, file)| {
                    rt.block_on(async {
                        let mut upload = db::backup::import_backup(target).await?;
                        upload.push(std::mem::take(file)).await?;
                        upload.finish().await
                    })
                    .expect("the import to succeed")
                },
                criterion::BatchSize::LargeInput,
            )
        });
    }
    group.finish();
}

criterion_group!(benches, export, import);
criterion_main!(benches);
