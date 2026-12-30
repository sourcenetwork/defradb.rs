use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::http::{header::CONTENT_TYPE, Request, StatusCode};
use serde_json::Value;
use tower::ServiceExt;

use crate::common::{router_with, MockClient};

#[test]
#[mantra_macros::req_test("defra.http.block_query_params")]
fn missing_verification_parameters_return_json() {
    edge::testing::edge()
        .block_on(async {
            let client = Arc::new(MockClient::new());
            let router = router_with(client.clone());
            for path in [
                "/api/v0/block/verify-signature?public-key=test-key",
                "/api/v0/block/verify-signature?cid=bafy-test",
                "/api/v0/block/verify-signature",
            ] {
                let response = router
                    .clone()
                    .oneshot(Request::get(path).body(Body::empty()).unwrap())
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path}");
                assert_eq!(
                    response.headers()[CONTENT_TYPE],
                    "application/json",
                    "{path}"
                );
                let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
                let json: Value = serde_json::from_slice(&body).unwrap();
                assert!(
                    json["error"].as_str().is_some_and(|s| !s.trim().is_empty()),
                    "{path}: {json}"
                );
                assert!(
                    client.calls_to("verify_block_signature").is_empty(),
                    "{path}"
                );
            }
        })
        .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.http.block_query_params")]
fn required_parameters_reach_the_block_client() {
    edge::testing::edge()
        .block_on(async {
            let client = Arc::new(MockClient::new());
            let request =
                Request::get("/api/v0/block/verify-signature?cid=bafy-test&public-key=test-key")
                    .body(Body::empty())
                    .unwrap();
            let response = router_with(client.clone()).oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let calls = client.calls_to("verify_block_signature");
            assert_eq!(calls.len(), 1);
            assert_eq!(
                calls[0].arguments,
                [Some("bafy-test".to_owned()), Some("test-key".to_owned())]
            );
        })
        .unwrap();
}
