//! A `Blob` value uploaded in parts over HTTP (`defra.blob.upload`). The
//! executor is a mock, so the write that names the value is tested by testo.

use std::convert::Infallible;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use db::{DbClient, DbTransactionRegistry, DB};
use defra_core::{BlobValue, RequestContext};
use defra_http::{MockQueryExecutor, Server, ServerConfig};
use query::QueryLimits;
use serde_json::{json, Value};
use storage::RegolithStore;
use tower::ServiceExt;

const SIZE: usize = 1024 * 1024;
const HALF: usize = SIZE / 2;

/// Longer than the request timeout takes to end a silent part.
const BOUND: Duration = Duration::from_secs(30);

fn bytes(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 31 % 251) as u8).collect()
}

async fn router(request_timeout: u64) -> Router {
    router_with(ServerConfig {
        request_timeout,
        ..ServerConfig::default()
    })
    .await
}

async fn router_with(config: ServerConfig) -> Router {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let database = Arc::new(DB::from_arc(store).unwrap());
    database
        .add_collection(
            &RequestContext::ambient(),
            "type Recording { title: String audio: Blob }",
        )
        .await
        .unwrap();
    let document_acp: Arc<dyn acp::DocumentACP> =
        Arc::new(acp::ZanzibarDocumentACP::new(Arc::new(
            acp::PersistentZanzibarStore::from_store(Arc::new(RegolithStore::in_memory().unwrap())),
        )));
    let client = DbClient::new(
        Arc::new(DbTransactionRegistry::new(database)),
        document_acp,
        QueryLimits::default(),
    );
    Server::with_config(MockQueryExecutor::new(), config, edge::testing::edge())
        .with_client_arc(Arc::new(client))
        .router()
        .unwrap()
}

fn on_edge<F>(test: F)
where
    F: Future<Output = ()>,
{
    edge::testing::edge().block_on(test).unwrap();
}

async fn send(router: &Router, request: Request<Body>) -> (StatusCode, Value) {
    let response = nuclei::time::timeout(BOUND, router.clone().oneshot(request))
        .await
        .expect("the server answers")
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body).unwrap()
    };
    (status, body)
}

async fn call(router: &Router, method: Method, path: &str) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(format!("/api/v0/blobs/{path}"))
        .body(Body::empty())
        .unwrap();
    send(router, request).await
}

async fn begin_field(router: &Router, field: &str, size: usize) -> (StatusCode, Value) {
    let body = json!({ "collection": "Recording", "field": field, "size": size });
    let request = Request::post("/api/v0/blobs")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    send(router, request).await
}

/// Begins an upload of `size` bytes and answers its id.
async fn begin(router: &Router, size: usize) -> String {
    let (status, body) = begin_field(router, "audio", size).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let upload = body["upload"].as_str().unwrap().to_owned();
    assert_eq!(body, json!({ "upload": upload, "received": 0 }));
    upload
}

async fn patch(router: &Router, upload: &str, range: &str, body: Body) -> (StatusCode, Value) {
    let request = Request::patch(format!("/api/v0/blobs/{upload}"))
        .header("content-range", range)
        .body(body)
        .unwrap();
    send(router, request).await
}

/// Sends `value` whole, as one part.
async fn complete(router: &Router, upload: &str, value: Vec<u8>) {
    let len = value.len();
    let range = format!("bytes 0-{}/*", len - 1);
    let sent = patch(router, upload, &range, Body::from(value)).await;
    assert_eq!(sent, taken(upload, len));
}

fn taken(upload: &str, received: usize) -> (StatusCode, Value) {
    let body = json!({ "upload": upload, "received": received });
    (StatusCode::OK, body)
}

fn at(upload: &str, received: usize, size: usize) -> (StatusCode, Value) {
    let body = json!({ "upload": upload, "received": received, "size": size });
    (StatusCode::OK, body)
}

fn refused(status: StatusCode, error: String) -> (StatusCode, Value) {
    (status, json!({ "error": error }))
}

#[test]
#[mantra_macros::req_test("defra.blob.upload.parts")]
fn a_value_uploaded_in_two_parts_commits_its_hash() {
    on_edge(async {
        let router = router(0).await;
        let value = bytes(SIZE);
        let upload = begin(&router, SIZE).await;

        let first = Body::from(value[..HALF].to_vec());
        let sent = patch(&router, &upload, "bytes 0-524287/*", first).await;
        assert_eq!(sent, taken(&upload, HALF));
        let second = Body::from(value[HALF..].to_vec());
        let sent = patch(&router, &upload, "bytes 524288-1048575/1048576", second).await;
        assert_eq!(sent, taken(&upload, SIZE));

        let hash = BlobValue::inline(value).id().to_cid().to_string();
        assert_eq!(
            call(&router, Method::POST, &format!("{upload}/commit")).await,
            (StatusCode::OK, json!({ "hash": hash, "size": SIZE }))
        );
    });
}

