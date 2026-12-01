//! A request stays admitted on the server's edge until the work it started on
//! the worker pool ends. Neither the request timeout nor the edge's task
//! deadline ends its admission first, so a drain of that edge's scope (a
//! node's shutdown) waits for the write before it stops P2P.

use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use defra_http::{Server, ServerConfig};
use edge::{Edge, EdgeConfig, EdgeRuntime};
use query::error::{Result, TransactionError};
use query::executor::{QueryExecutor, QueryRequest, QueryResponse};
use query::TransactionHandle;
use regolith::sync::Notify;
use tower::ServiceExt;

/// A query that starts, waits for `release`, then ends.
#[derive(Default)]
struct Held {
    started: Notify,
    release: Notify,
    ended: AtomicBool,
}

/// An executor whose every query is the one [`Held`] query.
struct HeldExecutor(Arc<Held>);

#[async_trait]
impl QueryExecutor for HeldExecutor {
    fn abandon_txn(&self, _handle: &TransactionHandle) {}

    async fn execute(&self, _request: QueryRequest) -> QueryResponse {
        self.0.started.notify_one();
        self.0.release.notified().await;
        self.0.ended.store(true, Ordering::SeqCst);
        QueryResponse::error("released")
    }

    async fn execute_in_txn(
        &self,
        request: QueryRequest,
        _handle: &TransactionHandle,
    ) -> QueryResponse {
        self.execute(request).await
    }

    async fn begin_txn(
        &self,
        _readonly: bool,
    ) -> std::result::Result<TransactionHandle, TransactionError> {
        Err(TransactionError::execution("no transactions here"))
    }

    async fn commit_txn(
        &self,
        _handle: &TransactionHandle,
    ) -> std::result::Result<(), TransactionError> {
        Err(TransactionError::execution("no transactions here"))
    }

    async fn discard_txn(
        &self,
        _handle: &TransactionHandle,
    ) -> std::result::Result<(), TransactionError> {
        Err(TransactionError::execution("no transactions here"))
    }

    async fn schema(&self) -> Result<String> {
        Ok(String::new())
    }
}

/// Holds a GraphQL write on the pool past `held`, drains the scope of
/// `network` the server runs on, and returns the request's status once the
/// write was released.
fn drain_a_held_write(network: &Edge, config: ServerConfig, held: Duration) -> StatusCode {
    let pool = workers::Pool::start(workers::Config::unplaced(1)).unwrap();
    let scope = network.scope();
    let query = Arc::new(Held::default());
    let router = Server::with_config(
        HeldExecutor(Arc::clone(&query)),
        config,
        scope.edge().clone(),
    )
    .with_pool(Some(pool.clone()))
    .router()
    .unwrap();
    let status = network
        .block_on(async {
            let request = Request::post("/api/v0/graphql")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"query": "mutation { add_User(input: {name: \"a\"}) { _docID } }"}"#,
                ))
                .unwrap();
            let response = nuclei::spawn(router.oneshot(request));
            query.started.notified().await;
            nuclei::time::sleep(held).await;

            let drain = scope.drain(Duration::from_secs(10));
            let mut drain = std::pin::pin!(drain);
            assert!(
                nuclei::time::timeout(Duration::from_millis(300), &mut drain)
                    .await
                    .is_err(),
                "the drain ended while the request's write still ran on the pool"
            );
            query.release.notify_one();
            assert!(drain.await.is_complete(), "the drain timed out");
            assert!(query.ended.load(Ordering::SeqCst));
            response.join().await.unwrap().unwrap().status()
        })
        .unwrap();
    pool.shutdown_blocking().unwrap();
    status
}

#[test]
fn a_timed_out_request_stays_admitted_until_its_pool_work_ends() {
    let config = ServerConfig {
        request_timeout: 1,
        ..ServerConfig::default()
    };
    let status = drain_a_held_write(&edge::testing::edge(), config, Duration::from_millis(1500));
    assert_eq!(status, StatusCode::REQUEST_TIMEOUT);
}

#[test]
fn the_edge_deadline_does_not_end_a_requests_admission() {
    let runtime = EdgeRuntime::start(EdgeConfig {
        threads: NonZeroUsize::new(2),
        deadline: Duration::from_secs(1),
        ..EdgeConfig::default()
    })
    .unwrap();
    let config = ServerConfig {
        request_timeout: 0,
        ..ServerConfig::default()
    };
    let status = drain_a_held_write(runtime.edge(), config, Duration::from_millis(1500));
    assert_eq!(status, StatusCode::OK);
    runtime.shutdown().unwrap();
}

