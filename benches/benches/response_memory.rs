//! Peak heap of one unpaged GraphQL list read, against the bytes it answers.
//!
//! ```text
//! cargo bench -p benches --bench response_memory
//! ```
//!
//! Every document carries a `Blob`, which a response renders as hex at twice
//! its stored size, so the rows are big and the copies of the result are what
//! the peak is made of. Each read runs once, on one thread, between two reads
//! of the counting allocator, and its response is dropped before the second:
//! the peak above the floor is everything the read held at once.
//!
//! Three figures per corpus size, all in bytes:
//! - the response body, as a client receives it;
//! - the peak while the engine answers, the result tree included;
//! - the peak through the router, with the body drained a frame at a time and
//!   each frame dropped, so no client-side copy is counted.
//!
//! Deterministic: an allocation size does not depend on how busy the host is.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use db::DB;
use defra_http::{create_router_with_state, AppStateBuilder};
use defra_perf::emit::{Family, Group, Row};
use defra_perf::measure::{reset, taken, CountingAllocator};
use document::{Document, NormalValue};
use query::mutator::DocMutator;
use query::{QueryExecutor, QueryRequest, QueryRunner};
use storage::RegolithStore;
use tower::ServiceExt;

#[global_allocator]
static ALLOC: CountingAllocator<mimalloc::MiMalloc> = CountingAllocator(mimalloc::MiMalloc);

const COLLECTION: &str = "Coll";
const COLLECTION_SDL: &str = "type Coll { name: String blob: Blob }";
const QUERY: &str = "query { Coll { _docID name blob } }";
const BLOB_BYTES: usize = 2048;
const CORPUS: [usize; 2] = [1_000, 4_000];

async fn executor(count: usize) -> Arc<dyn QueryExecutor> {
    let store = Arc::new(RegolithStore::in_memory().expect("an in-memory store"));
    let db = Arc::new(DB::open_from_arc(store).await.expect("a database"));
    let version = db
        .add_collection(&defra_core::RequestContext::ambient(), COLLECTION_SDL)
        .await
        .expect("the collection to register")
        .remove(0);
    let mutator = Arc::new(db::write::autocommit::AutoCommitMutator::new(db.clone()));
    for seq in 0..count {
        let mut doc = Document::new(version.clone());
        doc.set("name", NormalValue::String(format!("doc-{seq}")))
            .unwrap();
        let blob = (0..BLOB_BYTES).map(|i| (seq + i) as u8).collect();
        doc.set("blob", NormalValue::Bytes(blob)).unwrap();
        mutator
            .create(COLLECTION, doc)
            .await
            .expect("the seed create to succeed");
    }
    let fetcher = db::AutoCommitFetcher::new(db.clone());
    Arc::new(QueryRunner::new(fetcher, vec![version]).with_mutator(mutator as Arc<dyn DocMutator>))
}

fn graphql_request() -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri("/api/v0/graphql")
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::to_vec(&serde_json::json!({ "query": QUERY })).unwrap(),
        ))
        .unwrap()
}

/// The body's length, read a frame at a time with each frame dropped.
async fn drain(body: Body) -> usize {
    use futures::StreamExt;
    let mut frames = body.into_data_stream();
    let mut length = 0;
    while let Some(frame) = frames.next().await {
        length += frame.expect("the body to stream").len();
    }
    length
}

fn main() {
    let rt = nuclei::Runtime::builder()
        .worker_threads(0)
        .build()
        .expect("a runtime");

    let mut body = Group::lower_better("response body", "bytes");
    let mut engine = Group::lower_better("peak heap, engine answering", "bytes");
    let mut router = Group::lower_better("peak heap, through the router", "bytes");

    for count in CORPUS {
        let executor = rt.block_on(executor(count));
        let label = format!("{count} documents");

        let response = rt.block_on(executor.execute(QueryRequest::new(QUERY)));
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        let body_bytes = serde_json::to_vec(&response).unwrap().len();
        drop(response);

        reset();
        let response = rt.block_on(executor.execute(QueryRequest::new(QUERY)));
        drop(response);
        let engine_peak = taken().peak_live_bytes;

        let app = create_router_with_state(
            AppStateBuilder::new(executor.clone(), edge::testing::edge()).build(),
        );
        reset();
        let served = rt.block_on(async {
            // A clone, so the router built before `reset` lives past `taken`:
            // freeing it mid-read would lower the floor the peak is read from.
            let response = app.clone().oneshot(graphql_request()).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            drain(response.into_body()).await
        });
        let router_peak = taken().peak_live_bytes;
        assert_eq!(served, body_bytes, "the router to answer the same body");

        body = body.row(Row::new(&label, body_bytes as f64));
        engine = engine.row(Row::new(&label, engine_peak as f64));
        router = router.row(Row::new(&label, router_peak as f64));
    }

    let family = Family::new(
        "Response memory",
        format!(
            "Peak heap of one unpaged list read over documents holding a {BLOB_BYTES}-byte Blob, \
             against the size of the body it answers. The router figure drains the body a frame \
             at a time, so it counts the server's copies and no client's."
        ),
    )
    .deterministic()
    .group(body)
    .group(engine)
    .group(router);

    for group in &family.groups {
        for row in &group.rows {
            println!(
                "  {:<40} {:<20} {:>14.0} {}",
                group.name, row.name, row.value, group.unit
            );
        }
    }
    family.emit("response_memory");
}
