use super::*;
use crate::identity_extractor::ExtractIdentity;
use crate::mock::{
    FailingMockExecutor, MockCollectionManagementOperations, MockQueryExecutor, MockRestOperations,
};
use crate::router::AppStateBuilder;
use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use query::executor::QueryExecutor;
use query::rest::RestOperations;
use serde_json::json;
use std::sync::Arc;
use tower::ServiceExt;

fn create_state() -> AppState {
    AppStateBuilder::new(
        Arc::new(MockQueryExecutor::new()) as Arc<dyn QueryExecutor>,
        edge::testing::edge(),
    )
    .with_rest(Arc::new(MockRestOperations::new()) as Arc<dyn RestOperations>)
    .with_collection_mgmt(Arc::new(MockCollectionManagementOperations::new()))
    .build()
}

fn create_failing_state() -> AppState {
    AppStateBuilder::new(
        Arc::new(FailingMockExecutor::with_schema_error("test error")) as Arc<dyn QueryExecutor>,
        edge::testing::edge(),
    )
    .build()
}

#[nuclei::test]
async fn test_list_collections() {
    let state = create_state();
    let identity = ExtractIdentity::anonymous();
    let result = list_collections(
        State(state),
        identity,
        HeaderMap::new(),
        CollectionSelectorQuery::default(),
    )
    .await;
    assert!(result.is_ok());
    let response = result.unwrap();
    // The listing reads the stored versions, which is what the collection
    // management mock serves.
    assert!(response
        .iter()
        .any(|version| version.name == "MockCollection"));
}

#[nuclei::test]
async fn test_list_collections_error() {
    let state = create_failing_state();
    let identity = ExtractIdentity::anonymous();
    let result = list_collections(
        State(state),
        identity,
        HeaderMap::new(),
        CollectionSelectorQuery::default(),
    )
    .await;
    assert!(result.is_err());
}

async fn delete_by_query(
    query: &str,
) -> (
    axum::response::Response,
    Arc<MockCollectionManagementOperations>,
) {
    let service = Arc::new(MockCollectionManagementOperations::new());
    let state = AppStateBuilder::new(Arc::new(MockQueryExecutor::new()), edge::testing::edge())
        .with_collection_mgmt(service.clone())
        .build();
    let response = crate::router::create_router_with_state(state)
        .oneshot(
            Request::delete(format!("/api/v0/collections{query}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    (response, service)
}

fn router_with_rest() -> axum::Router {
    let state = AppStateBuilder::new(
        Arc::new(MockQueryExecutor::new()) as Arc<dyn QueryExecutor>,
        edge::testing::edge(),
    )
    .with_rest(Arc::new(MockRestOperations::new()) as Arc<dyn RestOperations>)
    .build();
    crate::router::create_router_with_state(state)
}

fn router_with_executor(executor: Arc<MockQueryExecutor>) -> axum::Router {
    let state =
        AppStateBuilder::new(executor as Arc<dyn QueryExecutor>, edge::testing::edge()).build();
    crate::router::create_router_with_state(state)
}

/// The status of `DELETE /collections/Users/truncate` with `body`.
fn truncate_users(router: axum::Router, body: &'static str) -> StatusCode {
    let request = Request::builder()
        .method(Method::DELETE)
        .uri("/api/v0/collections/Users/truncate")
        .header("content-type", "application/json")
        .body(Body::from(body))
        .unwrap();
    edge::testing::edge()
        .block_on(router.oneshot(request))
        .unwrap()
        .unwrap()
        .status()
}

#[test]
fn truncate_collection_hands_the_core_whatever_filter_it_gets() {
    let executor = Arc::new(MockQueryExecutor::new());
    let router = router_with_executor(executor.clone());

    for body in [
        r#"{"filter":{"name":{"_eq":"Alice"}}}"#,
        r#"{"filter":4}"#,
        "",
    ] {
        assert_eq!(truncate_users(router.clone(), body), StatusCode::OK);
    }

    assert_eq!(
        executor.truncated_collections(),
        vec![
            (
                "Users".to_owned(),
                Some(json!({"name": {"_eq": "Alice"}}).into())
            ),
            ("Users".to_owned(), Some(json!(4).into())),
            ("Users".to_owned(), None),
        ]
    );
}

#[test]
fn truncate_collection_rejects_a_body_without_a_filter() {
    for body in ["{}", r#"{"filter":null}"#, "not json"] {
        let executor = Arc::new(MockQueryExecutor::new());

        let status = truncate_users(router_with_executor(executor.clone()), body);

        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(executor.truncated_collections().is_empty());
    }
}

#[nuclei::test]
async fn collection_doc_ids_returns_paginated_metadata() {
    let router = router_with_rest();
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v0/collections/Users?limit=1&offset=0")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);

    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        value,
        json!({
            "doc_ids": ["bae-123"],
            "total": 2,
            "has_more": true,
            "offset": 0,
            "limit": 1
        })
    );
}

#[nuclei::test]
async fn collection_doc_ids_uses_default_limit() {
    let router = router_with_rest();
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v0/collections/Users")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);

    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["doc_ids"], json!(["bae-123", "bae-456"]));
    assert_eq!(value["total"], json!(2));
    assert_eq!(value["has_more"], json!(false));
    assert_eq!(value["offset"], json!(0));
    assert_eq!(value["limit"], json!(100));
}

#[nuclei::test]
async fn collection_doc_ids_rejects_limit_above_max() {
    let router = router_with_rest();
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v0/collections/Users?limit=1001")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[nuclei::test]
#[mantra_macros::req_test("defra.collection.delete.first_selector")]
async fn delete_collections_uses_each_first_query_value() {
    for (query, names, active_only) in [
        ("?name=Users", vec!["Users"], false),
        (
            "?name=Users,Books&active-only=true",
            vec!["Users", "Books"],
            true,
        ),
        (
            "?name=Users,Books&active-only=false",
            vec!["Users", "Books"],
            false,
        ),
        ("?name=Users&name=Books", vec!["Users"], false),
        ("?name=Books&name=Users", vec!["Books"], false),
        (
            "?name=Users&active-only=true&active-only=false",
            vec!["Users"],
            true,
        ),
        (
            "?active-only=false&name=Books&active-only=true",
            vec!["Books"],
            false,
        ),
        (
            "?name=Users%2CBooks&active-only=true&name=Other&active-only=bad",
            vec!["Users", "Books"],
            true,
        ),
    ] {
        let (response, service) = delete_by_query(query).await;
        assert_eq!(response.status(), StatusCode::OK, "{query}");
        let calls = service.deleted_batches();
        let [(batch, scope)] = calls.as_slice() else {
            panic!("{query}: {calls:?}")
        };
        assert_eq!(batch, &names, "{query}");
        assert_eq!(*scope, active_only, "{query}");
    }
}

#[nuclei::test]
#[mantra_macros::req_test("defra.collection.delete.first_selector")]
async fn invalid_delete_selectors_never_reach_collection_management() {
    for (query, reason) in [
        ("", "missing required 'name' query parameter"),
        (
            "?name=Users&active-only=not-a-bool",
            "'active-only' must be true or false, got 'not-a-bool'",
        ),
        (
            "?name=Users&active-only=bad&active-only=true",
            "'active-only' must be true or false, got 'bad'",
        ),
    ] {
        let (response, service) = delete_by_query(query).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{query}");
        let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["error"],
            reason,
            "{query}"
        );
        assert!(service.deleted_batches().is_empty(), "{query}");
        assert!(service.dropped_collections().is_empty(), "{query}");
    }
}
