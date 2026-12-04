//! Checking a request's variable positions reads the collections from the
//! request's provider. A provider failure there is the backend's error, not a
//! bad request, and a provider that never answers is bounded by the query
//! deadline.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use schema::CollectionVersion;

use crate::error::{QueryError, Result};
use crate::executor::{QueryExecutor, QueryRequest, QueryResponse};
use crate::fetcher::{CollectionProvider, DocFetcher};
use crate::prepared::PreparedInputMemo;
use crate::runner::turn::Turned;
use crate::runner::QueryRunner;
use crate::test_utils::MockFetcher;
use crate::txn::{SharedTurn, TransactionContext};

const QUERY: &str = "query($n: Int) { Users(limit: $n) { name } }";

/// Fails every collection listing.
struct FailingProvider;

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl CollectionProvider for FailingProvider {
    async fn get_collection(&self, _name: &str) -> Result<Option<Arc<CollectionVersion>>> {
        Ok(None)
    }

    async fn list_collections(&self) -> Result<Vec<String>> {
        Err(QueryError::Internal("collections unavailable".into()))
    }
}

/// Never answers a collection listing.
struct StalledProvider;

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl CollectionProvider for StalledProvider {
    async fn get_collection(&self, _name: &str) -> Result<Option<Arc<CollectionVersion>>> {
        Ok(None)
    }

    async fn list_collections(&self) -> Result<Vec<String>> {
        std::future::pending().await
    }
}

/// A transaction whose collections come from [`FailingProvider`].
struct FailingTxn;

impl TransactionContext for FailingTxn {
    fn id(&self) -> &str {
        "failing"
    }

    fn is_readonly(&self) -> bool {
        false
    }

    fn doc_fetcher(&self) -> Arc<dyn DocFetcher> {
        Arc::new(MockFetcher::new())
    }

    fn collection_provider(&self) -> Option<Arc<dyn CollectionProvider>> {
        Some(Arc::new(FailingProvider))
    }
}

fn request() -> QueryRequest {
    QueryRequest::new(QUERY).with_variables(serde_json::json!({ "n": 1 }))
}

fn backend_error(response: &QueryResponse) {
    let [error] = response.errors.as_slice() else {
        panic!("expected one error, got {:?}", response.errors);
    };
    assert!(
        error.message.contains("collections unavailable"),
        "{error:?}"
    );
    assert!(!error.is_invalid_request(), "{error:?}");
}

#[test]
fn a_provider_failure_is_not_an_invalid_request() {
    workers::block_on(async {
        let runner = QueryRunner::with_provider(MockFetcher::new(), Arc::new(FailingProvider));
        backend_error(&runner.execute(request()).await);
    })
    .unwrap()
}

#[test]
fn a_provider_failure_in_a_transaction_is_not_an_invalid_request() {
    workers::block_on(async {
        let runner = QueryRunner::new(MockFetcher::new(), Vec::new());
        let mut turn = SharedTurn(Arc::new(FailingTxn));
        match runner
            .run_turn_with_delegation(
                &mut turn,
                request(),
                PreparedInputMemo::default(),
                None,
                None,
                None,
            )
            .await
        {
            Turned::Done(response) => backend_error(&response),
            Turned::NeedsInput(..) => panic!("a query needs no input"),
        }
    })
    .unwrap()
}

#[test]
fn a_stalled_provider_ends_at_the_query_deadline() {
    workers::block_on(async {
        let runner = QueryRunner::with_provider(MockFetcher::new(), Arc::new(StalledProvider))
            .with_query_timeout(1);
        let response =
            workers::timeout_on(None, Duration::from_secs(10), runner.execute(request()))
                .await
                .expect("the query deadline ends the request");
        let [error] = response.errors.as_slice() else {
            panic!("expected one error, got {:?}", response.errors);
        };
        assert!(
            error
                .message
                .contains("query execution timed out after 1 second;"),
            "{error:?}"
        );
    })
    .unwrap()
}
