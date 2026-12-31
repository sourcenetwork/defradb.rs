//! The server's `max_concurrent_requests` gate: with every permit held, the
//! next request waits, unanswered, and only a freed permit lets it through.
//!
//! The router is the one the node serves (`Server::router`), not a test
//! router, so removing the gate from `server.rs` fails this test: the third
//! request is answered inside [`WAIT`] instead of waiting for a permit.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use defra_http::{Server, ServerConfig};
use query::error::{Result, TransactionError};
use query::executor::{QueryExecutor, QueryRequest, QueryResponse};
use query::TransactionHandle;
use regolith::sync::{Event, Latch};
use tower::ServiceExt;

/// How long a request the gate admits may take to answer.
const LIMIT: Duration = Duration::from_secs(10);

/// How long a request the gate holds is given to answer wrongly. A local
/// in-process request that is admitted answers in microseconds, so a gate
/// that is gone is caught well inside this.
const WAIT: Duration = Duration::from_millis(100);

/// How many requests the gate holds in the handler.
const HELD: usize = 2;

/// Each of the first [`HELD`] queries stays in its handler until the test
/// releases it, in arrival order.
struct Held {
    entered: Latch,
    releases: Vec<Arc<Event>>,
    arrivals: AtomicUsize,
}

impl Held {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            entered: Latch::new(HELD),
            releases: (0..HELD).map(|_| Arc::new(Event::new())).collect(),
            arrivals: AtomicUsize::new(0),
        })
    }
}

struct HeldExecutor(Arc<Held>);

#[async_trait]
impl QueryExecutor for HeldExecutor {
    fn abandon_txn(&self, _: &defra_core::RequestContext, _handle: &TransactionHandle) {}

    async fn execute(&self, _request: QueryRequest) -> QueryResponse {
        let arrival = self.0.arrivals.fetch_add(1, Ordering::SeqCst);
        if let Some(release) = self.0.releases.get(arrival) {
            self.0.entered.count_down();
            release.wait().await;
        }
        QueryResponse::success(serde_json::json!({}))
    }

    async fn execute_in_txn(
        &self,
        request: QueryRequest,
        _handle: &TransactionHandle,
    ) -> QueryResponse {
        self.execute(request).await
    }

    async fn begin_txn(&self, _readonly: bool) -> Result<TransactionHandle> {
        Err(TransactionError::execution("no transactions here").into())
    }

    async fn commit_txn(&self, _handle: &TransactionHandle) -> Result<()> {
        Err(TransactionError::execution("no transactions here").into())
    }

    async fn discard_txn(&self, _handle: &TransactionHandle) -> Result<()> {
        Err(TransactionError::execution("no transactions here").into())
    }

    async fn schema(&self) -> Result<String> {
        Ok(String::new())
    }
}

fn query() -> Request<Body> {
    Request::post("/api/v0/graphql")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"query":"{__typename}"}"#))
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.http.max_concurrent_requests")]
fn the_next_request_waits_until_a_permit_frees() {
    edge::testing::edge()
        .block_on(async {
            let held = Held::new();
            let router = Server::with_config(
                HeldExecutor(Arc::clone(&held)),
                ServerConfig {
                    max_concurrent_requests: HELD,
                    request_timeout: 0,
                    ..ServerConfig::default()
                },
                edge::testing::edge(),
            )
            .router()
            .expect("router builds");

            let first = edge::testing::edge().spawn(router.clone().oneshot(query()));
            let second = edge::testing::edge().spawn(router.clone().oneshot(query()));
            nuclei::time::timeout(LIMIT, held.entered.wait())
                .await
                .expect("both requests reach their handler, holding every permit");

            let mut third = std::pin::pin!(router.clone().oneshot(query()));
            assert!(
                futures::poll!(third.as_mut()).is_pending(),
                "the third request is queued on the gate, not answered"
            );
            assert!(
                nuclei::time::timeout(WAIT, third.as_mut()).await.is_err(),
                "the third request was answered while every permit was held"
            );

            held.releases[0].set();
            let third = nuclei::time::timeout(LIMIT, third)
                .await
                .expect("a freed permit admits the waiting request")
                .unwrap();
            assert_eq!(third.status(), StatusCode::OK);

            held.releases[1].set();
            for (name, task) in [("first", first), ("second", second)] {
                let response = nuclei::time::timeout(LIMIT, task)
                    .await
                    .unwrap_or_else(|_| panic!("the {name} request never ends"))
                    .unwrap()
                    .unwrap();
                assert_eq!(response.status(), StatusCode::OK, "{name}");
            }
        })
        .unwrap();
}
