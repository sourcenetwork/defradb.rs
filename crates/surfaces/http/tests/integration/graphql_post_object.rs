use axum::body::{to_bytes, Body};
use axum::http::{header::CONTENT_TYPE, Request, StatusCode};
use axum::response::Response;
use axum::Router;
use defra_http::{MockQueryExecutor, Server};
use serde_json::Value;
use tower::ServiceExt;

async fn post(router: Router, body: &'static str) -> Response {
    let request = Request::post("/api/v0/graphql")
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .unwrap();
    router.oneshot(request).await.unwrap()
}

async fn json(response: Response) -> Value {
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
#[mantra_macros::req_test("defra.http.post_object")]
fn positional_or_duplicate_graphql_fields_are_rejected() {
    edge::testing::edge()
        .block_on(async {
            let executor = MockQueryExecutor::new();
            let router = Server::new(executor.clone(), edge::testing::edge())
                .router()
                .unwrap();
            for body in [
                r#"["{ users { name } }"]"#,
                r#"["query Read { users { name } }", "Read", {}, null]"#,
            ] {
                let response = post(router.clone(), body).await;
                assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{body}");
                let error = json(response).await;
                assert!(error["error"].is_string(), "{body}: {error}");
                assert!(executor.callers().is_empty(), "{body}");
            }

            let response = post(
                router,
                r#"{"query":"{ users { name } }","query":"{ users { age } }"}"#,
            )
            .await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            assert!(json(response).await["error"]
                .as_str()
                .unwrap()
                .contains("duplicate field"));
            assert!(executor.callers().is_empty());
        })
        .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.http.post_object")]
fn named_graphql_fields_can_contain_lists() {
    edge::testing::edge()
        .block_on(async {
            let executor = MockQueryExecutor::new();
            let router = Server::new(executor.clone(), edge::testing::edge())
                .router()
                .unwrap();
            let response = post(
                router,
                r#"{
                    "query": "query Read($names: [String!]) { users(filter: {name: {_in: $names}}) { name } }",
                    "operationName": "Read",
                    "variables": {"names": ["Alice", "Bob"]}
                }"#,
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(executor.callers().len(), 1);
            assert_eq!(json(response).await["data"]["users"][0]["name"], "Alice");
        })
        .unwrap();
}