#[test]
#[mantra_macros::req_test("defra.blob.upload.parts")]
fn a_part_past_the_size_is_refused_and_keeps_nothing() {
    on_edge(async {
        let router = router(0).await;
        let upload = begin(&router, SIZE).await;
        complete(&router, &upload, bytes(SIZE)).await;

        let more = Body::from(bytes(SIZE));
        assert_eq!(
            patch(&router, &upload, "bytes 1048576-2097151/*", more).await,
            refused(
                StatusCode::BAD_REQUEST,
                format!("upload is over its declared size. Upload: {upload}, Received: {SIZE}, Size: {SIZE}")
            )
        );
        let progress = call(&router, Method::GET, &upload).await;
        assert_eq!(progress, at(&upload, SIZE, SIZE));
    });
}

#[test]
#[mantra_macros::req_test("defra.blob.upload.parts")]
fn a_commit_before_the_last_part_is_refused() {
    on_edge(async {
        let router = router(0).await;
        let upload = begin(&router, SIZE).await;
        let first = Body::from(bytes(HALF));
        patch(&router, &upload, "bytes 0-524287/*", first).await;
        assert_eq!(
            call(&router, Method::POST, &format!("{upload}/commit")).await,
            refused(
                StatusCode::BAD_REQUEST,
                format!("upload is not complete. Upload: {upload}, Received: {HALF}, Size: {SIZE}")
            )
        );
    });
}

#[test]
#[mantra_macros::req_test("defra.blob.upload.resume")]
fn a_second_commit_is_refused() {
    on_edge(async {
        let router = router(0).await;
        let upload = begin(&router, 10).await;
        complete(&router, &upload, bytes(10)).await;
        let commit = format!("{upload}/commit");
        assert_eq!(call(&router, Method::POST, &commit).await.0, StatusCode::OK);
        assert_eq!(
            call(&router, Method::POST, &commit).await,
            refused(
                StatusCode::CONFLICT,
                format!("upload already committed. Upload: {upload}")
            )
        );
    });
}

#[test]
#[mantra_macros::req_test("defra.blob.upload.resume")]
fn a_part_whose_body_ends_early_keeps_what_came() {
    on_edge(async {
        let router = router(0).await;
        let value = bytes(5000);
        let upload = begin(&router, 5000).await;
        let cut = Body::from(value[..1000].to_vec());
        assert_eq!(
            patch(&router, &upload, "bytes 0-4999/*", cut).await,
            refused(
                StatusCode::BAD_REQUEST,
                format!("part does not match its Content-Range. Upload: {upload}, Received: 1000")
            )
        );
        let progress = call(&router, Method::GET, &upload).await;
        assert_eq!(progress, at(&upload, 1000, 5000));

        let rest = Body::from(value[1000..].to_vec());
        let sent = patch(&router, &upload, "bytes 1000-4999/*", rest).await;
        assert_eq!(sent, taken(&upload, 5000));
        let hash = BlobValue::inline(value).id().to_cid().to_string();
        assert_eq!(
            call(&router, Method::POST, &format!("{upload}/commit")).await,
            (StatusCode::OK, json!({ "hash": hash, "size": 5000 }))
        );
    });
}

#[test]
#[mantra_macros::req_test("defra.blob.upload.resume")]
fn a_part_longer_than_its_range_keeps_the_range() {
    on_edge(async {
        let router = router(0).await;
        let upload = begin(&router, 5000).await;
        let long = Body::from(bytes(1500));
        assert_eq!(
            patch(&router, &upload, "bytes 0-999/*", long).await,
            refused(
                StatusCode::BAD_REQUEST,
                format!("part does not match its Content-Range. Upload: {upload}, Received: 1000")
            )
        );
        let progress = call(&router, Method::GET, &upload).await;
        assert_eq!(progress, at(&upload, 1000, 5000));
    });
}

#[test]
#[mantra_macros::req_test("defra.blob.upload.resume")]
fn a_part_that_goes_silent_keeps_what_came() {
    on_edge(async {
        let router = router(1).await;
        let upload = begin(&router, 5000).await;
        let first = Bytes::from(bytes(1000));
        let silent = async_stream::stream! {
            yield Ok::<_, Infallible>(first);
            std::future::pending::<()>().await;
        };
        assert_eq!(
            patch(
                &router,
                &upload,
                "bytes 0-4999/*",
                Body::from_stream(silent)
            )
            .await,
            refused(
                StatusCode::REQUEST_TIMEOUT,
                "blob upload sent nothing for 1 s".to_owned()
            )
        );
        let progress = call(&router, Method::GET, &upload).await;
        assert_eq!(progress, at(&upload, 1000, 5000));
    });
}

#[test]
#[mantra_macros::req_test("defra.blob.upload.parts")]
fn a_part_at_the_wrong_byte_is_refused() {
    on_edge(async {
        let router = router(0).await;
        let upload = begin(&router, 5000).await;
        let late = Body::from(bytes(1000));
        assert_eq!(
            patch(&router, &upload, "bytes 1000-1999/*", late).await,
            refused(
                StatusCode::CONFLICT,
                format!(
                    "part does not start where the upload is. Upload: {upload}, Received: 0, Start: 1000"
                )
            )
        );
    });
}

