//! The statuses a refused built-in type name answers with, through the
//! collection patch and set-active routes.

use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::http::{header::CONTENT_TYPE, Request, StatusCode};
use axum::Router;
use db::{DbCollectionProvider, DbTransactionRegistry, LensedAutoCommitFetcher, DB};
use defra_core::RequestContext;
use defra_http::collection_mgmt_adapter::CollectionManagementAdapter;
use defra_http::router::AppStateBuilder;
use query::QueryRunner;
use serde_json::{json, Value};
use storage::RegolithStore;
use tower::ServiceExt;

/// A node whose `Users` collection is a placeholder, so a patch may rename it.
async fn setup() -> (Arc<DB>, Router) {
    let db = Arc::new(DB::open(RegolithStore::in_memory().unwrap()).await.unwrap());
    db.add_collection(&RequestContext::ambient(), "type Users { name: String }")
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
    let router = defra_http::create_router_with_state(state);
    let placeholder = json!([{ "op": "replace", "path": "/Users/IsPlaceholder", "value": true }]);
    let (status, body) = patch(&router, placeholder).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    (db, router)
}

async fn send(router: &Router, request: Request<Body>) -> (StatusCode, String) {
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

async fn patch(router: &Router, operations: Value) -> (StatusCode, String) {
    let request = Request::patch("/api/v0/collections")
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(json!({ "Patch": operations }).to_string()))
        .unwrap();
    send(router, request).await
}

fn refusal(body: &str) -> Value {
    serde_json::from_str::<Value>(body).unwrap()["error"].clone()
}

#[nuclei::test]
#[mantra_macros::req_test("defra.collection_version.define.builtin_type_names")]
async fn a_refused_patch_is_unprocessable() {
    let (db, router) = setup().await;
    let before = db.get_all_collection_versions().await.unwrap();
    let (status, body) = patch(
        &router,
        json!([
            { "op": "replace", "path": "/Users/Name", "value": "Commit" },
            { "op": "replace", "path": "/Users/IsPlaceholder", "value": false },
        ]),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(
        refusal(&body),
        "invalid patch: schema type already exists. Name: Commit"
    );
    assert_eq!(db.get_all_collection_versions().await.unwrap(), before);
}

#[nuclei::test]
#[mantra_macros::req_test("defra.collection_version.define.builtin_type_names")]
async fn a_refused_activation_is_a_bad_request() {
    let (db, router) = setup().await;
    // An inactive version may define any name: nothing serves it yet.
    let (status, body) = patch(
        &router,
        json!([
            { "op": "replace", "path": "/Users/Name", "value": "String" },
            { "op": "replace", "path": "/Users/IsPlaceholder", "value": false },
            { "op": "replace", "path": "/Users/IsActive", "value": false },
        ]),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let before = db.get_all_collection_versions().await.unwrap();
    let inactive = before.iter().find(|v| v.name == "String").unwrap();
    assert!(!inactive.is_active);

    let request = Request::post("/api/v0/collections/default")
        .body(Body::from(inactive.version_id.clone()))
        .unwrap();
    let (status, body) = send(&router, request).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(refusal(&body), "schema type already exists. Name: String");
    assert_eq!(db.get_all_collection_versions().await.unwrap(), before);
}
