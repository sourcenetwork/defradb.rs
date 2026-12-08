//! The edge decides a collection handler route's two node permissions,
//! `get-collection` and then the route's own, in one NAC call, and its
//! refusal names the first one the caller is missing, as Go's
//! `CollectionMiddleware` followed by the handler's check does. In a
//! transaction, a definition route leaves its permission to the operation,
//! which reads it in that transaction.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use axum::body::{to_bytes, Body};
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, HOST};
use axum::http::Request;
use defra_http::router::{NacStatus, NodeAcpOperations, PermissionCheck};
use defra_http::{MockNodeAcpOperations, MockQueryExecutor, Server};
use tower::ServiceExt;

use common::{Arc, NodePermission, StatusCode, TEST_HOST};

/// The mock NAC, counting how often each check entry point is called.
struct Counting {
    inner: MockNodeAcpOperations,
    single: AtomicUsize,
    batched: AtomicUsize,
}

#[async_trait]
impl NodeAcpOperations for Counting {
    async fn check_permission(
        &self,
        identity: &identity::Did,
        permission: NodePermission,
    ) -> defra_http::Result<bool> {
        self.single.fetch_add(1, Ordering::SeqCst);
        self.inner.check_permission(identity, permission).await
    }

    async fn check_permissions(
        &self,
        identity: &identity::Did,
        permissions: &[NodePermission],
    ) -> PermissionCheck {
        self.batched.fetch_add(1, Ordering::SeqCst);
        self.inner.check_permissions(identity, permissions).await
    }

    async fn get_status(&self) -> NacStatus {
        self.inner.get_status().await
    }

