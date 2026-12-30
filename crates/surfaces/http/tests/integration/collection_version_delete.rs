//! Version IDs travel together through DELETE and the real management adapter.

use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::http::{header::CONTENT_TYPE, Request, StatusCode};
use db::{AutoCommitMutator, DbCollectionProvider, LensedAutoCommitFetcher, DB};
use defra_core::RequestContext;
use defra_http::collection_mgmt_adapter::CollectionManagementAdapter;
use defra_http::router::AppStateBuilder;
use document::Document;
use query::{DocMutator, QueryRunner};
use serde_json::{json, Value};
use storage::RegolithStore;
use tower::ServiceExt;

async fn setup() -> Arc<DB> {
    let db = Arc::new(DB::open(RegolithStore::in_memory().unwrap()).await.unwrap());
    db.add_collection(
        &RequestContext::ambient(),
        "type Books { title: String } type Users { name: String }",
    )
    .await
    .unwrap();
    db
}

async fn versions(db: &DB) -> Vec<String> {
    let mut ids: Vec<_> = db
        .get_all_collection_versions()
        .await
        .unwrap()
        .into_iter()
        .map(|version| version.version_id)
        .collect();
    ids.sort_unstable();
    ids
}

async fn delete(db: &Arc<DB>, second: &str, expected: StatusCode) -> Value {
    let runner = QueryRunner::with_provider(
        LensedAutoCommitFetcher::new(db.clone()),
        DbCollectionProvider::new_arc(db.clone()),
    );
    let state = AppStateBuilder::new(Arc::new(runner), edge::testing::edge())
        .with_collection_mgmt(CollectionManagementAdapter::new_arc(db.clone()))
        .build();
    // Put a valid, empty collection first: a partial delete would lose it.
    let books = db.require_collection("Books").unwrap();
    let request = Request::delete("/api/v0/collections/versions")
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::to_vec(&[books.version_id(), second]).unwrap(),
        ))
        .unwrap();
    let response = defra_http::create_router_with_state(state)
        .oneshot(request)
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(status, expected, "{}", String::from_utf8_lossy(&bytes));
    serde_json::from_slice(&bytes).unwrap()
}

#[nuclei::test]
async fn deletes_both_empty_versions() {
    let db = setup().await;
    let users = db.require_collection("Users").unwrap();
    assert_eq!(versions(&db).await.len(), 2);
    let body = delete(&db, users.version_id(), StatusCode::OK).await;
    assert_eq!(body, json!({}));
    assert!(versions(&db).await.is_empty());
}

#[nuclei::test]
async fn missing_version_keeps_the_valid_version() {
    let db = setup().await;
    let before = versions(&db).await;
    let body = delete(&db, "missing", StatusCode::NOT_FOUND).await;
    assert_eq!(
        body["error"],
        "collection not found. collection version: missing"
    );
    assert_eq!(versions(&db).await, before);
}

#[nuclei::test]
#[mantra_macros::req_test("go.collection.delete.with_documents")]
async fn populated_version_keeps_both_versions_and_the_document() {
    let db = setup().await;
    let before = versions(&db).await;
    let users = db.require_collection("Users").unwrap();
    let mut doc = Document::new(users.schema().clone());
    doc.set("name", "Alice").unwrap();
    let writer = AutoCommitMutator::new(db.clone());
    let id = writer.create("Users", doc).await.unwrap().doc_id;
    let body = delete(&db, users.version_id(), StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("cannot delete a collection that has documents"),
        "{body}"
    );
    assert_eq!(versions(&db).await, before);
    let saved = writer.get_for_update("Users", &id).await.unwrap().unwrap();
    assert_eq!(saved.id(), Some(&id));
    assert_eq!(saved.get("name").unwrap().as_str(), Some("Alice"));
}
