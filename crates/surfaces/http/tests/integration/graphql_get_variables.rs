use std::sync::Arc;

use axum::{
    body::{to_bytes, Body},
    http::{Request, StatusCode},
    Router,
};
use defra_http::router::AppStateBuilder;
use query::error::TransactionError;
use query::executor::{QueryExecutor, QueryRequest, QueryResponse};
use query::TransactionHandle;
use regolith::sync::SegQueue;
use serde_json::{json, Value};
use tower::ServiceExt;

#[derive(Default)]
struct Recording(SegQueue<Option<Value>>);

#[async_trait::async_trait]
impl QueryExecutor for Recording {
    async fn execute(&self, request: QueryRequest) -> QueryResponse {
        self.0.push(request.variables);
        QueryResponse::success(json!({"users": [{"name": "Alice"}]}))
    }

    async fn execute_in_txn(
        &self,
        request: QueryRequest,
        _handle: &TransactionHandle,
    ) -> QueryResponse {
        self.execute(request).await
    }

    async fn begin_txn(&self, _readonly: bool) -> query::Result<TransactionHandle> {
        Err(TransactionError::not_supported("test executor").into())
    }

    async fn commit_txn(&self, _handle: &TransactionHandle) -> query::Result<()> {
        Err(TransactionError::not_supported("test executor").into())
    }

    async fn discard_txn(&self, _handle: &TransactionHandle) -> query::Result<()> {
        Err(TransactionError::not_supported("test executor").into())
    }

    fn abandon_txn(&self, _handle: &TransactionHandle) {}

    async fn schema(&self) -> query::Result<String> {
        Ok("type Query { users(limit: Int): [User] } type User { name: String }".into())
    }
}

fn fixture() -> (Router, Arc<Recording>) {
    let executor = Arc::new(Recording::default());
    let state = AppStateBuilder::new(executor.clone(), edge::testing::edge()).build();
    (defra_http::create_router_with_state(state), executor)
}

async fn get(router: &Router, suffix: &str) -> Value {
    let uri =
        format!("/api/v0/graphql?query=query($n:Int=1)%7Busers(limit:$n)%7Bname%7D%7D{suffix}");
    let response = router
        .clone()
        .oneshot(Request::get(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    serde_json::from_slice(&body).unwrap()
}

#[test]
#[mantra_macros::req_test("defra.http.get_variables")]
fn empty_variables_mean_no_bindings() {
    edge::testing::edge()
        .block_on(async {
            let (router, executor) = fixture();
            for (suffix, bindings) in [
                ("", None),
                ("&variables=", None),
                ("&variables=%7B%22n%22%3A2%7D", Some(json!({"n": 2}))),
            ] {
                assert_eq!(
                    get(&router, suffix).await,
                    json!({"data": {"users": [{"name": "Alice"}]}}),
                    "{suffix}"
                );
                assert_eq!(executor.0.pop(), Some(bindings), "{suffix}");
                assert!(executor.0.is_empty());
            }
        })
        .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.http.get_variables")]
fn malformed_nonempty_variables_do_not_execute() {
    edge::testing::edge()
        .block_on(async {
            let (router, executor) = fixture();
            for (suffix, reason) in [
                (
                    "&variables=%20",
                    "EOF while parsing a value at line 1 column 1",
                ),
                ("&variables=!", "expected value at line 1 column 1"),
            ] {
                let message = format!("invalid JSON in 'variables' parameter: {reason}");
                assert_eq!(
                    get(&router, suffix).await,
                    json!(QueryResponse::error(message))
                );
                assert!(executor.0.is_empty(), "{suffix}");
            }
        })
        .unwrap();
}
