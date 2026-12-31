//! What only the HTTP route of an edit does (`defra.blob.upload.edit`). The edit
//! itself is tested by testo.

use std::convert::Infallible;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{to_bytes, Body, Bytes};
use axum::http::{Request, StatusCode};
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
use storage::RegolithStore;
use tower::ServiceExt;

const VALUE: &[u8] = b"0123456789";

struct Node {
    router: Router,
    doc_id: String,
}

impl Node {
    /// A node whose request timeout is one second, with one recording.
    async fn start() -> Self {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store).unwrap());
        db.add_collection(
            &RequestContext::ambient(),
            "type Recording { title: String audio: Blob }",
        )
        .await
        .unwrap();
        let schema = db.get_collection("Recording").unwrap().unwrap();
        let mut doc = Document::new(schema.schema().clone());
        doc.set(
            "audio",
            NormalValue::Blob(BlobValue::inline(VALUE.to_vec())),
        )
        .unwrap();
        let doc_id = AutoCommitMutator::new(Arc::clone(&db))
            .create("Recording", doc)
            .await
            .unwrap()
            .doc_id
            .to_string();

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
        let config = ServerConfig {
            request_timeout: 1,
            ..ServerConfig::default()
        };
        let router = Server::with_config(MockQueryExecutor::new(), config, edge::testing::edge())
            .with_client_arc(Arc::new(client))
            .with_rest(RestOperationsImpl::new(Arc::new(runner)))
            .router()
            .unwrap();
        Self { router, doc_id }
    }

    /// Replaces bytes 2 to 4 with `body`.
    async fn edit(&self, headers: &[(&str, &str)], body: Body) -> (StatusCode, Value) {
        let mut request = Request::post(format!(
            "/api/v0/collections/Recording/document/{}/blob/audio/edit?at=2&resume=4",
            self.doc_id
        ));
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let answer = self.router.clone().oneshot(request.body(body).unwrap());
        let response = nuclei::time::timeout(Duration::from_secs(30), answer)
            .await
            .expect("the server answers")
            .unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap())
    }
}

fn on_edge<F>(test: F)
where
    F: Future<Output = ()>,
{
    edge::testing::edge().block_on(test).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.upload.edit")]
fn an_edit_in_a_transaction_is_refused() {
    on_edge(async {
        let node = Node::start().await;
        assert_eq!(
            node.edit(&[("x-defradb-tx", "1")], Body::from("new")).await,
            (
                StatusCode::BAD_REQUEST,
                json!({ "error": "blob edits do not run in a transaction" })
            )
        );
    });
}

#[test]
#[mantra_macros::req_test("defra.blob.upload.edit")]
fn an_edit_whose_body_goes_silent_is_ended() {
    on_edge(async {
        let node = Node::start().await;
        let silent = async_stream::stream! {
            yield Ok::<_, Infallible>(Bytes::from_static(b"n"));
            std::future::pending::<()>().await;
        };
        assert_eq!(
            node.edit(&[], Body::from_stream(silent)).await,
            (
                StatusCode::REQUEST_TIMEOUT,
                json!({ "error": "blob upload sent nothing for 1 s" })
            )
        );
    });
}

#[test]
#[mantra_macros::req_test("defra.blob.upload.edit")]
fn an_edit_may_take_longer_than_the_request_timeout() {
    on_edge(async {
        let node = Node::start().await;
        let slow = async_stream::stream! {
            for part in [b"n", b"e", b"w"] {
                nuclei::time::sleep(Duration::from_millis(500)).await;
                yield Ok::<_, Infallible>(Bytes::from_static(part));
            }
        };
        let edited = BlobValue::inline(b"01new456789".to_vec());
        assert_eq!(
            node.edit(&[], Body::from_stream(slow)).await,
            (
                StatusCode::OK,
                json!({ "hash": edited.id().to_cid().to_string(), "size": 11 })
            )
        );
    });
}