    async fn enable(&self, owner: &identity::Did) -> defra_http::Result<()> {
        self.inner.enable(owner).await
    }
}
/// Posts a document as a caller holding `grants`, returning the status, the
/// body and the calls the edge made: (batched, single).
async fn add_document(grants: &[NodePermission]) -> (StatusCode, String, usize, usize) {
    let (owner, _) = common::nac_owner();
    let (caller, token) = common::nac_owner();
    let mut inner = MockNodeAcpOperations::enabled_with_owner(owner);
    for permission in grants {
        inner = inner.with_grant(caller.clone(), *permission);
    }
    let nac = Arc::new(Counting {
        inner,
        single: AtomicUsize::new(0),
        batched: AtomicUsize::new(0),
    });
    let response = Server::new(MockQueryExecutor::new(), edge::testing::edge())
        .with_nac_arc(nac.clone())
        .router()
        .unwrap()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v0/collections/User")
                .header(HOST, TEST_HOST)
                .header(AUTHORIZATION, token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"name":"Shahzad"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (
        status,
        String::from_utf8_lossy(&body).into_owned(),
        nac.batched.load(Ordering::SeqCst),
        nac.single.load(Ordering::SeqCst),
    )
}

fn assert_refused(grants: &[NodePermission], permission: NodePermission) {
    let (status, body, batched, single) = edge::testing::edge()
        .block_on(add_document(grants))
        .unwrap();
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert!(
        body.contains(&format!("Permission: {}", permission.as_str())),
        "the refusal does not name {}: {body}",
        permission.as_str()
    );
    assert_eq!(
        (batched, single),
        (1, 0),
        "the edge made more than one call"
    );
}

#[test]
fn caller_holding_neither_is_refused_get_collection() {
    assert_refused(&[], NodePermission::CollectionGet);
}

#[test]
fn caller_holding_only_the_route_permission_is_refused_get_collection() {
    assert_refused(
        &[NodePermission::DocumentUpdate],
        NodePermission::CollectionGet,
    );
}

#[test]
fn caller_holding_only_get_collection_is_refused_the_route_permission() {
    assert_refused(
        &[NodePermission::CollectionGet],
        NodePermission::DocumentUpdate,
    );
}

#[test]
fn caller_holding_both_passes_the_edge() {
    let (status, body, _, _) = edge::testing::edge()
        .block_on(add_document(&[
            NodePermission::CollectionGet,
            NodePermission::DocumentUpdate,
        ]))
        .unwrap();
    assert!(
        !body.contains("not authorized to perform operation"),
        "{status}: {body}"
    );
}

/// `HEAD` is dispatched to a route's GET registration, so a public health probe
/// stays public when NAC is enabled. It fell to the read default before the
/// route table handled implicit HEAD.
#[test]
fn health_probe_head_stays_public() {
    let (owner, _) = common::nac_owner();
    let nac = Arc::new(Counting {
        inner: MockNodeAcpOperations::enabled_with_owner(owner),
        single: AtomicUsize::new(0),
        batched: AtomicUsize::new(0),
    });
    let (status, _, batched, single) = edge::testing::edge()
        .block_on(async {
            let response = Server::new(MockQueryExecutor::new(), edge::testing::edge())
                .with_nac_arc(nac.clone())
                .router()
                .unwrap()
                .oneshot(
                    Request::builder()
                        .method("HEAD")
                        .uri("/health-check")
                        .header(HOST, TEST_HOST)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            (
                response.status(),
                (),
                nac.batched.load(Ordering::SeqCst),
                nac.single.load(Ordering::SeqCst),
            )
        })
        .unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "a HEAD health probe needs no caller"
    );
    assert_eq!(
        (batched, single),
        (0, 0),
        "an exempt route checks no permission"
    );
}

/// Sends `method path` with `body` as a caller holding no permission, naming
/// transaction 1 when `in_txn`, returning the status, the body and how many
/// NAC calls the edge made.
async fn definition_call(
    method: &str,
    path: &str,
    body: &str,
    in_txn: bool,
) -> (StatusCode, String, usize) {
    let (owner, _) = common::nac_owner();
    let (_, token) = common::nac_owner();
    let nac = Arc::new(Counting {
        inner: MockNodeAcpOperations::enabled_with_owner(owner),
        single: AtomicUsize::new(0),
        batched: AtomicUsize::new(0),
    });
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(HOST, TEST_HOST)
        .header(AUTHORIZATION, token)
        .header(CONTENT_TYPE, "application/json");
    if in_txn {
        request = request.header("x-defradb-tx", "1");
    }
    let response = Server::new(MockQueryExecutor::new(), edge::testing::edge())
        .with_nac_arc(nac.clone())
        .router()
        .unwrap()
        .oneshot(request.body(Body::from(body.to_owned())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (
        status,
        String::from_utf8_lossy(&body).into_owned(),
        nac.batched.load(Ordering::SeqCst) + nac.single.load(Ordering::SeqCst),
    )
}

/// The definition routes whose operation decides their permission in the
/// transaction the request names.
const DEFINITION_ROUTES: &[(&str, &str, &str, NodePermission)] = &[
    (
        "PATCH",
        "/api/v0/collections",
        r#"{"Patch":"[]"}"#,
        NodePermission::CollectionPatch,
    ),
    (
        "POST",
        "/api/v0/collections",
        "type Users { name: String }",
        NodePermission::CollectionPatch,
    ),
    (
        "POST",
        "/api/v0/collections/default",
        "bafyreiciz2hrrmt7ritk5gf5fyruw46v2tfhq5dc7qto4wgpzluben2smu",
        NodePermission::CollectionPatch,
    ),
    (
        "POST",
        "/api/v0/collections/migrations",
        r#"{"SourceVersionID":"a","DestinationVersionID":"b","Lens":{"Lenses":[]}}"#,
        NodePermission::MigrationSet,
    ),
];

/// A permission revoked after the transaction began is still held at its
/// snapshot, so the edge, which reads committed NAC state, must not decide it.
#[test]
fn definition_routes_in_a_txn_leave_their_permission_to_the_operation() {
    for &(method, path, body, _) in DEFINITION_ROUTES {
        let (status, response, calls) = edge::testing::edge()
            .block_on(definition_call(method, path, body, true))
            .unwrap();
        assert!(
            !response.contains("not authorized to perform operation"),
            "{method} {path}: the edge refused it: {status} {response}"
        );
        assert_eq!(calls, 0, "{method} {path}: the edge checked NAC");
    }
}

#[test]
fn definition_routes_outside_a_txn_are_refused_at_the_edge() {
    for &(method, path, body, permission) in DEFINITION_ROUTES {
        let (status, response, calls) = edge::testing::edge()
            .block_on(definition_call(method, path, body, false))
            .unwrap();
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "{method} {path}: {response}"
        );
        assert!(
            response.contains(&format!("Permission: {}", permission.as_str())),
            "{method} {path}: {response}"
        );
        assert_eq!(calls, 1, "{method} {path}");
    }
}

/// A route whose handler ignores the transaction keeps the edge check in one.
#[test]
fn a_route_its_operation_does_not_decide_in_a_txn_is_refused_at_the_edge() {
    let (status, response, _) = edge::testing::edge()
        .block_on(definition_call(
            "DELETE",
            "/api/v0/collections?name=Users",
            "",
            true,
        ))
        .unwrap();
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{response}");
    assert!(
        response.contains("Permission: patch-collection"),
        "{response}"
    );
}
