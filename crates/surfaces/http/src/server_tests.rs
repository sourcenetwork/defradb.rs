use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use tower::ServiceExt;

use crate::mock::{MockClient, MockQueryExecutor};
use crate::server::{Server, ServerConfig};

const OVERSIZED: usize = 64;
const LIMIT: u64 = 8;

fn server(config: ServerConfig) -> Server {
    server_on(config, edge::testing::edge())
}

fn server_on(config: ServerConfig, edge: edge::Edge) -> Server {
    Server::with_config(MockQueryExecutor::new(), config, edge).with_client_arc(
        std::sync::Arc::new(MockClient::new().without_document_acp()),
    )
}

async fn get(config: ServerConfig, uri: &str) -> StatusCode {
    server(config)
        .router()
        .expect("router builds")
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(uri)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

async fn post(config: ServerConfig, uri: &str, body_len: usize) -> StatusCode {
    let router = server(config).router().expect("router builds");
    router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from("x".repeat(body_len)))
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

#[nuclei::test]
async fn trailing_slashes_are_normalized_at_every_mount() {
    for path in [
        "/health-check",
        "/api/version",
        "/api/v0/version",
        "/api/v1/version",
    ] {
        let canonical = get(ServerConfig::default(), path).await;
        let trailing = get(ServerConfig::default(), &format!("{path}/")).await;
        assert_ne!(canonical, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(trailing, canonical, "{path}/");
    }
}

#[nuclei::test]
async fn trailing_slash_normalization_preserves_the_method() {
    let canonical = get(ServerConfig::default(), "/api/v0/schema").await;
    let trailing = get(ServerConfig::default(), "/api/v0/schema/").await;
    assert_eq!(trailing, canonical);

    let canonical = post(ServerConfig::default(), "/api/v0/collections", 0).await;
    let trailing = post(ServerConfig::default(), "/api/v0/collections/", 0).await;
    assert_eq!(trailing, canonical);
}

fn schema_limited() -> ServerConfig {
    ServerConfig {
        max_schema_size: LIMIT,
        ..Default::default()
    }
}

fn backup_limited() -> ServerConfig {
    ServerConfig {
        max_backup_size: LIMIT,
        ..Default::default()
    }
}

#[nuclei::test]
async fn schema_add_rejects_oversized_body() {
    assert_eq!(
        post(schema_limited(), "/api/v1/collections", OVERSIZED).await,
        StatusCode::PAYLOAD_TOO_LARGE
    );
}

#[nuclei::test]
async fn schema_add_accepts_body_within_limit() {
    let status = post(schema_limited(), "/api/v1/collections", LIMIT as usize).await;
    assert_ne!(
        status,
        StatusCode::PAYLOAD_TOO_LARGE,
        "a body at the limit must not be rejected as too large"
    );
}

/// `/collections` carries get/patch/delete alongside the schema POST. The cap
/// is merged onto the POST alone, so patching a collection stays uncapped.
#[nuclei::test]
async fn collection_patch_is_not_bound_by_the_schema_limit() {
    let router = server(schema_limited()).router().expect("router builds");
    let status = router
        .oneshot(
            Request::builder()
                .method(Method::PATCH)
                .uri("/api/v1/collections")
                .header("content-type", "application/json")
                .body(Body::from("x".repeat(OVERSIZED)))
                .unwrap(),
        )
        .await
        .unwrap()
        .status();

    assert_ne!(status, StatusCode::PAYLOAD_TOO_LARGE);
}

/// A view is defined by an SDL block that Go runs through the same
/// `ParseSDL` as a schema add (`internal/db/view.go:47` vs
/// `internal/db/collection.go:276`), so it is a schema request body.
#[nuclei::test]
async fn view_add_rejects_oversized_body() {
    assert_eq!(
        post(schema_limited(), "/api/v1/view", OVERSIZED).await,
        StatusCode::PAYLOAD_TOO_LARGE
    );
}

/// A backup import to `config`'s server whose body is `body_len` bytes and
/// that declares `declared` as its length, if any.
async fn post_import(config: ServerConfig, declared: Option<usize>, body_len: usize) -> StatusCode {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/backup/import")
        .header("content-type", "application/vnd.ipld.car+zstd");
    if let Some(length) = declared {
        request = request.header("content-length", length);
    }
    server(config)
        .router()
        .expect("router builds")
        .oneshot(request.body(Body::from("x".repeat(body_len))).unwrap())
        .await
        .unwrap()
        .status()
}

/// `max_backup_size` counts an import's bytes: an upload declaring more is
/// refused before it is read, one declaring no length cannot be bounded
/// before it starts and is refused too, and one sending more than it
/// declared is stopped once its count passes the cap.
#[nuclei::test]
#[mantra_macros::req_test("defra.backup.car.import.size")]
async fn a_backup_import_over_max_backup_size_is_refused() {
    assert_eq!(
        post_import(backup_limited(), Some(OVERSIZED), OVERSIZED).await,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    assert_eq!(
        post_import(backup_limited(), None, OVERSIZED).await,
        StatusCode::LENGTH_REQUIRED
    );
    assert_eq!(
        post_import(backup_limited(), Some(LIMIT as usize), OVERSIZED).await,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    assert_eq!(
        post_import(backup_limited(), Some(LIMIT as usize), LIMIT as usize).await,
        StatusCode::OK
    );
}

#[nuclei::test]
async fn backup_export_is_not_bound_by_the_import_limit() {
    let status = post(backup_limited(), "/api/v1/backup/export", OVERSIZED).await;
    assert_ne!(
        status,
        StatusCode::PAYLOAD_TOO_LARGE,
        "max_backup_size is documented as an import limit"
    );
}

/// Must exceed axum's 2 MiB default extractor cap, or the assertion holds
/// whether or not `0` actually means unlimited.
const ABOVE_AXUM_DEFAULT: usize = 3 * 1024 * 1024;

#[nuclei::test]
async fn zero_means_unlimited() {
    let config = ServerConfig {
        max_schema_size: 0,
        max_body_size: 0,
        ..Default::default()
    };
    let status = post(config, "/api/v1/collections", ABOVE_AXUM_DEFAULT).await;
    assert_ne!(
        status,
        StatusCode::PAYLOAD_TOO_LARGE,
        "0 must continue to mean unlimited, not fall back to axum's 2 MiB default"
    );
}

/// An import streams its body: neither the global body limit nor a default
/// cap bounds it.
#[nuclei::test]
#[mantra_macros::req_test("defra.backup.car.import.size")]
async fn a_backup_import_is_not_bound_by_the_body_limit() {
    assert_eq!(ServerConfig::default().max_backup_size, 0);
    let config = ServerConfig {
        max_body_size: LIMIT,
        ..Default::default()
    };
    assert_eq!(
        post_import(config, None, ABOVE_AXUM_DEFAULT).await,
        StatusCode::OK
    );
}

/// The interaction that could have made this whole fix inert: when
/// `max_body_size` is 0, `server.rs` applies `DefaultBodyLimit::disable()` to
/// the entire router, outside the per-route layers.
#[nuclei::test]
async fn route_limit_survives_the_disabled_global_limit() {
    let config = ServerConfig {
        max_schema_size: LIMIT,
        max_body_size: 0,
        ..Default::default()
    };
    assert_eq!(
        post(config, "/api/v1/collections", OVERSIZED).await,
        StatusCode::PAYLOAD_TOO_LARGE
    );
}

/// A per-route limit must never raise the effective cap above the global one.
#[nuclei::test]
async fn route_limit_never_exceeds_the_global_limit() {
    let config = ServerConfig {
        max_schema_size: 1024,
        max_body_size: LIMIT,
        ..Default::default()
    };
    assert_eq!(
        post(config, "/api/v1/collections", OVERSIZED).await,
        StatusCode::PAYLOAD_TOO_LARGE,
        "global body limit must still bound a looser per-route limit"
    );
}

const TEST_DID: &str = "did:key:z6MkTestNodeIdentity";

#[test]
fn the_commit_bound_is_disabled_by_default() {
    assert_eq!(ServerConfig::default().commit_timeout_ms, 0);
}

fn signing_server(config: ServerConfig) -> Server {
    Server::with_config(MockQueryExecutor::new(), config, edge::testing::edge())
        .with_node_identity_did(TEST_DID.into())
}

/// Asserts through `app_state()` rather than the private predicate, so that
/// reverting `with_signing_enabled(self.signing_enabled())` back to a literal
/// `true` fails the test. Testing the predicate alone would reproduce the exact
/// defect this change fixes: a value computed correctly and never consumed.
#[test]
fn a_node_identity_enables_signing_by_default() {
    assert!(
        signing_server(ServerConfig::default())
            .app_state()
            .signing_enabled
    );
}

#[test]
fn no_signing_disables_signing_even_with_a_node_identity() {
    let config = ServerConfig {
        no_signing: true,
        ..Default::default()
    };
    assert!(
        !signing_server(config).app_state().signing_enabled,
        "--no-signing must be honoured; commits were signed regardless"
    );
}

#[test]
fn signing_stays_off_without_a_node_identity() {
    let server = Server::with_config(
        MockQueryExecutor::new(),
        ServerConfig::default(),
        edge::testing::edge(),
    );
    assert!(!server.app_state().signing_enabled);
}

#[test]
fn an_explicit_signing_fallback_is_not_replaced_by_the_node_identity() {
    let server = Server::with_config(
        MockQueryExecutor::new(),
        ServerConfig::default(),
        edge::testing::edge(),
    )
    .with_signing_fallback_did("did:key:zSigner".into())
    .with_node_identity_did("did:key:zNode".into());
    let state = server.app_state();
    assert_eq!(state.node_identity_did.as_deref(), Some("did:key:zNode"));
    assert_eq!(
        state.signing_fallback_did.as_deref(),
        Some("did:key:zSigner")
    );
}

#[nuclei::test]
async fn router_construction_includes_extra_routes_without_a_transform() {
    let router = server(ServerConfig::default())
        .with_extra_routes(axum::Router::new().route(
            "/application",
            axum::routing::get(|| async { "application" }),
        ))
        .router()
        .unwrap();
    let response = router
        .oneshot(
            Request::builder()
                .uri("/application")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

fn gated_graphql_request(
    entered: std::sync::Arc<regolith::sync::Event>,
    release: std::sync::Arc<regolith::sync::Event>,
) -> Request<Body> {
    gated_request(
        "/api/v0/graphql",
        br#"{"query":"{__typename}"}"#,
        entered,
        release,
    )
}

/// A POST to `uri` whose `body` arrives once `release` is set; `entered` is
/// set when the server starts reading it.
fn gated_request(
    uri: &str,
    body: &'static [u8],
    entered: std::sync::Arc<regolith::sync::Event>,
    release: std::sync::Arc<regolith::sync::Event>,
) -> Request<Body> {
    let stream = async_stream::stream! {
        entered.set();
        release.wait().await;
        yield Ok::<_, std::convert::Infallible>(axum::body::Bytes::from_static(body));
    };
    Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from_stream(stream))
        .unwrap()
}

/// A bound that passes only once the runtime runs out of work. These tests run
/// on a paused clock, which moves only while every task is idle: a request
/// that can reach its handler has done so before the bound passes, and a
/// request still waiting when it passes is parked, whatever the machine's load.
/// The requests they spawn carry no deadline of their own (an edge task's
/// default is shorter than this bound), so the jump cannot end them first.
const UNTIL_IDLE: std::time::Duration = std::time::Duration::from_secs(3600);

#[test]
#[mantra_macros::req_test("defra.http.max_concurrent_requests")]
fn concurrency_limit_holds_second_request_until_first_releases() {
    edge::testing::paused(|edge| async move {
        let router = server_on(
            ServerConfig {
                max_concurrent_requests: 1,
                request_timeout: 0,
                ..Default::default()
            },
            edge.clone(),
        )
        .router()
        .expect("router builds");

        let entered = std::sync::Arc::new(regolith::sync::Event::new());
        let release = std::sync::Arc::new(regolith::sync::Event::new());
        let first = edge
            .spawn(
                router
                    .clone()
                    .oneshot(gated_graphql_request(entered.clone(), release.clone())),
            )
            .within(std::time::Duration::MAX);
        entered.wait().await;

        let second_entered = std::sync::Arc::new(regolith::sync::Event::new());
        let open = std::sync::Arc::new(regolith::sync::Event::new());
        open.set();
        let second = edge
            .spawn(router.oneshot(gated_graphql_request(second_entered.clone(), open)))
            .within(std::time::Duration::MAX);
        assert!(
            nuclei::time::timeout(UNTIL_IDLE, second_entered.wait())
                .await
                .is_err(),
            "second request reached its handler while the single concurrency permit was held"
        );

        release.set();
        assert_eq!(first.await.unwrap().unwrap().status(), StatusCode::OK);
        assert_eq!(second.await.unwrap().unwrap().status(), StatusCode::OK);
        assert!(second_entered.is_set());
    });
}

#[test]
#[mantra_macros::req_test("defra.http.max_concurrent_requests")]
fn cancelled_waiter_does_not_leak_concurrency_permit() {
    edge::testing::paused(|edge| async move {
        let router = server_on(
            ServerConfig {
                max_concurrent_requests: 1,
                request_timeout: 0,
                ..Default::default()
            },
            edge.clone(),
        )
        .router()
        .expect("router builds");

        let entered = std::sync::Arc::new(regolith::sync::Event::new());
        let release = std::sync::Arc::new(regolith::sync::Event::new());
        let first = edge
            .spawn(
                router
                    .clone()
                    .oneshot(gated_graphql_request(entered.clone(), release.clone())),
            )
            .within(std::time::Duration::MAX);
        entered.wait().await;

        let mut waiter = Box::pin(
            router.clone().oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/health-check")
                    .body(Body::empty())
                    .unwrap(),
            ),
        );
        assert!(
            nuclei::time::timeout(UNTIL_IDLE, waiter.as_mut())
                .await
                .is_err(),
            "queued waiter was answered while the single concurrency permit was held"
        );
        drop(waiter);

        release.set();
        assert_eq!(first.await.unwrap().unwrap().status(), StatusCode::OK);

        let third = router
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/health-check")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(third.status(), StatusCode::OK);
    });
}

/// A backup export answers once its documents are checked, however long that
/// takes: the request timeout, which still ends any other request, leaves
/// its route out.
#[test]
#[mantra_macros::req_test("defra.backup.car.export.stream")]
fn a_backup_export_is_not_bound_by_the_request_timeout() {
    edge::testing::paused(|edge| async move {
        let router = server_on(
            ServerConfig {
                request_timeout: 1,
                ..Default::default()
            },
            edge.clone(),
        )
        .router()
        .expect("router builds");

        let entered = std::sync::Arc::new(regolith::sync::Event::new());
        let never = std::sync::Arc::new(regolith::sync::Event::new());
        let other = router
            .clone()
            .oneshot(gated_graphql_request(entered, never))
            .await
            .unwrap();
        assert_eq!(other.status(), StatusCode::REQUEST_TIMEOUT);

        let entered = std::sync::Arc::new(regolith::sync::Event::new());
        let release = std::sync::Arc::new(regolith::sync::Event::new());
        let export = edge
            .spawn(router.oneshot(gated_request(
                "/api/v1/backup/export",
                b"{}",
                entered.clone(),
                release.clone(),
            )))
            .within(std::time::Duration::MAX);
        entered.wait().await;
        assert!(
            nuclei::time::timeout(UNTIL_IDLE, std::future::pending::<()>())
                .await
                .is_err(),
            "a pending future never completes"
        );
        release.set();
        assert_eq!(export.await.unwrap().unwrap().status(), StatusCode::OK);
    });
}

/// A backup import reads its upload for as long as the upload takes: the
/// request timeout leaves its route out too.
#[test]
#[mantra_macros::req_test("defra.backup.car.import")]
fn a_backup_import_is_not_bound_by_the_request_timeout() {
    edge::testing::paused(|edge| async move {
        let router = server_on(
            ServerConfig {
                request_timeout: 1,
                ..Default::default()
            },
            edge.clone(),
        )
        .router()
        .expect("router builds");

        let entered = std::sync::Arc::new(regolith::sync::Event::new());
        let release = std::sync::Arc::new(regolith::sync::Event::new());
        let import = edge
            .spawn(router.oneshot(gated_request(
                "/api/v1/backup/import",
                b"backup",
                entered.clone(),
                release.clone(),
            )))
            .within(std::time::Duration::MAX);
        entered.wait().await;
        assert!(
            nuclei::time::timeout(UNTIL_IDLE, std::future::pending::<()>())
                .await
                .is_err(),
            "a pending future never completes"
        );
        release.set();
        assert_eq!(import.await.unwrap().unwrap().status(), StatusCode::OK);
    });
}

/// A store backup's create and purge take as long as the store calls for:
/// the request timeout, which still ends any other request, leaves both out.
#[test]
#[mantra_macros::req_test("defra.backup.store.create")]
fn a_store_backup_is_not_bound_by_the_request_timeout() {
    for (uri, body) in [
        ("/api/v1/storage/backups", &b""[..]),
        ("/api/v0/storage/backups/purge", &br#"{"keep": 1}"#[..]),
    ] {
        edge::testing::paused(|edge| async move {
            let gate = crate::mock::StoreBackupGate {
                entered: std::sync::Arc::new(regolith::sync::Event::new()),
                release: std::sync::Arc::new(regolith::sync::Event::new()),
            };
            let client = MockClient::new()
                .without_document_acp()
                .with_store_backup_gate(gate.clone());
            let router = Server::with_config(
                MockQueryExecutor::new(),
                ServerConfig {
                    request_timeout: 1,
                    ..Default::default()
                },
                edge.clone(),
            )
            .with_client_arc(std::sync::Arc::new(client))
            .router()
            .expect("router builds");

            let request = Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body))
                .unwrap();
            let backup = edge
                .spawn(router.oneshot(request))
                .within(std::time::Duration::MAX);
            gate.entered.wait().await;
            assert!(
                nuclei::time::timeout(UNTIL_IDLE, std::future::pending::<()>())
                    .await
                    .is_err(),
                "a pending future never completes"
            );
            gate.release.set();
            assert_eq!(
                backup.await.unwrap().unwrap().status(),
                StatusCode::OK,
                "{uri}"
            );
        });
    }
}

async fn post_json(client: MockClient, uri: &str, body: &'static str) -> (StatusCode, String) {
    let response = Server::with_config(
        MockQueryExecutor::new(),
        ServerConfig::default(),
        edge::testing::edge(),
    )
    .with_client_arc(std::sync::Arc::new(client))
    .router()
    .expect("router builds")
    .oneshot(
        Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap(),
    )
    .await
    .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// An export naming a collection the node does not have is the request's
/// fault: a 400, not a 404.
#[nuclei::test]
#[mantra_macros::req_test("defra.backup.car.export.stream")]
async fn an_export_of_an_unknown_collection_is_a_bad_request() {
    let client = MockClient::new()
        .without_document_acp()
        .without_collections();
    let (status, body) = post_json(
        client,
        "/api/v1/backup/export",
        r#"{"collections": ["Missing"]}"#,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body.contains("failed to get collection: collection not found. Name: Missing"),
        "{body}"
    );
}

/// Go's JSON export request, by its format or by the file it names, is
/// refused as FFI refuses it, before any export starts; a file to write is
/// refused with any format, since the backup is the response body.
#[nuclei::test]
#[mantra_macros::req_test("defra.backup.car.export.stream")]
async fn a_go_json_export_request_is_refused() {
    for (request, refusal) in [
        (r#"{"format": "json"}"#, "unsupported export format: json"),
        (r#"{"format": "JSON"}"#, "unsupported export format: json"),
        (
            r#"{"filepath": "/tmp/backup.json"}"#,
            "unsupported export format: json",
        ),
        (
            r#"{"filepath": "/tmp/backup.json", "format": "json", "pretty": true}"#,
            "unsupported export format: json",
        ),
        (
            r#"{"filepath": "/tmp/backup.car", "format": "car"}"#,
            "unsupported export option: filepath",
        ),
        (
            r#"{"filepath": "/tmp/backup.car", "format": ""}"#,
            "unsupported export format: json",
        ),
    ] {
        let client = MockClient::new().without_document_acp();
        let (status, body) = post_json(client, "/api/v1/backup/export", request).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{request}");
        assert!(body.contains(refusal), "{request}: {body}");
    }
}

/// An empty format is a block backup, as FFI reads it, and so is `car` in
/// any case.
#[nuclei::test]
#[mantra_macros::req_test("defra.backup.car.export.stream")]
async fn an_export_with_an_empty_or_car_format_is_a_block_backup() {
    for request in [
        r#"{"format": ""}"#,
        r#"{"format": "CAR"}"#,
        r#"{"format": null}"#,
    ] {
        let client = MockClient::new().without_document_acp();
        let (status, body) = post_json(client, "/api/v1/backup/export", request).await;
        assert_eq!(status, StatusCode::OK, "{request}: {body}");
    }
}
