//! A refused or ended SSE subscription leaves no subscriber on the event bus,
//! and an unsupported root is refused before access is decided.
//!
//! The real router and SSE handler run over a real query runner, so the open
//! query's own refusals (a missing collection, a filter naming an unknown
//! field) happen as they do on a node.

use std::sync::Arc;
use std::time::Duration;

use acp::nac::NodePermission;
use async_trait::async_trait;
use axum::{body::Body, http::Request, response::Response};
use defra_core::RequestContext;
use defra_http::router::AppStateBuilder;
use document::Document;
use events::ChannelBus;
use query::doc_stream::{DocStream, VecStream};
use query::error::TransactionError;
use query::fetcher::{DocFetcher, FetchByIdsResult};
use query::txn::TransactionRegistry;
use query::{QueryLimits, QueryRunner, TransactionHandle};
use serde_json::json;
use tower::ServiceExt;

/// A registry that grants every collection, and the node's permissions only
/// when `node` is set: with it unset, a caller allowed to read collections but
/// not the node's.
struct Registry {
    node: bool,
}

#[async_trait]
impl TransactionRegistry for Registry {
    fn abandon(&self, _handle: &TransactionHandle) {}

    async fn begin(&self, _readonly: bool) -> query::Result<TransactionHandle> {
        Err(TransactionError::not_supported("transactions are not supported").into())
    }

    async fn commit(&self, _handle: &TransactionHandle) -> query::Result<()> {
        Err(TransactionError::not_supported("transactions are not supported").into())
    }

    async fn discard(&self, _handle: &TransactionHandle) -> query::Result<()> {
        Err(TransactionError::not_supported("transactions are not supported").into())
    }

    async fn check_node_access_as(
        &self,
        _context: &RequestContext,
        permission: NodePermission,
    ) -> query::Result<()> {
        if self.node {
            return Ok(());
        }
        Err(TransactionError::operation(format!(
            "not authorized to perform operation. Permission: {}",
            permission.as_str()
        ))
        .into())
    }

    async fn check_collection_access_as(
        &self,
        _context: &RequestContext,
        _collection_id: &str,
        _permission: NodePermission,
    ) -> query::Result<()> {
        Ok(())
    }
}

/// A store with no documents: the open query's refusals come before any read.
struct EmptyStore;

#[async_trait]
impl DocFetcher for EmptyStore {
    async fn get_all(&self, _collection_name: &str) -> query::error::Result<Vec<Document>> {
        Ok(Vec::new())
    }

    async fn stream_by_doc_ids(
        &self,
        _collection_name: &str,
        _doc_ids: &[String],
    ) -> query::error::Result<Option<Box<dyn DocStream>>> {
        Ok(None)
    }

    async fn stream_by_doc_short_ids(
        &self,
        _collection_name: &str,
        _doc_short_ids: &[u64],
        _show_deleted: bool,
    ) -> query::error::Result<Box<dyn DocStream>> {
        Ok(Box::new(VecStream::new(Vec::new())))
    }

    async fn stream_all_with_deleted(
        &self,
        _collection_name: &str,
        _show_deleted: bool,
    ) -> query::error::Result<Box<dyn DocStream>> {
        Ok(Box::new(VecStream::new(Vec::new())))
    }

    async fn get_by_ids(
        &self,
        _collection_name: &str,
        doc_ids: &[String],
    ) -> query::error::Result<FetchByIdsResult> {
        Ok(FetchByIdsResult::partial(Vec::new(), doc_ids.to_vec()))
    }

    async fn get_by_field_value(
        &self,
        _collection_name: &str,
        _field_name: &str,
        _value: &str,
    ) -> query::error::Result<Vec<Document>> {
        Ok(Vec::new())
    }
}

fn runner(node: bool, limits: QueryLimits) -> QueryRunner {
    let collections = query::parse_sdl("type Doc { label: String }").unwrap();
    QueryRunner::with_registry(EmptyStore, collections, Registry { node }).with_query_limits(limits)
}

async fn open(bus: &Arc<ChannelBus>, node: bool, query: &str) -> Response {
    open_with(bus, node, QueryLimits::default(), query).await
}

