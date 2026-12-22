//! A GraphQL subscription whose root field is a plain collection selection
//! runs no query for an update of another collection (#3939).
//!
//! The whole delivery path runs: the real router, the real SSE handler, a
//! channel bus. Only the executor is a counting fake, so "no query ran" is the
//! scoped queries the handler asked for, which is exactly the cost #3939
//! removes. A chunk rebuild and a merge of the subscribed collection, whose
//! `collection_id` is a version ID, must still run one.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::{body::Body, http::Request};
use defra_http::router::{AppStateBuilder, CollectionLookup, CollectionManagementOperations};
use events::{Bus, ChannelBus, Message, Update};
use futures::StreamExt;
use query::error::{QueryError, TransactionError};
use query::executor::{QueryExecutor, QueryRequest, QueryResponse, QueryResponseError};
use query::TransactionHandle;
use serde_json::json;
use tower::ServiceExt;

/// The collection every stream here subscribes to.
const SUBSCRIBED_ID: &str = "collection-stable";

/// The active versions a stream can resolve a collection name to.
fn collections() -> Vec<schema::CollectionVersion> {
    let user: schema::CollectionVersion = serde_json::from_value(json!({
        "Name": "User",
        "VersionID": "user-version",
        "CollectionID": SUBSCRIBED_ID,
    }))
    .unwrap();
    let device: schema::CollectionVersion = serde_json::from_value(json!({
        "Name": "Device",
        "VersionID": "device-version",
        "CollectionID": "device-stable",
    }))
    .unwrap();
    vec![user, device]
}

struct Collections(Vec<schema::CollectionVersion>);

#[async_trait::async_trait]
impl CollectionLookup for Collections {
    async fn find_collection_by_name(
        &self,
        name: &str,
    ) -> defra_http::Result<Option<schema::CollectionVersion>> {
        Ok(self.0.iter().find(|c| c.name == name).cloned())
    }

    async fn find_collection_by_id(
        &self,
        collection_id: &str,
    ) -> defra_http::Result<Option<schema::CollectionVersion>> {
        Ok(self
            .0
            .iter()
            .find(|c| c.collection_id == collection_id)
            .cloned())
    }

    async fn get_collection_by_version_id(
        &self,
        version_id: &str,
    ) -> defra_http::Result<Option<schema::CollectionVersion>> {
        Ok(self.0.iter().find(|c| c.version_id == version_id).cloned())
    }
}

#[async_trait::async_trait]
impl CollectionManagementOperations for Collections {
    async fn list_actions(&self) -> defra_http::Result<Vec<defra_core::ActionExecution>> {
        Ok(Vec::new())
    }
    async fn has_collection(&self, name: &str) -> defra_http::Result<bool> {
        Ok(self.0.iter().any(|c| c.name == name))
    }
    async fn delete_collection_versions(
        &self,
        _version_ids: Vec<String>,
    ) -> defra_http::Result<()> {
        Ok(())
    }
    async fn delete_collection(&self, _name: &str) -> defra_http::Result<()> {
        Ok(())
    }
    async fn delete_collections(
        &self,
        _names: Vec<String>,
        _active_only: bool,
    ) -> defra_http::Result<()> {
        Ok(())
    }
    async fn prune_history(&self, _name: &str) -> defra_http::Result<usize> {
        Ok(0)
    }
}

