//! Version IDs travel together through DELETE and the real management adapter.

use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::http::{header::CONTENT_TYPE, Request, StatusCode};
use axum::Router;
use db::{
    AutoCommitMutator, DbCollectionProvider, DbTransactionRegistry, LensedAutoCommitFetcher, DB,
};
use defra_core::RequestContext;
use defra_http::collection_mgmt_adapter::CollectionManagementAdapter;
use defra_http::router::AppStateBuilder;
use document::Document;
use query::{DocMutator, QueryRunner};
use serde_json::{json, Value};
use storage::RegolithStore;
use tower::ServiceExt;

async fn setup() -> (Arc<DB>, Router) {
    let db = Arc::new(DB::open(RegolithStore::in_memory().unwrap()).await.unwrap());
    db.add_collection(
        &RequestContext::ambient(),
        "type Books { title: String } type Users { name: String }",
    )
    .await
    .unwrap();
    let runner = QueryRunner::with_arc_registry_and_provider(
        LensedAutoCommitFetcher::new(db.clone()),
        DbCollectionProvider::new_arc(db.clone()),
        Arc::new(DbTransactionRegistry::new(db.clone())),
    );
    let state = AppStateBuilder::new(Arc::new(runner), edge::testing::edge())
        .with_collection_mgmt(CollectionManagementAdapter::new_arc(db.clone()))
        .build();
    (db, defra_http::create_router_with_state(state))
}

fn version_ids(versions: Vec<schema::CollectionVersion>) -> Vec<String> {
    let mut ids: Vec<_> = versions.into_iter().map(|v| v.version_id).collect();
    ids.sort_unstable();
    ids
}

async fn versions(db: &DB) -> Vec<String> {
    version_ids(db.get_all_collection_versions().await.unwrap())
}

async fn assert_versions(db: &DB, router: &Router, expected: &[String]) {
    // Both versions in this fixture are active. Check the active cache and
    // the persisted versions separately after each delete attempt.
    for path in [
        "/api/v0/collections",
        "/api/v0/collections?get_inactive=true",
    ] {
        let request = Request::get(path).body(Body::empty()).unwrap();
        let listed = send(router, request, StatusCode::OK).await;
        assert_eq!(
            version_ids(serde_json::from_value(listed).unwrap()),
            expected,
            "{path}"
        );
    }
    assert_eq!(versions(db).await, expected);
}

async fn delete(db: &DB, router: &Router, second: &str, expected: StatusCode) -> Value {
    // Put a valid, empty collection first: a partial delete would lose it.
    let books = db.require_collection("Books").unwrap();
    let request = Request::delete("/api/v0/collections/versions")
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::to_vec(&[books.version_id(), second]).unwrap(),
        ))
        .unwrap();
    send(router, request, expected).await
}

async fn send(router: &Router, request: Request<Body>, expected: StatusCode) -> Value {
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(status, expected, "{}", String::from_utf8_lossy(&bytes));
    serde_json::from_slice(&bytes).unwrap()
}

#[nuclei::test]
#[mantra_macros::req_test("defra.collection_version.delete.http_batch")]
async fn deletes_both_empty_versions() {
    let (db, router) = setup().await;
    let users = db.require_collection("Users").unwrap();
    assert_eq!(versions(&db).await.len(), 2);
    let body = delete(&db, &router, users.version_id(), StatusCode::OK).await;
    assert_eq!(body, json!({}));
    assert_versions(&db, &router, &[]).await;
}

#[nuclei::test]
#[mantra_macros::req_test("defra.collection_version.delete.http_batch")]
async fn missing_version_keeps_the_valid_version() {
    let (db, router) = setup().await;
    let before = versions(&db).await;
    let body = delete(&db, &router, "missing", StatusCode::NOT_FOUND).await;
    assert_eq!(
        body["error"],
        "collection not found. collection version: missing"
    );
    assert_versions(&db, &router, &before).await;
}

#[nuclei::test]
#[mantra_macros::req_test(
    "go.collection.delete.with_documents",
    "defra.collection_version.delete.http_batch"
)]
async fn populated_version_keeps_both_versions_and_the_document() {
    let (db, router) = setup().await;
    let before = versions(&db).await;
    let users = db.require_collection("Users").unwrap();
    let mut doc = Document::new(users.schema().clone());
    doc.set("name", "Alice").unwrap();
    let writer = AutoCommitMutator::new(db.clone());
    let id = writer.create("Users", doc).await.unwrap().doc_id;
    let body = delete(
        &db,
        &router,
        users.version_id(),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert_eq!(
        body["error"],
        "invalid patch: cannot delete a collection that has documents, first delete the documents and then delete the version"
    );
    assert_versions(&db, &router, &before).await;
    let request = Request::post("/api/v0/graphql")
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"query":"{ Users { _docID name } }"}"#))
        .unwrap();
    let result = send(&router, request, StatusCode::OK).await;
    assert!(result.get("errors").is_none(), "{result}");
    assert_eq!(
        result["data"]["Users"],
        json!([{"_docID": id.to_string(), "name": "Alice"}])
    );
    let saved = writer.get_for_update("Users", &id).await.unwrap().unwrap();
    assert_eq!(saved.id(), Some(&id));
    assert_eq!(saved.get("name").unwrap().as_str(), Some("Alice"));
}