async fn open_with(
    bus: &Arc<ChannelBus>,
    node: bool,
    limits: QueryLimits,
    query: &str,
) -> Response {
    let state = AppStateBuilder::new(Arc::new(runner(node, limits)), edge::testing::edge())
        .with_event_bus(bus.clone())
        .with_query_limits(limits)
        .build();
    defra_http::create_router_with_state(state)
        .oneshot(
            Request::post("/api/v0/graphql")
                .header("content-type", "application/json")
                .header("accept", "text/event-stream")
                .body(Body::from(json!({ "query": query }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
}

/// The body of `response`, which ends once the stream completes.
async fn body(response: Response) -> String {
    let bytes = nuclei::time::timeout(
        Duration::from_secs(5),
        axum::body::to_bytes(response.into_body(), 4096),
    )
    .await
    .expect("a refused subscription must complete its stream")
    .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn first_error(text: &str) -> String {
    let data = text
        .lines()
        .find_map(|line| line.strip_prefix("data: "))
        .unwrap_or_else(|| panic!("no next event in {text}"));
    let body: serde_json::Value = serde_json::from_str(data).unwrap();
    body["errors"][0]["message"].as_str().unwrap().to_string()
}

#[test]
#[mantra_macros::req_test("defra.events.subscription.roots")]
fn an_open_the_query_refuses_leaves_no_subscriber_on_the_bus() {
    edge::testing::edge()
        .block_on(async {
            for (query, message) in [
                (
                    "subscription { _nope { label } }",
                    "Cannot query field \"_nope\" on type \"Subscription\".",
                ),
                (
                    "subscription { Doc(filter: {nope: {_eq: 1}}) { label } }",
                    "Argument \"filter\" has invalid value {nope: {_eq: 1}}.\nIn field \"nope\": Unknown field.",
                ),
            ] {
                let bus = Arc::new(ChannelBus::new());
                let text = body(open(&bus, true, query).await).await;
                assert_eq!(first_error(&text), message, "for {query}");
                assert!(text.contains("event: complete"), "{text}");
                assert_eq!(bus.subscriber_count(), 0, "for {query}");
            }
        })
        .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.events.subscription.roots")]
fn a_stream_dropped_by_its_client_leaves_the_bus() {
    edge::testing::edge()
        .block_on(async {
            let bus = Arc::new(ChannelBus::new());
            let response = open(&bus, true, "subscription { Doc { label } }").await;
            assert_eq!(response.status(), axum::http::StatusCode::OK);
            assert_eq!(bus.subscriber_count(), 1);
            drop(response);
            assert_eq!(bus.subscriber_count(), 0);
        })
        .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.events.subscription.roots")]
fn an_unsupported_root_is_refused_before_access_is_decided() {
    edge::testing::edge()
        .block_on(async {
            for (query, root) in [
                ("subscription { COUNT(Doc: {}) }", "COUNT"),
                ("subscription { _cursor { Doc { label } } }", "_cursor"),
                ("subscription { _join { label } }", "_join"),
            ] {
                let bus = Arc::new(ChannelBus::new());
                let response = open(&bus, false, query).await;
                assert_eq!(response.status(), axum::http::StatusCode::OK, "for {query}");
                let text = body(response).await;
                assert_eq!(
                    first_error(&text),
                    format!("Cannot query field \"{root}\" on type \"Subscription\"."),
                    "for {query}"
                );
                assert_eq!(bus.subscriber_count(), 0);
            }
            // A supported root is scoped to its collection, which this
            // registry grants.
            let bus = Arc::new(ChannelBus::new());
            let response = open(&bus, false, "subscription { Doc { label } }").await;
            assert_eq!(response.status(), axum::http::StatusCode::OK);
        })
        .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.events.subscription.roots")]
fn a_text_the_parser_refuses_is_answered_before_access_is_decided() {
    edge::testing::edge()
        .block_on(async {
            let limits = QueryLimits {
                max_fragment_nesting: 1,
                ..Default::default()
            };
            let bus = Arc::new(ChannelBus::new());
            let response = open_with(
                &bus,
                false,
                limits,
                "subscription { Doc { ...Outer } } fragment Outer on Doc { ...Inner } fragment Inner on Doc { label }",
            )
            .await;
            assert_eq!(response.status(), axum::http::StatusCode::OK);
            let text = body(response).await;
            assert!(first_error(&text).contains("fragments"), "{text}");
            assert_eq!(bus.subscriber_count(), 0);
        })
        .unwrap();
}
