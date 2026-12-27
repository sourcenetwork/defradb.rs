//! A `Blob` value read whole and by range over HTTP (`defra.blob.range`), from a
//! real store. Reads that need another node are tested by testo.

use std::future::Future;
use std::sync::Arc;

use axum::body::{to_bytes, Body, Bytes};
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::Router;
use db::{
    AutoCommitMutator, DbClient, DbCollectionProvider, DbTransactionRegistry,
    LensedAutoCommitFetcher, DB,
};
use defra_core::{BlobValue, RequestContext};
use defra_http::{MockQueryExecutor, Server, ServerConfig};
use document::{Document, NormalValue};
use query::mutator::DocMutator;
use query::rest::RestOperationsImpl;
use query::{QueryLimits, QueryRunner};
use serde_json::{json, Value};
use storage::corekv::{IterOptions, Iterator as _, Store as _};
use storage::RegolithStore;
use tower::ServiceExt;

const SDL: &str = "type Recording { title: String audio: Blob }";
const SIZE: usize = 300 * 1024;

fn bytes(len: usize) -> Vec<u8> {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    (0..len)
        .map(|_| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as u8
        })
        .collect()
}

struct Node {
    db: Arc<DB>,
    router: Router,
}

struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    /// The body, or why it ended early.
    body: Result<Bytes, axum::Error>,
}

impl Answer {
    fn header(&self, name: header::HeaderName) -> Option<&str> {
        self.headers.get(name).map(|value| value.to_str().unwrap())
    }

    fn bytes(&self) -> &[u8] {
        self.body.as_ref().expect("a whole body")
    }

    fn json(&self) -> Value {
        serde_json::from_slice(self.bytes()).unwrap()
    }

    #[track_caller]
    fn refuses(&self, status: StatusCode, error: &str) {
        assert_eq!(self.json(), json!({ "error": error }));
        assert_eq!(self.status, status);
    }
}

impl Node {
    async fn start() -> Self {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store).unwrap());
        db.add_collection(&RequestContext::ambient(), SDL)
            .await
            .unwrap();
        let registry = Arc::new(DbTransactionRegistry::new(Arc::clone(&db)));
        let runner = QueryRunner::with_arc_registry_and_provider(
            LensedAutoCommitFetcher::new(Arc::clone(&db)),
            DbCollectionProvider::new_arc(Arc::clone(&db)),
            registry.clone(),
        );
        let document_acp: Arc<dyn acp::DocumentACP> = Arc::new(acp::ZanzibarDocumentACP::new(
            Arc::new(acp::PersistentZanzibarStore::from_store(Arc::new(
                RegolithStore::in_memory().unwrap(),
            ))),
        ));
        let client = DbClient::new(registry, document_acp, QueryLimits::default());
        let router = Server::with_config(
            MockQueryExecutor::new(),
            ServerConfig::default(),
            edge::testing::edge(),
        )
        .with_client_arc(Arc::new(client))
        .with_rest(RestOperationsImpl::new(Arc::new(runner)))
        .router()
        .unwrap();
        Self { db, router }
    }

    /// Stores a recording and answers its ID.
    async fn stored(&self, audio: Option<&[u8]>) -> String {
        let schema = self.db.get_collection("Recording").unwrap().unwrap();
        let mut doc = Document::new(schema.schema().clone());
        doc.set("title", NormalValue::String("talk".to_owned()))
            .unwrap();
        if let Some(audio) = audio {
            let value = BlobValue::inline(audio.to_vec());
            doc.set("audio", NormalValue::Blob(value)).unwrap();
        }
        AutoCommitMutator::new(Arc::clone(&self.db))
            .create("Recording", doc)
            .await
            .unwrap()
            .doc_id
            .to_string()
    }

    async fn send(&self, method: Method, path: &str, headers: &[(&str, &str)]) -> Answer {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/api/v0/collections/{path}"));
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let response = self
            .router
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let (parts, body) = response.into_parts();
        Answer {
            status: parts.status,
            headers: parts.headers,
            body: to_bytes(body, usize::MAX).await,
        }
    }

    async fn range(&self, id: &str, range: &str) -> Answer {
        let path = format!("Recording/document/{id}/blob/audio");
        self.send(Method::GET, &path, &[("range", range)]).await
    }

    async fn get(&self, path: &str) -> Answer {
        self.send(Method::GET, path, &[]).await
    }

    /// Deletes the stored keys under `prefix`, but the first `keep`.
    async fn lose(&self, prefix: &[u8], keep: usize) {
        let mut txn = self.db.store().new_txn(false).await.unwrap();
        let mut keys = Vec::new();
        {
            let options = IterOptions::new().with_prefix(prefix.to_vec());
            let mut found = txn.iterator(options).await.unwrap();
            while let Some(pair) = found.next().await.unwrap() {
                keys.push(pair.key);
            }
        }
        assert!(keys.len() > keep);
        for key in &keys[keep..] {
            txn.delete(key).await.unwrap();
        }
        txn.commit().await.unwrap();
    }
}