#[test]
fn a_route_added_by_router_transform_stays_admitted_until_it_ends() {
    let edge = edge::testing::edge();
    let scope = edge.scope();
    let started = Arc::new(regolith::sync::Event::new());
    let release = Arc::new(regolith::sync::Event::new());
    let router = Server::with_config(
        HeldExecutor(Arc::new(Held::default())),
        ServerConfig::default(),
        scope.edge().clone(),
    )
    .with_router_transform({
        let started = Arc::clone(&started);
        let release = Arc::clone(&release);
        Arc::new(move |router| {
            let started = Arc::clone(&started);
            let release = Arc::clone(&release);
            router.route(
                "/transformed-write",
                axum::routing::post(move || {
                    let started = Arc::clone(&started);
                    let release = Arc::clone(&release);
                    async move {
                        started.set();
                        release.wait().await;
                        StatusCode::OK
                    }
                }),
            )
        })
    })
    .router()
    .unwrap();
    let drained_early = edge
        .block_on(async {
            let request = Request::post("/transformed-write")
                .body(Body::empty())
                .unwrap();
            let response = nuclei::spawn(router.oneshot(request));
            started.wait().await;
            let drain = scope.drain(Duration::from_secs(3));
            let mut drain = std::pin::pin!(drain);
            let drained_early = nuclei::time::timeout(Duration::from_millis(100), &mut drain)
                .await
                .is_ok();
            release.set();
            assert_eq!(
                response.join().await.unwrap().unwrap().status(),
                StatusCode::OK
            );
            if !drained_early {
                assert!(drain.await.is_complete());
            }
            drained_early
        })
        .unwrap();
    assert!(
        !drained_early,
        "a route added by the transform was not counted"
    );
}

/// A request the stopped edge no longer runs is answered 503 with
/// `indeterminate`, so a client never resends a write that may have
/// committed (`defra.txn.commit_outcome.no_resend`). A GraphQL mutation sent
/// as a GET runs as one sent as a POST does, so it is a write too. A read
/// commits nothing, so its 503 carries no outcome.
#[test]
fn a_request_on_a_stopped_edge_is_answered_indeterminate() {
    let write = || {
        Request::post("/api/v0/graphql")
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"query": "mutation { add_User(input: {}) { _docID } }"}"#,
            ))
            .unwrap()
    };
    let get = |uri: &str| Request::get(uri).body(Body::empty()).unwrap();
    for (label, request, outcome) in [
        ("a write", write(), serde_json::json!("indeterminate")),
        (
            "a GraphQL GET mutation",
            get("/api/v0/graphql?query=mutation%20%7B%20add_User(input%3A%20%7B%7D)%20%7B%20_docID%20%7D%20%7D"),
            serde_json::json!("indeterminate"),
        ),
        (
            "a GraphQL GET selecting a mutation by operationName",
            get("/api/v0/graphql?query=query%20Read%20%7B%20User%20%7B%20name%20%7D%20%7D%20mutation%20Write%20%7B%20add_User(input%3A%20%7B%7D)%20%7B%20_docID%20%7D%20%7D&operationName=Write"),
            serde_json::json!("indeterminate"),
        ),
        (
            "a GraphQL GET query",
            get("/api/v0/graphql?query=%7B%20User%20%7B%20name%20%7D%20%7D"),
            serde_json::Value::Null,
        ),
        ("a read", get("/api/v0/collections"), serde_json::Value::Null),
    ] {
        let edge = edge::testing::edge();
        let scope = edge.scope();
        let router = Server::with_config(
            HeldExecutor(Arc::new(Held::default())),
            ServerConfig::default(),
            scope.edge().clone(),
        )
        .router()
        .unwrap();
        let (status, body) = edge
            .block_on(async {
                assert!(scope.drain(Duration::from_secs(3)).await.is_complete());
                let response = router.oneshot(request).await.unwrap();
                let status = response.status();
                let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap();
                (status, body)
            })
            .unwrap();
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{label}");
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            body.get("outcome").cloned().unwrap_or_default(),
            outcome,
            "{label}"
        );
        assert_eq!(body["error"], "node is shutting down", "{label}");
    }
}
