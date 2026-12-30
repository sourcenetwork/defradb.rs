use std::{sync::Arc, time::Duration};

use axum::{
    body::{to_bytes, Body},
    extract::DefaultBodyLimit,
    http::{header::CONTENT_TYPE, Method, Request, StatusCode},
    response::Response,
    Router,
};
use defra_http::{create_router_with_state, router::AppStateBuilder, MockQueryExecutor};
use defra_p2p_adapter::{
    ExplicitReplayCapabilityInput, P2POperations, P2PResult, P2pDocumentInfo, P2pDocumentRequest,
    ReplicationFilters, ReplicatorInfo,
};
use regolith::sync::SegQueue;
use tower::ServiceExt;

const ADDRESS: &str =
    "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a@127.0.0.1:9000";
const COLLECTION: &str = "Users";
const DOC_ID: &str = "bae-0000000000000000000000000000000000000000000000000000000000000000";
const JSON: &str = "application/json";
const ROUTES: [(Method, &str, &str, &str); 6] = [
    (Method::POST, "connect", ADDRESS, "connect_peer"),
    (Method::POST, "disconnect", ADDRESS, "disconnect_peer"),
    (Method::POST, "collections", COLLECTION, "add_collections"),
    (
        Method::DELETE,
        "collections",
        COLLECTION,
        "remove_collections",
    ),
    (Method::POST, "documents", DOC_ID, "add_documents"),
    (Method::DELETE, "documents", DOC_ID, "remove_documents"),
];

#[derive(Default)]
struct Recorder(SegQueue<&'static str>);

#[async_trait::async_trait]
impl P2POperations for Recorder {
    async fn connect_peer(&self, addr: &str) -> P2PResult<()> {
        assert_eq!(addr, ADDRESS);
        self.0.push("connect_peer");
        Ok(())
    }

    async fn disconnect_peer(&self, addr: &str) -> P2PResult<()> {
        assert_eq!(addr, ADDRESS);
        self.0.push("disconnect_peer");
        Ok(())
    }

    async fn add_collections(&self, names: Vec<String>) -> P2PResult<()> {
        assert_eq!(names, [COLLECTION]);
        self.0.push("add_collections");
        Ok(())
    }

    async fn remove_collections(&self, names: Vec<String>) -> P2PResult<()> {
        assert_eq!(names, [COLLECTION]);
        self.0.push("remove_collections");
        Ok(())
    }

    async fn add_documents(&self, docs: Vec<P2pDocumentRequest>) -> P2PResult<()> {
        assert_document(&docs);
        self.0.push("add_documents");
        Ok(())
    }

    async fn remove_documents(&self, docs: Vec<P2pDocumentRequest>) -> P2PResult<()> {
        assert_document(&docs);
        self.0.push("remove_documents");
        Ok(())
    }

    async fn local_peer_id(&self) -> P2PResult<String> {
        unreachable!()
    }
    async fn listen_addresses(&self) -> P2PResult<Vec<String>> {
        unreachable!()
    }
    async fn connected_peers(&self) -> P2PResult<Vec<String>> {
        unreachable!()
    }
    async fn get_replicators(&self) -> P2PResult<Vec<ReplicatorInfo>> {
        unreachable!()
    }
    async fn add_replicator(
        &self,
        _: Vec<String>,
        _: Option<&str>,
        _: ReplicationFilters,
        _: Vec<ExplicitReplayCapabilityInput>,
        _: Option<&str>,
    ) -> P2PResult<()> {
        unreachable!()
    }
    async fn remove_replicator(&self, _: Vec<String>, _: Option<&str>) -> P2PResult<()> {
        unreachable!()
    }
    async fn get_collections(&self) -> P2PResult<Vec<String>> {
        unreachable!()
    }
    async fn get_documents(&self) -> P2PResult<Vec<P2pDocumentInfo>> {
        unreachable!()
    }
    async fn sync_documents(&self, _: &str, _: Vec<String>, _: Option<Duration>) -> P2PResult<()> {
        unreachable!()
    }
    async fn sync_branchable_collection(&self, _: &str) -> P2PResult<()> {
        unreachable!()
    }
    async fn sync_collection_versions(&self, _: Vec<String>) -> P2PResult<()> {
        unreachable!()
    }
}

fn assert_document(docs: &[P2pDocumentRequest]) {
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].doc_id, DOC_ID);
    assert!(docs[0].collection.is_empty());
}

fn fixture() -> (Router, Arc<Recorder>) {
    let recorder = Arc::new(Recorder::default());
    let state = AppStateBuilder::new(Arc::new(MockQueryExecutor::new()), edge::testing::edge())
        .with_p2p(recorder.clone())
        .build();
    (create_router_with_state(state), recorder)
}

async fn send(
    router: &Router,
    method: &Method,
    path: &str,
    content_type: &str,
    body: Body,
) -> Response {
    let request = Request::builder()
        .method(method)
        .uri(format!("/api/v0/p2p/{path}"))
        .header(CONTENT_TYPE, content_type)
        .body(body)
        .unwrap();
    router.clone().oneshot(request).await.unwrap()
}

#[test]
#[mantra_macros::req_test("defra.http.p2p_list_errors")]
fn malformed_peer_lists_do_not_dispatch() {
    edge::testing::edge()
        .block_on(async {
            let (router, recorder) = fixture();
            for (method, path, _, _) in ROUTES {
                for body in ["{}", "[1]", "["] {
                    let response = send(&router, &method, path, JSON, Body::from(body)).await;
                    assert_eq!(
                        response.status(),
                        StatusCode::BAD_REQUEST,
                        "{method} {path}: {body}"
                    );
                    assert_eq!(response.headers()[CONTENT_TYPE], JSON);
                    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
                    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                    assert!(
                        json["error"].as_str().is_some_and(|s| !s.trim().is_empty()),
                        "{json}"
                    );
                    assert_eq!(recorder.0.pop(), None, "{method} {path}: {body}");
                }
            }
        })
        .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.http.p2p_list_errors")]
fn valid_peer_lists_reach_each_operation() {
    edge::testing::edge()
        .block_on(async {
            let (router, recorder) = fixture();
            for (method, path, item, operation) in ROUTES {
                let body = serde_json::to_vec(&[item]).unwrap();
                let response = send(&router, &method, path, JSON, Body::from(body)).await;
                assert_eq!(response.status(), StatusCode::OK, "{method} {path}");
                assert_eq!(recorder.0.pop(), Some(operation));
                assert_eq!(recorder.0.pop(), None);
            }
        })
        .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.http.p2p_list_errors")]
fn peer_list_transport_rejections_stay_distinct() {
    edge::testing::edge()
        .block_on(async {
            let (router, recorder) = fixture();
            let limited = router.clone().layer(DefaultBodyLimit::max(2));
            for (method, path, item, _) in ROUTES {
                let body = serde_json::to_vec(&[item]).unwrap();
                let response = send(&limited, &method, path, JSON, Body::from(body)).await;
                assert_eq!(
                    response.status(),
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "{method} {path}"
                );
                let response = send(&router, &method, path, "text/plain", Body::from("[]")).await;
                assert_eq!(
                    response.status(),
                    StatusCode::UNSUPPORTED_MEDIA_TYPE,
                    "{method} {path}"
                );
                assert_eq!(recorder.0.pop(), None);
            }
        })
        .unwrap();
}
