use crate::common::schema::{users_schema, USERS_SDL};
use db::{AutoCommitMutator, DbCollectionProvider, LensedAutoCommitFetcher, DB};
use document::{DocID, Document};
use query::{DocMutator, QueryExecutor, QueryRequest, QueryRunner};
use serde_json::{json, Value};
use std::sync::Arc;
use storage::RegolithStore;

async fn users() -> (QueryRunner, Arc<AutoCommitMutator>) {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
        .await
        .unwrap();
    let mutator = Arc::new(AutoCommitMutator::new(db.clone()));
    let runner = QueryRunner::with_provider(
        LensedAutoCommitFetcher::new(db.clone()),
        DbCollectionProvider::new_arc(db),
    )
    .with_mutator(mutator.clone());
    (runner, mutator)
}

async fn run(runner: &QueryRunner, request: &str) -> Value {
    let result = runner.execute(QueryRequest::new(request)).await;
    assert!(!result.has_errors(), "{request}: {:?}", result.errors);
    result.data.unwrap()
}

async fn page(runner: &QueryRunner, after: &str, options: &str) -> Value {
    let request = format!(
        r#"{{ _documentArrivals(collection: "Users", after: "{after}" {options}) {{
            head next entries {{ cursor docID }}
        }} }}"#
    );
    run(runner, &request).await["_documentArrivals"].take()
}

async fn assert_name(runner: &QueryRunner, id: &str, name: &str) {
    let request = format!(r#"{{ Users(docID: "{id}") {{ _docID name }} }}"#);
    assert_eq!(
        run(runner, &request).await["Users"],
        json!([{"_docID": id, "name": name}])
    );
}

#[test]
#[mantra_macros::req_test("defra.events.arrivals.local")]
fn batch_add_and_upsert_advance_arrivals_only_for_new_documents() {
    workers::block_on(async {
        let (runner, _) = users().await;
        let added = run(
            &runner,
            r#"mutation { add_Users(input: [{name: "A"}, {name: "B"}]) { _docID } }"#,
        )
        .await;
        let docs = added["add_Users"].as_array().unwrap();
        assert_eq!(docs.len(), 2);
        let a = docs[0]["_docID"].as_str().unwrap();
        let b = docs[1]["_docID"].as_str().unwrap();
        assert_ne!(a, b);

        let first = page(&runner, "0", "limit: 1").await;
        let second = page(&runner, first["next"].as_str().unwrap(), "limit: 1").await;
        for (page, cursor) in [(&first, "1"), (&second, "2")] {
            assert_eq!(page["head"], "2");
            assert_eq!(page["next"], cursor);
            assert_eq!(page["entries"].as_array().unwrap().len(), 1);
            assert_eq!(page["entries"][0]["cursor"], cursor);
        }
        let ids = [&first, &second].map(|p| p["entries"][0]["docID"].as_str().unwrap());
        assert!(ids == [a, b] || ids == [b, a], "batch arrivals: {ids:?}");

        let upsert = r#"mutation {
            upsert_Users(filter: {name: {_eq: "C"}}, add: {name: "C"}, update: {name: "D"}) {
                _docID name
            }
        }"#;
        let created = run(&runner, upsert).await;
        let c = created["upsert_Users"][0]["_docID"].as_str().unwrap();
        assert!(!ids.contains(&c));
        assert_eq!(created["upsert_Users"], json!([{"_docID": c, "name": "C"}]));
        let third = page(&runner, second["next"].as_str().unwrap(), "").await;
        assert_eq!(
            third,
            json!({"head": "3", "next": "3", "entries": [{"cursor": "3", "docID": c}]})
        );

        let updated = run(&runner, upsert).await;
        assert_eq!(updated["upsert_Users"], json!([{"_docID": c, "name": "D"}]));
        assert_name(&runner, c, "D").await;
        assert_eq!(
            page(&runner, third["next"].as_str().unwrap(), "").await,
            json!({"head": "3", "next": "3", "entries": []})
        );
    })
    .unwrap();
}

async fn create(mutator: &AutoCommitMutator, name: &str) -> DocID {
    let mut doc = Document::new(users_schema());
    doc.set("name", name).unwrap();
    mutator.create("Users", doc).await.unwrap().doc_id
}

#[test]
#[mantra_macros::req_test("defra.events.arrivals.local")]
fn direct_updates_preserve_the_original_arrival_and_docid_cursor() {
    workers::block_on(async {
        let (runner, mutator) = users().await;
        let id = create(&mutator, "A").await;
        let a = id.to_string();
        let b = create(&mutator, "B").await.to_string();
        let original = page(&runner, "0", "").await;
        assert_eq!(
            original,
            json!({"head": "2", "next": "2", "entries": [
                {"cursor": "1", "docID": a}, {"cursor": "2", "docID": b}
            ]})
        );
        let head = original["head"].as_str().unwrap();

        for name in ["first", "second"] {
            let mut doc = Document::new(users_schema());
            doc.set_id(id.clone());
            doc.set("name", name).unwrap();
            mutator
                .update("Users", doc, ["name".to_string()].into_iter().collect())
                .await
                .unwrap();
            assert_name(&runner, &a, name).await;
        }

        assert_eq!(
            page(&runner, head, "").await,
            json!({"head": head, "next": head, "entries": []})
        );
        assert_eq!(page(&runner, "0", "").await, original);
        let filter = format!(r#"docID: ["{a}"]"#);
        assert_eq!(
            page(&runner, "0", &filter).await,
            json!({"head": head, "next": "1", "entries": [{"cursor": "1", "docID": a}]})
        );
        assert_eq!(
            page(&runner, "1", &filter).await,
            json!({"head": head, "next": head, "entries": []})
        );
    })
    .unwrap();
}