fn on_edge<F>(test: F)
where
    F: Future<Output = ()>,
{
    edge::testing::edge().block_on(test).unwrap();
}

#[test]
fn a_range_answers_206_with_those_bytes() {
    on_edge(async {
        let node = Node::start().await;
        let value = bytes(SIZE);
        let id = node.stored(Some(&value)).await;

        let answer = node.range(&id, "bytes=0-1023").await;

        assert_eq!(answer.status, StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            answer.header(header::CONTENT_RANGE),
            Some("bytes 0-1023/307200")
        );
        assert_eq!(answer.header(header::CONTENT_LENGTH), Some("1024"));
        assert_eq!(
            answer.header(header::CONTENT_TYPE),
            Some("application/octet-stream")
        );
        assert_eq!(answer.header(header::ACCEPT_RANGES), Some("bytes"));
        assert!(answer.header(header::ETAG).unwrap().starts_with('"'));
        assert!(answer.bytes() == &value[..1024]);

        let middle = node.range(&id, "bytes=100000-299999").await;
        assert!(middle.bytes() == &value[100_000..300_000]);
    });
}

#[test]
fn the_whole_value_answers_200_without_a_content_range() {
    on_edge(async {
        let node = Node::start().await;
        let value = bytes(SIZE);
        let id = node.stored(Some(&value)).await;

        for range in [None, Some("items=0-10")] {
            let path = format!("Recording/document/{id}/blob/audio");
            let headers: Vec<_> = range.iter().map(|range| ("range", *range)).collect();
            let answer = node.send(Method::GET, &path, &headers).await;

            assert_eq!(answer.status, StatusCode::OK);
            assert_eq!(answer.header(header::CONTENT_RANGE), None);
            assert_eq!(answer.header(header::CONTENT_LENGTH), Some("307200"));
            assert!(answer.bytes() == value);
        }
    });
}

#[test]
fn a_suffix_answers_the_end() {
    on_edge(async {
        let node = Node::start().await;
        let value = bytes(SIZE);
        let id = node.stored(Some(&value)).await;

        let answer = node.range(&id, "bytes=-1024").await;

        assert_eq!(answer.status, StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            answer.header(header::CONTENT_RANGE),
            Some("bytes 306176-307199/307200")
        );
        assert!(answer.bytes() == &value[SIZE - 1024..]);
    });
}

#[test]
fn a_range_past_the_end_answers_416() {
    on_edge(async {
        let node = Node::start().await;
        let value = bytes(SIZE);
        let id = node.stored(Some(&value)).await;

        let past = node.range(&id, "bytes=307200-").await;
        past.refuses(
            StatusCode::RANGE_NOT_SATISFIABLE,
            "range not satisfiable: requested 307200-, size 307200",
        );
        assert_eq!(past.header(header::CONTENT_RANGE), Some("bytes */307200"));

        let over = node.range(&id, "bytes=307000-999999").await;
        assert_eq!(over.status, StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            over.header(header::CONTENT_RANGE),
            Some("bytes 307000-307199/307200")
        );
        assert!(over.bytes() == &value[307_000..]);
    });
}

