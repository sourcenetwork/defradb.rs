use super::*;
use crate::identity_extractor::ExtractIdentity;
use crate::mock::{FailingMockExecutor, MockClient, MockQueryExecutor, MockRestOperations};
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
    // The executor's mock serves the stored versions.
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

fn router_with_collection_mgmt() -> axum::Router {
    router_with_collection_mgmt_client(Arc::new(MockClient::new()))
}

fn router_with_collection_mgmt_client(client: Arc<MockClient>) -> axum::Router {
    let state = AppStateBuilder::new(
        Arc::new(MockQueryExecutor::new()) as Arc<dyn QueryExecutor>,
        edge::testing::edge(),
    )
    .with_client(client)
    .with_collection_management(true)
    .build();
    crate::router::create_router_with_state(state)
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
async fn delete_collections_by_query_returns_ok_for_single_name() {
    let client = Arc::new(MockClient::new());
    let router = router_with_collection_mgmt_client(client.clone());
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri("/api/v0/collections?name=Users")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        client.calls_to("delete_collections")[0].arguments,
        vec![Some("Users".to_owned()), Some("false".to_owned())]
    );
}

#[nuclei::test]
async fn delete_collections_by_query_returns_ok_for_csv_names() {
    let client = Arc::new(MockClient::new());
    let router = router_with_collection_mgmt_client(client.clone());
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri("/api/v0/collections?name=Users,Books&active-only=true")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        client.calls_to("delete_collections")[0].arguments,
        vec![
            Some("Users".to_owned()),
            Some("Books".to_owned()),
            Some("true".to_owned())
        ]
    );
}

#[nuclei::test]
async fn delete_collections_by_query_rejects_missing_name_param() {
    let router = router_with_collection_mgmt();
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri("/api/v0/collections")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[nuclei::test]
async fn delete_collections_by_query_rejects_invalid_active_only() {
    let router = router_with_collection_mgmt();
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri("/api/v0/collections?name=Users&active-only=not-a-bool")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

/// The status and message `request` is refused with, read from the router.
fn refusal(router: axum::Router, request: Request<Body>) -> (StatusCode, String) {
    let response = edge::testing::edge()
        .block_on(router.oneshot(request))
        .unwrap()
        .unwrap();
    let status = response.status();
    let body = edge::testing::edge()
        .block_on(to_bytes(response.into_body(), usize::MAX))
        .unwrap()
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
    (status, body["error"].as_str().unwrap().to_owned())
}

fn naming_an_invalid_transaction(method: Method, uri: &str, body: &'static str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .header("x-defradb-tx", "invalid")
        .body(Body::from(body))
        .unwrap()
}

#[test]
fn a_truncate_or_purge_wrong_in_itself_is_refused_before_its_transaction_is_read() {
    let executor = Arc::new(MockQueryExecutor::new());
    let router = router_with_executor(executor.clone());

    let truncate = naming_an_invalid_transaction(
        Method::DELETE,
        "/api/v0/collections/Users/truncate",
        r#"{"filter":null}"#,
    );
    assert_eq!(
        refusal(router.clone(), truncate),
        (StatusCode::BAD_REQUEST, "filter is required".to_owned())
    );

    let purge = naming_an_invalid_transaction(
        Method::DELETE,
        "/api/v0/collections/Users/documents/purge",
        r#"{"docIDs":["not a document"]}"#,
    );
    let (status, message) = refusal(router.clone(), purge);
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message, "malformed document ID");

    let valid = naming_an_invalid_transaction(
        Method::DELETE,
        "/api/v0/collections/Users/truncate",
        r#"{"filter":{"name":{"_eq":"Alice"}}}"#,
    );
    assert_eq!(
        refusal(router, valid),
        (StatusCode::BAD_REQUEST, "invalid transaction id".to_owned())
    );
    assert!(executor.truncated_collections().is_empty());
}

#[test]
fn a_deletion_that_names_no_collection_is_refused_whether_or_not_collections_are_managed() {
    let unmanaged = AppStateBuilder::new(
        Arc::new(MockQueryExecutor::new()) as Arc<dyn QueryExecutor>,
        edge::testing::edge(),
    )
    .with_client(Arc::new(MockClient::new()))
    .with_collection_management(false)
    .build();
    let unmanaged = crate::router::create_router_with_state(unmanaged);

    for router in [router_with_collection_mgmt(), unmanaged] {
        let request = Request::builder()
            .method(Method::DELETE)
            .uri("/api/v0/collections?name=,")
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            refusal(router, request),
            (
                StatusCode::BAD_REQUEST,
                "'name' query parameter must contain at least one non-empty name".to_owned()
            )
        );
    }
}
