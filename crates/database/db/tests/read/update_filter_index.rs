//! What a filter-based update reads from the store: the documents the index
//! names for its filter, not the whole collection. [`CountingStore`] counts
//! the point lookups and scanned keys below the fetcher, where reading every
//! document of the collection shows up.

use crate::common::counting_store::CountingStore;
use crate::common::schema::parsed;
use db::{AutoCommitMutator, LensedAutoCommitFetcher, DB};
use document::{Document, NormalValue};
use query::{DocMutator, QueryExecutor, QueryRequest};
use std::sync::Arc;
use storage::RegolithStore;

const DOCS: usize = 2000;
const SDL: &str = "type Obj { objectId: String @index n: Int }";

type Store = CountingStore<RegolithStore>;
type Db = (Arc<DB>, Arc<Store>);

/// `Obj` holding `o00000` to `o01999`, each with `n: 0`.
async fn seeded_db() -> Db {
    let store = Arc::new(CountingStore::new(RegolithStore::in_memory().unwrap()));
    let db = Arc::new(DB::from_arc(Arc::clone(&store)).unwrap());
    db.add_collection(&defra_core::RequestContext::ambient(), SDL)
        .await
        .unwrap();
    let schema = parsed(SDL);
    let docs = (0..DOCS)
        .map(|i| {
            let mut doc = Document::new(schema.clone());
            doc.set("objectId", NormalValue::String(format!("o{i:05}")))
                .unwrap();
            doc.set("n", NormalValue::Int(0)).unwrap();
            doc
        })
        .collect();
    AutoCommitMutator::new(db.clone())
        .create_many("Obj", docs)
        .await
        .unwrap();
    (db, store)
}

/// The objectIds `update_Obj(filter: <filter>)` returns, and the point
/// lookups plus scanned keys it cost.
async fn update_cost((db, store): &Db, filter: &str) -> (Vec<String>, usize) {
    let runner = query::QueryRunner::with_provider(
        LensedAutoCommitFetcher::new(db.clone()),
        db::DbCollectionProvider::new_arc(db.clone()),
    )
    .with_mutator(Arc::new(AutoCommitMutator::new(db.clone())));
    let before = store.point_gets() + store.keys_read();
    let response = runner
        .execute(QueryRequest::new(format!(
            "mutation {{ update_Obj(filter: {filter}, input: {{n: 1}}) {{ objectId }} }}"
        )))
        .await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    let updated = response.data.unwrap()["update_Obj"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["objectId"].as_str().unwrap().to_owned())
        .collect();
    (updated, store.point_gets() + store.keys_read() - before)
}

#[test]
#[mantra_macros::req_test("defra.index.update.filter-through-index")]
fn an_indexed_eq_update_reads_only_the_document_the_index_names() {
    workers::block_on(async {
        let db = seeded_db().await;
        let (updated, reads) = update_cost(&db, r#"{objectId: {_eq: "o01000"}}"#).await;
        assert_eq!(updated, ["o01000"]);
        assert!(
            reads < DOCS / 10,
            "a one-document update over {DOCS} documents read {reads} keys (observed: 16 through \
             the index, 8008 scanning the collection); it must read the document the index \
             names, not the collection"
        );
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.index.update.filter-through-index")]
fn an_indexed_or_update_reads_only_the_documents_its_branches_name() {
    workers::block_on(async {
        let db = seeded_db().await;
        let (updated, reads) = update_cost(
            &db,
            r#"{_or: [{objectId: {_eq: "o01500"}}, {objectId: {_eq: "o00500"}}]}"#,
        )
        .await;
        assert_eq!(updated, ["o00500", "o01500"], "collection order");
        assert!(
            reads < DOCS / 10,
            "a two-document update over {DOCS} documents read {reads} keys (observed: 29 through \
             the index, 8013 scanning the collection); it must read the documents the index \
             names, not the collection"
        );
    })
    .unwrap()
}