#[test]
fn a_bad_range_answers_400() {
    on_edge(async {
        let node = Node::start().await;
        let id = node.stored(Some(&bytes(SIZE))).await;

        node.range(&id, "bytes=abc-def").await.refuses(
            StatusCode::BAD_REQUEST,
            "invalid range header: bytes=abc-def",
        );
    });
}

#[test]
fn an_empty_value_answers_200_to_every_range() {
    on_edge(async {
        let node = Node::start().await;
        let id = node.stored(Some(&[])).await;

        for range in ["bytes=0-", "bytes=5-9", "bytes=-3"] {
            let answer = node.range(&id, range).await;
            assert_eq!(answer.status, StatusCode::OK, "{range}");
            assert_eq!(answer.header(header::CONTENT_LENGTH), Some("0"));
            assert!(answer.bytes().is_empty());
        }
    });
}

#[test]
fn unknown_names_answer_404_and_a_string_field_400() {
    on_edge(async {
        let node = Node::start().await;
        let id = node.stored(Some(&bytes(10))).await;
        let empty = node.stored(None).await;
        let unknown = "bae-00000000-0000-5000-8000-000000000000";

        node.get(&format!("Recording/document/{id}/blob/bogus"))
            .await
            .refuses(StatusCode::NOT_FOUND, "field not found: Recording.bogus");
        node.get(&format!("Recording/document/{unknown}/blob/audio"))
            .await
            .refuses(
                StatusCode::NOT_FOUND,
                &format!("document not found or not authorized: {unknown}"),
            );
        node.get(&format!("Recording/document/{empty}/blob/audio"))
            .await
            .refuses(
                StatusCode::NOT_FOUND,
                "field has no value. Field: Recording.audio",
            );
        node.get(&format!("Recording/document/{id}/blob/title"))
            .await
            .refuses(
                StatusCode::BAD_REQUEST,
                "field is not a Blob. Field: Recording.title",
            );
    });
}

#[test]
#[mantra_macros::req_test("defra.blob.partial.offline")]
fn a_value_nobody_holds_answers_503() {
    on_edge(async {
        let node = Node::start().await;
        let id = node.stored(Some(&bytes(SIZE))).await;
        node.lose(b"l", 0).await;

        let answer = node.range(&id, "bytes=0-1023").await;

        assert_eq!(answer.status, StatusCode::SERVICE_UNAVAILABLE);
        let text = answer.json()["error"].as_str().unwrap().to_owned();
        assert!(
            text.starts_with("not available offline. Field: Recording.audio"),
            "{text}"
        );
    });
}

#[test]
#[mantra_macros::req_test("defra.blob.range.mid_stream")]
fn a_body_that_loses_a_piece_ends_short() {
    on_edge(async {
        let node = Node::start().await;
        let value = bytes(4 * 1024 * 1024);
        let id = node.stored(Some(&value)).await;
        let path = format!("/api/v0/collections/Recording/document/{id}/blob/audio");
        let request = Request::get(path).body(Body::empty()).unwrap();

        // The status is out once the first step is read; the pieces go after it.
        let response = node.router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        node.lose(b"f", 0).await;

        assert!(to_bytes(response.into_body(), usize::MAX).await.is_err());
    });
}

#[test]
fn head_answers_the_headers_alone() {
    on_edge(async {
        let node = Node::start().await;
        let id = node.stored(Some(&bytes(SIZE))).await;
        let path = format!("Recording/document/{id}/blob/audio");

        let answer = node.send(Method::HEAD, &path, &[]).await;

        assert_eq!(answer.status, StatusCode::OK);
        assert_eq!(answer.header(header::CONTENT_LENGTH), Some("307200"));
        assert!(answer.bytes().is_empty());
    });
}

#[test]
fn a_request_that_names_a_transaction_answers_400() {
    on_edge(async {
        let node = Node::start().await;
        let id = node.stored(Some(&bytes(10))).await;
        let path = format!("Recording/document/{id}/blob/audio");

        node.send(Method::GET, &path, &[("x-defradb-tx", "1")])
            .await
            .refuses(
                StatusCode::BAD_REQUEST,
                "blob reads do not run in a transaction",
            );
    });
}
