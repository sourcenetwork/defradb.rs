use std::sync::Arc;

use axum::{
    body::{to_bytes, Body},
    http::{header::CONTENT_TYPE, Request, StatusCode},
    response::Response,
};
use defra_http::{create_router_with_state, router::AppStateBuilder, MockQueryExecutor};
use tower::ServiceExt;

async fn post(content_type: &str) -> (Response, usize) {
    let executor = Arc::new(MockQueryExecutor::new());
    let state = AppStateBuilder::new(executor.clone(), edge::testing::edge()).build();
    let request = Request::post("/api/v0/graphql")
        .header(CONTENT_TYPE, content_type)
        .body(Body::from(r#"{"query":"{ users { _docID name age } }"}"#))
        .unwrap();
    let response = create_router_with_state(state)
        .oneshot(request)
        .await
        .unwrap();
    (response, executor.callers().len())
}

#[test]
#[mantra_macros::req_test("defra.http.json_media_space")]
fn json_parameters_accept_separator_whitespace() {
    edge::testing::edge()
        .block_on(async {
            async fn read(content_type: &str) -> serde_json::Value {
                let (response, calls) = post(content_type).await;
                assert_eq!(response.status(), StatusCode::OK, "{content_type:?}");
                assert_eq!(calls, 1, "{content_type:?}");
                let bytes = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
                serde_json::from_slice(&bytes).unwrap()
            }

            let expected = read("application/json; charset=utf-8").await;
            assert!(expected["data"]["users"].is_array(), "{expected}");
            assert_eq!(read("application/json ; charset=utf-8").await, expected);
            assert_eq!(read("application/json\t; charset=utf-8").await, expected);
        })
        .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.http.json_media_space")]
fn other_media_and_broken_subtypes_do_not_execute() {
    edge::testing::edge()
        .block_on(async {
            for content_type in ["text/plain", "application/j son"] {
                let (response, calls) = post(content_type).await;
                assert_eq!(
                    response.status(),
                    StatusCode::UNSUPPORTED_MEDIA_TYPE,
                    "{content_type}"
                );
                assert_eq!(calls, 0, "{content_type}");
            }
        })
        .unwrap();
}