#[test]
#[mantra_macros::req_test("defra.blob.upload.abort")]
fn a_deleted_upload_is_gone() {
    on_edge(async {
        let router = router(0).await;
        let upload = begin(&router, 5000).await;
        assert_eq!(
            call(&router, Method::DELETE, &upload).await,
            (StatusCode::NO_CONTENT, Value::Null)
        );
        assert_eq!(
            call(&router, Method::GET, &upload).await,
            refused(StatusCode::NOT_FOUND, format!("upload not found: {upload}"))
        );
    });
}

#[test]
#[mantra_macros::req_test("defra.blob.upload.parts")]
fn a_part_without_a_range_is_refused() {
    on_edge(async {
        let router = router(0).await;
        let upload = begin(&router, 5000).await;
        let request = Request::patch(format!("/api/v0/blobs/{upload}"))
            .body(Body::from(bytes(5000)))
            .unwrap();
        assert_eq!(
            send(&router, request).await,
            refused(
                StatusCode::BAD_REQUEST,
                "a part needs a Content-Range: bytes <first>-<last>/*".to_owned()
            )
        );
    });
}

#[test]
#[mantra_macros::req_test("defra.blob.upload.parts")]
fn an_upload_in_a_transaction_is_refused() {
    on_edge(async {
        let router = router(0).await;
        let body = json!({ "collection": "Recording", "field": "audio", "size": 10 });
        let request = Request::post("/api/v0/blobs")
            .header("content-type", "application/json")
            .header("x-defradb-tx", "1")
            .body(Body::from(body.to_string()))
            .unwrap();
        assert_eq!(
            send(&router, request).await,
            refused(
                StatusCode::BAD_REQUEST,
                "blob uploads do not run in a transaction".to_owned()
            )
        );
    });
}

#[test]
#[mantra_macros::req_test("defra.blob.upload.parts")]
fn an_upload_for_a_field_that_is_no_blob_is_refused() {
    on_edge(async {
        let router = router(0).await;
        assert_eq!(
            begin_field(&router, "title", 10).await,
            refused(
                StatusCode::BAD_REQUEST,
                "field is not a Blob. Field: Recording.title".to_owned()
            )
        );
    });
}

#[test]
#[mantra_macros::req_test("defra.blob.upload.parts")]
fn a_page_of_an_allowed_origin_may_send_a_part() {
    on_edge(async {
        let router = router_with(ServerConfig {
            allowed_origins: vec!["https://app.example".into()],
            ..ServerConfig::default()
        })
        .await;
        let request = Request::builder()
            .method(Method::OPTIONS)
            .uri("/api/v0/blobs/any")
            .header("origin", "https://app.example")
            .header("access-control-request-method", "PATCH")
            .header("access-control-request-headers", "content-range")
            .body(Body::empty())
            .unwrap();
        let response = router.oneshot(request).await.unwrap();
        let allowed = response.headers()["access-control-allow-headers"]
            .to_str()
            .unwrap();
        assert!(
            allowed
                .split(',')
                .any(|name| name.trim() == "content-range"),
            "{allowed}"
        );
    });
}

async fn sweep(router: &Router) -> (StatusCode, Value) {
    let request = Request::post("/api/v0/pieces/gc")
        .body(Body::empty())
        .unwrap();
    send(router, request).await
}

#[test]
#[mantra_macros::req_test("defra.piece.gc.aborted")]
fn a_sweep_answers_what_an_aborted_upload_left() {
    on_edge(async {
        let router = router(30).await;
        let upload = begin(&router, SIZE).await;
        complete(&router, &upload, bytes(SIZE)).await;
        let nothing = (StatusCode::OK, json!({ "removed": 0, "freed": 0 }));
        assert_eq!(sweep(&router).await, nothing, "the upload is still open");

        let (status, _) = call(&router, Method::DELETE, &upload).await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        let (status, swept) = sweep(&router).await;
        assert_eq!(status, StatusCode::OK);
        assert!(swept["removed"].as_u64().unwrap() > 0, "{swept}");
        assert!(swept["freed"].as_u64().unwrap() > 0, "{swept}");
        assert_eq!(sweep(&router).await, nothing);
    });
}

#[test]
#[mantra_macros::req_test("defra.piece.gc.when")]
fn a_sweep_in_a_transaction_is_refused() {
    on_edge(async {
        let router = router(30).await;
        let request = Request::post("/api/v0/pieces/gc")
            .header("x-defradb-tx", "1")
            .body(Body::empty())
            .unwrap();
        let refusal = json!({ "error": "piece sweep cannot run in a transaction" });
        assert_eq!(
            send(&router, request).await,
            (StatusCode::BAD_REQUEST, refusal)
        );
    });
}
