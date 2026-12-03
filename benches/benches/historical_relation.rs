//! Historical-relation read at a parent CID whose related document has many
//! versions (#3632).
//!
//! ```text
//! cargo bench -p benches --bench historical_relation
//! ```
//!
//! Seeds one `Author` with `N` committed versions, links a `Book` to it, then
//! advances `Author` one more version past the `Book` CID so the cutoff is
//! strictly historical. Timing `Book(cid: …, docID: …) { author { name age } }`
//! compares `main`'s current-state `get_by_ids` lookup against `#3632`'s
//! history scan and DAG replay across `VERSIONS` versions.

use std::hint::black_box;
use std::sync::Arc;

use criterion::{criterion_group, criterion_main, BenchmarkId, Criterion, Throughput};
use db::{AutoCommitMutator, DbCollectionProvider, LensedAutoCommitFetcher, DB};
use document::{Document, NormalValue};
use query::mutator::DocMutator;
use query::{QueryExecutor, QueryRequest, QueryRunner};
use rapidhash::RapidHashSet;
use storage::RegolithStore;

mod common;

const VERSIONS: [usize; 3] = [10, 100, 500];

const SDL: &str = "type Book { name: String rating: Float author: Author } \
                   type Author { name: String age: Int published: [Book] }";

type Runner = QueryRunner<LensedAutoCommitFetcher<RegolithStore>>;

/// One `Author` updated to `versions` committed versions, one `Book` created at
/// that point, and one further `Author` update after the `Book` CID.
async fn fixture(versions: usize) -> (Runner, String) {
    let store = Arc::new(RegolithStore::in_memory().expect("an in-memory store"));
    let db = Arc::new(DB::open_from_arc(store).await.expect("a database"));
    db.add_collection(&defra_core::RequestContext::ambient(), SDL)
        .await
        .expect("the collections to register");

    let mutator = Arc::new(AutoCommitMutator::new(db.clone()));
    let author_schema = db
        .get_collection("Author")
        .expect("the Author collection to read")
        .expect("the Author collection to exist")
        .schema_arc();

    let mut author = Document::new(author_schema.clone());
    author
        .set("name", NormalValue::String("John".into()))
        .unwrap();
    author.set("age", NormalValue::Int(0)).unwrap();
    let author_id = mutator
        .create("Author", author)
        .await
        .expect("the Author create to succeed")
        .doc_id;

    let modified: RapidHashSet<String> = ["age".to_string()].into_iter().collect();
    for version in 1..versions {
        let mut update = Document::with_id(author_id.clone(), author_schema.clone());
        update.set("age", NormalValue::Int(version as i64)).unwrap();
        mutator
            .update("Author", update, modified.clone())
            .await
            .expect("the Author update to succeed");
    }

    let runner = QueryRunner::with_provider(
        LensedAutoCommitFetcher::new(db.clone()),
        DbCollectionProvider::new_arc(db.clone()),
    )
    .with_mutator(mutator.clone() as Arc<dyn DocMutator>);

    let book_response = runner
        .execute(QueryRequest::new(format!(
            r#"mutation {{ add_Book(input: {{name: "Book", rating: 4.9, author: "{author_id}"}}) {{ _docID _version {{ cid }} }} }}"#
        )))
        .await;
    assert!(
        book_response.errors.is_empty(),
        "book seed failed: {:?}",
        book_response.errors
    );
    let book_data = book_response.data.expect("book seed data");
    let book_id = book_data["add_Book"][0]["_docID"]
        .as_str()
        .expect("book docID")
        .to_owned();
    let book_cid = book_data["add_Book"][0]["_version"][0]["cid"]
        .as_str()
        .expect("book cid")
        .to_owned();

    // Advance the related document once past the Book's CID so the cutoff is
    // strictly earlier than the current Author head.
    let mut after = Document::with_id(author_id, author_schema);
    after.set("age", NormalValue::Int(versions as i64)).unwrap();
    mutator
        .update("Author", after, modified)
        .await
        .expect("the post-cutoff Author update to succeed");

    let query = format!(
        r#"query {{ Book(cid: "{book_cid}", docID: "{book_id}") {{ name rating author {{ name age }} }} }}"#
    );
    (runner, query)
}

fn historical_relation(c: &mut Criterion) {
    let rt = common::owned_runtime();
    let mut group = c.benchmark_group("historical_relation");
    group.sample_size(20);

    for versions in VERSIONS {
        let (runner, query) = rt.block_on(fixture(versions));
        let check = rt.block_on(runner.execute(QueryRequest::new(&query)));
        assert!(
            check.errors.is_empty(),
            "historical_relation/{versions} failed: {:?}",
            check.errors
        );
        let data = check.data.expect("historical_relation data");
        assert_eq!(data["Book"][0]["name"], "Book");
        assert_eq!(data["Book"][0]["author"]["name"], "John");
        let age = data["Book"][0]["author"]["age"]
            .as_i64()
            .expect("expected an author age");
        let expected_historical = (versions - 1) as i64;
        let expected_current = versions as i64;
        assert!(
            age == expected_historical || age == expected_current,
            "expected historical age {expected_historical} or current-head baseline age {expected_current}, got {age} in {data}"
        );

        group.throughput(Throughput::Elements(1));
        group.bench_with_input(
            BenchmarkId::new("related_versions", versions),
            &query,
            |b, query| {
                b.iter(|| {
                    let response =
                        rt.block_on(runner.execute(QueryRequest::new(black_box(query.as_str()))));
                    assert!(
                        response.errors.is_empty(),
                        "historical_relation/{versions} failed: {:?}",
                        response.errors
                    );
                    black_box(response)
                })
            },
        );
    }
    group.finish();
}

criterion_group!(benches, historical_relation);
criterion_main!(benches);
