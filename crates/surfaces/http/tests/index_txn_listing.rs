//! Unscoped `GET /api/v0/collections/indexes` honours `x-defradb-tx`.
//!
//! Go's `ListIndexes` reads the transaction the request carries, so an index
//! created in an explicit transaction is listed inside it and not outside it
//! until it commits (`http/handler_store.go:489-501`).

use std::sync::Arc;

use axum::body::Body;
use axum::http::{header::CONTENT_TYPE, Method, Request, StatusCode};
use db::{DbCollectionProvider, DbTransactionRegistry, LensedAutoCommitFetcher, DB};
use defra_http::index_adapter::IndexAdapter;
use defra_http::{Server, ServerConfig};
use query::QueryRunner;
use serde_json::{json, Value};
use storage::RegolithStore;
use tower::ServiceExt;

async fn router() -> (axum::Router, Arc<DB>) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let database = Arc::new(
        DB::open_from_arc_with_options(store, db::DbOptions::new().with_development(true))
            .await
            .unwrap(),
    );
    database
        .add_collection(
            &defra_core::RequestContext::ambient(),
            "type Book { title: String year: Int }",
        )
        .await
        .unwrap();
    let registry = Arc::new(DbTransactionRegistry::new(Arc::clone(&database)));
    let runner = QueryRunner::with_arc_registry_and_provider(
        LensedAutoCommitFetcher::new(Arc::clone(&database)),
        DbCollectionProvider::new_arc(Arc::clone(&database)),
        Arc::clone(&registry),
    )
    .with_mutator(Arc::new(db::AutoCommitMutator::new(Arc::clone(&database))));
    let router = Server::with_config(runner, ServerConfig::default(), edge::testing::edge())
        .with_index_arc(IndexAdapter::new_arc(Arc::clone(&database)))
        .router()
        .unwrap();
    (router, database)
}

async fn body(response: axum::response::Response) -> Value {
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let text = String::from_utf8_lossy(&bytes);
    assert_eq!(status, StatusCode::OK, "{text}");
    serde_json::from_str(&text).unwrap()
}

#[nuclei::test]
#[mantra_macros::req_test("defra.txn.indexes.list-all")]
async fn an_unscoped_listing_in_a_transaction_sees_its_own_index_until_commit() {
    let (router, _database) = router().await;

    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v0/tx")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let started = body(response).await;
    let tx = started["id"].to_string();

    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v0/collections/Book/indexes")
                .header(CONTENT_TYPE, "application/json")
                .header("x-defradb-tx", &tx)
                .body(Body::from(
                    json!({
                        "Name": "by_year",
                        "Fields": [{"Name": "year", "Descending": true}],
                        "Unique": false,
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let created = body(response).await;
    assert_eq!(created["Name"], "by_year");

    let get = |transaction: Option<String>| {
        let router = router.clone();
        async move {
            let mut request = Request::builder()
                .method(Method::GET)
                .uri("/api/v0/collections/indexes");
            if let Some(tx) = transaction {
                request = request.header("x-defradb-tx", tx);
            }
            let response = router
                .oneshot(request.body(Body::empty()).unwrap())
                .await
                .unwrap();
            body(response).await
        }
    };

    let inside = get(Some(tx.clone())).await;
    assert_eq!(inside["Book"][0]["Description"]["Name"], "by_year");
    assert_eq!(inside["Book"][0]["CollectionName"], "Book");

    let outside = get(None).await;
    assert!(
        outside.get("Book").is_none(),
        "an uncommitted index is invisible outside its transaction: {outside}"
    );

    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v0/tx/{tx}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let committed = get(None).await;
    assert_eq!(committed["Book"][0]["Description"]["Name"], "by_year");
}