/// An executor that counts the queries it is asked to run beyond the open
/// check, and answers every one of them with one row naming the scoped query,
/// so a result shows which document's update it answers.
struct Counting {
    queries: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl QueryExecutor for Counting {
    async fn execute(&self, request: QueryRequest) -> QueryResponse {
        if request.query.trim_start().starts_with("subscription") {
            return QueryResponse::error(QueryResponseError::from_query_error(
                QueryError::SubscriptionNeedsSse,
            ));
        }
        self.queries.fetch_add(1, Ordering::Relaxed);
        QueryResponse {
            data: Some(json!({ "User": [{ "_docID": "doc-1", "name": request.query }] })),
            errors: Vec::new(),
            extensions: None,
        }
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

    fn abandon_txn(&self, _: &defra_core::RequestContext, _handle: &TransactionHandle) {}

    async fn schema(&self) -> query::error::Result<String> {
        Ok("type Query { ping: String }".into())
    }
}

async fn open_stream(
    bus: Arc<ChannelBus>,
    executor: Arc<dyn QueryExecutor>,
    query: &str,
) -> axum::response::Response {
    let state = AppStateBuilder::new(executor, edge::testing::edge())
        .with_event_bus(bus)
        .with_collection_lookup(Arc::new(Collections(collections())))
        .build();
    defra_http::create_router_with_state(state)
        .oneshot(
            Request::post("/api/v0/graphql")
                .header("content-type", "application/json")
                .header("accept", "text/event-stream")
                .body(Body::from(
                    json!({ "query": query, "accept": "text/event-stream" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap()
}

/// A plain local write of `collection`.
fn write(doc_id: &str, collection: &str) -> Message {
    Message::update(Update::new(
        doc_id.into(),
        cid::Cid::default(),
        collection.into(),
        Vec::new(),
        false,
        false,
    ))
}

/// A chunk rebuild or a merge: the version ID in `collection_id`, the stable
/// ID only in the observation field.
fn merged(doc_id: &str, version_id: &str, stable_id: &str) -> Message {
    Message::update(
        Update::new(
            doc_id.into(),
            cid::Cid::default(),
            version_id.into(),
            Vec::new(),
            false,
            true,
        )
        .with_observation_collection_id(stable_id.into()),
    )
}

/// How long a test waits for the stream's next result.
const RESULT_WAIT: Duration = Duration::from_secs(10);

/// Wait, under [`RESULT_WAIT`], for the stream's `next` event whose result
/// names `doc_id`; an empty `doc_id` takes the first result.
///
/// The handler takes updates in the order they were published, so once the
/// result of one arrives, every update published before it has been handled:
/// skipped, or queried. The query count read then is final.
async fn result_for(
    stream: &mut (impl futures::Stream<Item = Result<axum::body::Bytes, axum::Error>> + Unpin),
    doc_id: &str,
) {
    let mut buffer = Vec::new();
    let read = async {
        loop {
            while let Some(end) = buffer.windows(2).position(|pair| pair == b"\n\n") {
                let frame: Vec<u8> = buffer.drain(..end + 2).collect();
                let frame = String::from_utf8_lossy(&frame);
                if frame.contains("event: next") && frame.contains(doc_id) {
                    return;
                }
            }
            let chunk = stream
                .next()
                .await
                .expect("the stream stays open")
                .expect("the stream reads");
            buffer.extend(chunk.iter().copied().filter(|byte| *byte != b'\r'));
        }
    };
    nuclei::time::timeout(RESULT_WAIT, read)
        .await
        .expect("the result arrives before the deadline");
}

/// Open `query`, publish `messages` in order, wait for the result of the
/// last, which must answer one, and return how many queries ran for all of
/// them.
async fn queries_for(query: &str, messages: Vec<(&str, Message)>) -> usize {
    let bus = Arc::new(ChannelBus::new());
    let queries = Arc::new(AtomicUsize::new(0));
    let executor = Arc::new(Counting {
        queries: queries.clone(),
    });
    let response = open_stream(bus.clone(), executor, query).await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let mut stream = response.into_body().into_data_stream();
    let last = messages.last().expect("a message to wait for").0.to_owned();
    for (_, message) in messages {
        bus.publish(message);
    }
    result_for(&mut stream, &last).await;
    queries.load(Ordering::Relaxed)
}

#[test]
fn another_collections_update_runs_no_query() {
    edge::testing::edge()
        .block_on(async {
            // Another collection's write, then the subscribed collection's:
            // only the second runs a query.
            let ran = queries_for(
                "subscription { User { _docID name } }",
                vec![
                    ("bae-device", write("bae-device", "devices")),
                    ("bae-user", write("bae-user", SUBSCRIBED_ID)),
                ],
            )
            .await;
            assert_eq!(
                ran, 1,
                "only the subscribed collection's update may run a query"
            );
        })
        .unwrap();
}

#[test]
fn a_chunk_rebuild_or_merge_of_the_subscribed_collection_still_runs_its_query() {
    edge::testing::edge()
        .block_on(async {
            // A merge of another collection, then one of the subscribed
            // collection: `collection_id` is a version ID in both, the stable
            // ID only in the observation field. A comparison against
            // `collection_id` would skip the second, and no result would come.
            let ran = queries_for(
                "subscription { User { _docID name } }",
                vec![
                    (
                        "bae-device",
                        merged("bae-device", "device-version", "device-stable"),
                    ),
                    (
                        "bae-user",
                        merged("bae-user", "user-version", SUBSCRIBED_ID),
                    ),
                ],
            )
            .await;
            assert_eq!(
                ran, 1,
                "only the subscribed collection's merge may run a query"
            );
        })
        .unwrap();
}

#[test]
fn a_selection_naming_no_collection_keeps_every_update() {
    edge::testing::edge()
        .block_on(async {
            // `_commits` names no collection: another collection's update is
            // handled, as it is without the filter. Its scoped query names
            // the commit, not the document, so the first result is its.
            let ran = queries_for(
                "subscription { _commits { docID } }",
                vec![("", write("bae-device", "devices"))],
            )
            .await;
            assert_eq!(
                ran, 1,
                "a shape naming no collection must keep every update"
            );
        })
        .unwrap();
}
