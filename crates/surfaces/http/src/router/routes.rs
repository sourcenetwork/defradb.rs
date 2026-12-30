//! Router creation and route definitions.

use std::sync::Arc;

use axum::{
    extract::DefaultBodyLimit,
    routing::{delete, get, patch, post, MethodRouter},
    Extension, Router,
};

use edge::Edge;
use query::executor::QueryExecutor;
use query::rest::RestOperations;

use super::{AppState, AppStateBuilder};
use crate::handlers;

/// Create the main router with all routes.
///
/// This creates a router with GraphQL endpoints only (no REST).
/// Use `create_router_with_rest` to include REST endpoints.
pub fn create_router(executor: Arc<dyn QueryExecutor>, edge: Edge) -> Router {
    let state = AppStateBuilder::new(executor, edge).build();
    create_router_with_state(state)
}

/// Create the main router with all routes including REST endpoints.
pub fn create_router_with_rest(
    executor: Arc<dyn QueryExecutor>,
    rest: Arc<dyn RestOperations>,
    edge: Edge,
) -> Router {
    let state = AppStateBuilder::new(executor, edge).with_rest(rest).build();
    create_router_with_state(state)
}

/// Create the main router with full AppState.
///
/// This allows configuring all optional components (REST, P2P, ACP, Index, Backup).
pub fn create_router_with_state(state: AppState) -> Router {
    create_router_with_state_and_body_limits(state, BodyLimits::unlimited())
}

/// Per-route request body caps, in bytes.
///
/// `None` leaves a route bound only by the global limit `server.rs` applies to
/// the whole router. Callers are responsible for clamping these against that
/// global limit -- a route-level cap overrides the global one rather than
/// intersecting with it, so a looser value here would raise the effective cap.
///
/// A backup import streams its body, so no body limit applies to it: its
/// cap counts the bytes it reads instead, the global limit does not bound
/// it, and the request timeout bounds the wait for each piece of it. A chain
/// export's body is spooled the same way and counted against the same cap.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BodyLimits {
    pub schema: Option<usize>,
    pub backup_import: handlers::backup::ImportLimits,
}

impl BodyLimits {
    pub(crate) fn unlimited() -> Self {
        Self {
            schema: None,
            backup_import: handlers::backup::ImportLimits {
                size: None,
                idle: None,
                full_export: None,
            },
        }
    }
}

// Axum's JSON extractor delegates to mime, which does not accept the optional
// whitespace before the first parameter separator (RFC 9110 section 5.6.6).
// Leave the entire parameter tail alone, including quoted semicolons.
fn normalize_json_content_type(mut request: axum::extract::Request) -> axum::extract::Request {
    let Some(header) = request
        .headers_mut()
        .get_mut(axum::http::header::CONTENT_TYPE)
    else {
        return request;
    };
    let Some((media, parameters)) = header.to_str().ok().and_then(|value| value.split_once(';'))
    else {
        return request;
    };
    let trimmed = media.trim_end_matches([' ', '\t']);
    if trimmed.len() == media.len() || !trimmed.eq_ignore_ascii_case("application/json") {
        return request;
    }
    let bytes = axum::body::Bytes::from(format!("{trimmed};{parameters}"));
    *header = axum::http::HeaderValue::from_maybe_shared(bytes)
        .expect("removing whitespace leaves a valid header value");
    request
}

/// Apply a body cap to a single method handler, or leave it uncapped.
fn capped(route: MethodRouter<AppState>, limit: Option<usize>) -> MethodRouter<AppState> {
    match limit {
        Some(bytes) => route.layer(DefaultBodyLimit::max(bytes)),
        None => route,
    }
}

pub(crate) fn create_router_with_state_and_body_limits(
    state: AppState,
    limits: BodyLimits,
) -> Router {
    // Health check at root level (matches Go DefraDB)
    let root_routes = Router::new()
        .route("/health-check", get(handlers::health_check))
        .route("/openapi.json", get(handlers::openapi::get))
        // The same API described from this server's own route table.
        .route("/openapi.rs.json", get(handlers::openapi::generated));

    // Transaction routes (Go-compatible)
    // Go DefraDB:
    //   POST /tx - begin transaction (query param: ?read_only=true)
    //   POST /tx/{id} - commit transaction
    //   DELETE /tx/{id} - discard transaction
    let tx_routes = Router::new()
        .route("/", post(handlers::tx_begin))
        .route("/{id}", get(handlers::tx_outcome))
        .route("/{id}", post(handlers::tx_commit))
        .route("/{id}", delete(handlers::tx_discard));

    // Collection routes (REST API)
    // Static routes must come before parametric `{name}` routes.
    let collection_routes = Router::new()
        .route(
            "/",
            get(handlers::list_collections)
                .patch(handlers::patch_collection)
                .delete(handlers::delete_collections_by_names)
                // Merged rather than chained so the cap binds only the schema
                // POST, not the sibling patch/delete methods on this path.
                .merge(capped(
                    post(handlers::schema::add_collection),
                    limits.schema,
                )),
        )
        .route("/default", post(handlers::set_active))
        .route("/versions", delete(handlers::delete_collection_versions))
        .route("/migrations", post(handlers::lens::set_migration))
        // Go-compatible list-all-indexes route (no path param)
        .route("/indexes", get(handlers::index::go_list_all_indexes))
        .route(
            "/{name}",
            get(handlers::get_collection_doc_ids)
                .post(handlers::add_document)
                .patch(handlers::update_documents_with_filter)
                .delete(handlers::delete_documents_with_filter),
        )
        .route("/{name}/exists", get(handlers::collection_exists))
        .route("/{name}/truncate", delete(handlers::truncate_collection))
        .route("/{name}/documents/purge", delete(handlers::purge_documents))
        .route(
            "/{name}/history/prune",
            post(handlers::prune_history::prune_history),
        )
        .route("/{name}/document/{docID}", get(handlers::get_document))
        .route("/{name}/document/{docID}", patch(handlers::update_document))
        .route(
            "/{name}/document/{docID}",
            delete(handlers::delete_document),
        )
        // Go-compatible index routes (collection in path)
        .route("/{name}/indexes", get(handlers::index::go_list_indexes))
        .route("/{name}/indexes", post(handlers::index::go_create_index))
        .route(
            "/{name}/indexes/{index}",
            delete(handlers::index::go_delete_index),
        )
        // Go-compatible encrypted index routes
        .route(
            "/{name}/encrypted-indexes",
            get(handlers::encrypted_index::go_list_encrypted_indexes),
        )
        .route(
            "/{name}/encrypted-indexes",
            post(handlers::encrypted_index::go_add_encrypted_index),
        )
        .route(
            "/{name}/encrypted-indexes/{field}",
            delete(handlers::encrypted_index::go_delete_encrypted_index),
        );

    // P2P routes
    let p2p_routes = Router::new()
        .route("/info", get(handlers::p2p::get_info))
        .route("/sync/status", get(handlers::p2p::sync_status))
        .route(
            "/shareable-address",
            get(handlers::p2p::get_shareable_address),
        )
        .route("/active-peers", get(handlers::p2p::active_peers)) // Go-compatible
        .route("/connect", post(handlers::p2p::connect)) // Go-compatible
        .route("/disconnect", post(handlers::p2p::disconnect)) // Go-compatible
        .route("/peers/{peer_id}", get(handlers::p2p::peer_details))
        .route("/replicators", get(handlers::p2p::list_replicators))
        .route("/replicators", post(handlers::p2p::add_replicator))
        .route("/replicators", delete(handlers::p2p::remove_replicator))
        .route("/collections", get(handlers::p2p::list_collections))
        .route("/collections", post(handlers::p2p::add_collections))
        .route("/collections", delete(handlers::p2p::remove_collections))
        .route(
            "/collections/sync-branchable",
            post(handlers::p2p::sync_branchable),
        ) // Go-compatible
        .route(
            "/collections/sync-versions",
            post(handlers::p2p::sync_versions),
        ) // Go-compatible
        .route("/documents", get(handlers::p2p::list_documents)) // Go-compatible
        .route("/documents", post(handlers::p2p::add_documents))
        .route("/documents", delete(handlers::p2p::remove_documents))
        .route("/documents/sync", post(handlers::p2p::sync_documents)) // Go-compatible
        // Management relay: this node forwards a signed request to a P2P-only peer
        .route("/manage", post(handlers::p2p::manage))
        .route("/manage/query", post(handlers::p2p::manage_query));

    // ACP routes
    let acp_routes = Router::new()
        .route("/status", get(handlers::acp::get_status))
        .route("/document/policy", post(handlers::acp::add_policy))
        .route("/policy", get(handlers::acp::list_policies))
        .route("/policy/{id}", get(handlers::acp::get_policy))
        .route("/document/decide", post(handlers::acp::decide_doc_access))
        .route("/document/is-owner", post(handlers::acp::own_documents))
        .route(
            "/document/relationship",
            post(handlers::acp::add_doc_relationship)
                .get(handlers::acp::observe_doc_actor_relationship),
        )
        .route(
            "/document/relationships",
            post(handlers::acp::add_doc_relationships).get(handlers::acp::list_doc_relationships),
        )
        .route(
            "/document/relationship",
            delete(handlers::acp::remove_doc_relationship),
        );

    // Backup routes (POST for both to match Go DefraDB)
    let backup_routes = Router::new()
        // A chain export's body is spooled to a temporary file, never held
        // whole, and counted against the node's backup cap as an import is
        // (`defra.backup.car.incremental`, `defra.backup.car.import.size`).
        .route(
            "/export",
            post(handlers::backup::export).layer(Extension(limits.backup_import)),
        )
        .route(
            "/import",
            post(handlers::backup::import).layer(Extension(limits.backup_import)),
        );

    // Block routes
    let block_routes = Router::new()
        .route("/verify-signature", get(handlers::block::verify_signature))
        .route("/signed", get(handlers::block::signed_block));

    // Lens migration routes
    let lens_routes = Router::new()
        .route("/", post(handlers::lens::add_lens))
        .route("/", get(handlers::lens::list_lenses));

    // Batch signing routes
    let batch_routes = Router::new()
        .route("/start", post(handlers::batch::batch_start))
        .route("/sign", post(handlers::batch::batch_sign))
        .route("/verify", post(handlers::batch::batch_verify));

    // ACP node routes
    // Go DefraDB uses:
    //   GET /acp/node/status
    //   POST /acp/node/relationship
    //   DELETE /acp/node/relationship
    //   POST /acp/node/disable
    //   POST /acp/node/re-enable
    let acp_node_routes = Router::new()
        .route("/status", get(handlers::nac::get_status))
        .route("/explain", get(handlers::nac::explain_subject))
        .route("/enable", post(handlers::nac::enable))
        .route("/relationship", post(handlers::nac::go_add_relationship))
        .route("/relationships", post(handlers::nac::go_add_relationships))
        .route(
            "/source-permission",
            post(handlers::nac::change_source_permission),
        )
        .route(
            "/relationship",
            delete(handlers::nac::go_remove_relationship),
        )
        .route("/disable", post(handlers::nac::disable))
        .route("/re-enable", post(handlers::nac::re_enable));

    // ACP collection routes (collection-level NAC relationships)
    let acp_collection_routes = Router::new().route(
        "/relationship",
        post(handlers::nac::add_collection_relationship)
            .delete(handlers::nac::remove_collection_relationship),
    );

    let view_routes = Router::new()
        // A view is defined by an SDL block, which Go parses with the same
        // `ParseSDL` as a schema add (`internal/db/view.go:47` vs
        // `internal/db/collection.go:276`), so it is a schema request body.
        .route("/", capped(post(handlers::views::add_view), limits.schema))
        .route("/refresh", post(handlers::views::refresh_views));

    // Downsample history GC has no Go counterpart.
    let view_gc_routes = Router::new().route("/gc", post(handlers::views::gc_downsample_histories));

    // Versioned API routes
    let api_routes = Router::new()
        .route("/graphql/client-sign", get(crate::client_signing::upgrade))
        .route("/ccip", post(handlers::ccip::post))
        .route("/ccip/{sender}/{data}", get(handlers::ccip::get))
        // GraphQL endpoints
        .route("/graphql", post(handlers::graphql_transactional))
        .route("/graphql", get(handlers::graphql_get))
        .route("/schema", get(handlers::schema))
        .route("/version", get(handlers::version))
        .route("/actions", get(handlers::actions::list_actions))
        // Transaction endpoints
        .nest("/tx", tx_routes)
        // REST collection endpoints
        .nest("/collections", collection_routes)
        // P2P endpoints
        .nest("/p2p", p2p_routes)
        // ACP endpoints (document-level access control)
        .nest("/acp", acp_routes)
        // Node access control
        .nest("/acp/node", acp_node_routes)
        // Collection-level node access control
        .nest("/acp/collection", acp_collection_routes)
        // Backup endpoints
        .nest("/backup", backup_routes)
        // View endpoints
        .nest("/view", view_routes)
        .nest("/views", view_gc_routes)
        // Block endpoints
        .nest("/block", block_routes)
        // Lens migration endpoints
        .nest("/lens", lens_routes)
        // Batch signing endpoints
        .nest("/batch", batch_routes)
        // Go-compatible list-all encrypted indexes
        .route(
            "/encrypted-indexes",
            get(handlers::encrypted_index::go_list_all_encrypted_indexes),
        )
        // Event bus SSE endpoint
        .route("/events", get(handlers::events::events_sse))
        // Debug endpoints
        .route("/debug/dump", get(handlers::utility::dump))
        // Utility endpoints (Go-compatible)
        .route("/purge", post(handlers::utility::purge))
        .route("/storage/stats", get(handlers::storage_stats::get))
        .route(
            "/storage/backups",
            post(handlers::storage_backups::create).get(handlers::storage_backups::list),
        )
        .route(
            "/storage/backups/purge",
            post(handlers::storage_backups::purge),
        )
        .route("/node/options", get(handlers::utility::get_node_options))
        .route("/node/identity", get(handlers::utility::get_node_identity))
        .layer(tower::util::MapRequestLayer::new(
            normalize_json_content_type,
        ))
        .with_state(state);

    crate::go_paths::API_PREFIXES
        .iter()
        .fold(root_routes, |router, prefix| {
            router.nest(prefix, api_routes.clone())
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::{
        FailingMockP2POperations, MockClient, MockP2POperations, MockQueryExecutor,
        MockRestOperations,
    };
    use crate::router::{
        ManageRequester, P2POperations, P2PResult, P2pDocumentInfo, P2pDocumentRequest,
        RemoteManageOp, RemoteManageQueryOp, RemoteManageQueryResult, ReplicatorInfo,
    };
    use axum::{
        body::{to_bytes, Body},
        http::{Method, Request, StatusCode},
    };
    use regolith::sync::Notify;
    use std::time::Duration;
    use tower::ServiceExt;

    #[test]
    fn json_separator_normalization_keeps_quoted_parameter_bytes() {
        let request = Request::post("/api/v0/graphql")
            .header(
                "content-type",
                "Application/JSON \t; note=\"one ; two\"; charset=utf-8",
            )
            .body(Body::empty())
            .unwrap();
        let normalized = normalize_json_content_type(request);
        assert_eq!(
            normalized.headers()["content-type"],
            r#"Application/JSON; note="one ; two"; charset=utf-8"#
        );
    }

    struct BlockingAddCollectionsP2P {
        started: Arc<Notify>,
        release: Arc<Notify>,
    }

    #[async_trait::async_trait]
    impl P2POperations for BlockingAddCollectionsP2P {
        async fn local_peer_id(&self) -> P2PResult<String> {
            Ok("blocking-peer".into())
        }

        async fn listen_addresses(&self) -> P2PResult<Vec<String>> {
            Ok(vec![])
        }

        async fn connected_peers(&self) -> P2PResult<Vec<String>> {
            Ok(vec![])
        }

        async fn connect_peer(&self, _addr: &str) -> P2PResult<()> {
            Ok(())
        }

        async fn disconnect_peer(&self, _addr: &str) -> P2PResult<()> {
            Ok(())
        }

        async fn get_replicators(&self) -> P2PResult<Vec<ReplicatorInfo>> {
            Ok(vec![])
        }

        async fn add_replicator(
            &self,
            _collections: Vec<String>,
            _addr: Option<&str>,
            _filters: crate::router::ReplicationFilters,
            _explicit_replay_capabilities: Vec<crate::router::ExplicitReplayCapabilityInput>,
            _expected_authorizer_did: Option<&str>,
        ) -> P2PResult<()> {
            Ok(())
        }

        async fn remove_replicator(
            &self,
            _collections: Vec<String>,
            _addr: Option<&str>,
        ) -> P2PResult<()> {
            Ok(())
        }

        async fn get_collections(&self) -> P2PResult<Vec<String>> {
            Ok(vec![])
        }

        async fn add_collections(&self, _collections: Vec<String>) -> P2PResult<()> {
            self.started.notify_one();
            self.release.notified().await;
            Ok(())
        }

        async fn remove_collections(&self, _collections: Vec<String>) -> P2PResult<()> {
            Ok(())
        }

        async fn get_documents(&self) -> P2PResult<Vec<P2pDocumentInfo>> {
            Ok(vec![])
        }

        async fn add_documents(&self, _docs: Vec<P2pDocumentRequest>) -> P2PResult<()> {
            Ok(())
        }

        async fn remove_documents(&self, _docs: Vec<P2pDocumentRequest>) -> P2PResult<()> {
            Ok(())
        }

        async fn sync_documents(
            &self,
            _collection_name: &str,
            _doc_ids: Vec<String>,
            _timeout: Option<std::time::Duration>,
        ) -> P2PResult<()> {
            Ok(())
        }

        async fn sync_branchable_collection(&self, _collection_id: &str) -> P2PResult<()> {
            Ok(())
        }

        async fn sync_collection_versions(&self, _version_ids: Vec<String>) -> P2PResult<()> {
            Ok(())
        }
    }

    async fn status_for(path: &str) -> axum::http::StatusCode {
        let router = create_router(Arc::new(MockQueryExecutor::new()), edge::testing::edge());
        router
            .oneshot(
                Request::builder()
                    .uri(path)
                    .body(Body::empty())
                    .expect("request should build"),
            )
            .await
            .expect("router should respond")
            .status()
    }

    async fn status_for_p2p_request(method: Method, path: &str, body: &'static str) -> StatusCode {
        let executor = Arc::new(MockQueryExecutor::new()) as Arc<dyn QueryExecutor>;
        let p2p = Arc::new(FailingMockP2POperations::new("injected p2p failure"))
            as Arc<dyn P2POperations>;
        let state = AppStateBuilder::new(executor, edge::testing::edge())
            .with_p2p(p2p)
            .build();
        let router = create_router_with_state(state);
        router
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .expect("request should build"),
            )
            .await
            .expect("router should respond")
            .status()
    }

    #[nuclei::test]
    async fn version_route_resolves_under_v0_and_v1() {
        assert_eq!(
            status_for("/api/v0/version").await,
            axum::http::StatusCode::OK
        );
        assert_eq!(
            status_for("/api/v1/version").await,
            axum::http::StatusCode::OK
        );
    }

    #[nuclei::test]
    async fn v0_and_v1_resolve_same_route_set() {
        for path in [
            "/graphql",
            "/schema",
            "/collections",
            "/p2p/info",
            "/acp/status",
            "/collections/indexes",
            "/encrypted-indexes",
            "/node/identity",
        ] {
            let v0_status = status_for(&format!("/api/v0{path}")).await;
            let v1_status = status_for(&format!("/api/v1{path}")).await;
            assert_ne!(v0_status, axum::http::StatusCode::NOT_FOUND);
            assert_eq!(v1_status, v0_status, "route mismatch for {path}");
        }
    }

    #[nuclei::test]
    async fn collection_doc_ids_route_is_available_with_rest() {
        let executor = Arc::new(MockQueryExecutor::new()) as Arc<dyn QueryExecutor>;
        let rest = Arc::new(MockRestOperations::new()) as Arc<dyn RestOperations>;
        let router = create_router_with_rest(executor, rest, edge::testing::edge());

        for path in ["/api/v0/collections/Users", "/api/v1/collections/Users"] {
            let response = router
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(path)
                        .body(Body::empty())
                        .expect("request should build"),
                )
                .await
                .expect("router should respond");

            assert_eq!(response.status(), axum::http::StatusCode::OK);
        }
    }

    #[nuclei::test]
    async fn p2p_peer_details_route_returns_one_peer() {
        let executor = Arc::new(MockQueryExecutor::new()) as Arc<dyn QueryExecutor>;
        let p2p = Arc::new(
            MockP2POperations::new()
                .with_peer("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"),
        ) as Arc<dyn P2POperations>;
        let router = create_router_with_state(
            AppStateBuilder::new(executor, edge::testing::edge())
                .with_p2p(p2p)
                .build(),
        );
        let get = |uri: &'static str| {
            router.clone().oneshot(
                Request::builder()
                    .uri(uri)
                    .body(Body::empty())
                    .expect("request should build"),
            )
        };

        let response = get(
            "/api/v1/p2p/peers/d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(
            body["peer_id"],
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
        );
        assert_eq!(body["connected"], true);

        let response = get(
            "/api/v0/p2p/peers/%20d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[nuclei::test]
    async fn p2p_collection_add_does_not_ack_when_operation_fails() {
        let status =
            status_for_p2p_request(Method::POST, "/api/v0/p2p/collections", r#"["Users"]"#).await;

        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[nuclei::test]
    async fn p2p_disconnect_removes_connected_peer() {
        let executor = Arc::new(MockQueryExecutor::new()) as Arc<dyn QueryExecutor>;
        let p2p = Arc::new(
            MockP2POperations::new()
                .with_peer("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"),
        );
        let state = AppStateBuilder::new(executor, edge::testing::edge())
            .with_p2p(p2p.clone())
            .build();
        let router = create_router_with_state(state);

        let response = router
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v0/p2p/disconnect")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"["d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a@127.0.0.1:9000"]"#,
                    ))
                    .expect("request should build"),
            )
            .await
            .expect("router should respond");

        assert_eq!(response.status(), StatusCode::OK);
        assert!(p2p.connected_peers().await.unwrap().is_empty());
    }

    #[nuclei::test]
    async fn document_acp_decide_route_returns_decision() {
        let executor = Arc::new(MockQueryExecutor::new()) as Arc<dyn QueryExecutor>;
        let client = Arc::new(MockClient::new().with_allowed(false)) as Arc<dyn db::Client>;
        let state = AppStateBuilder::new(executor, edge::testing::edge())
            .with_client(client)
            .build();
        let router = create_router_with_state(state);

        let response = router
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v0/acp/document/decide")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{
                            "actor":"did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK",
                            "permission":"read",
                            "policy_id":"policy",
                            "resource_name":"resource",
                            "doc_id":"doc"
                        }"#,
                    ))
                    .expect("request should build"),
            )
            .await
            .expect("router should respond");

        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("response body should be readable");
        assert_eq!(&body[..], br#"{"allowed":false}"#);
    }

    #[nuclei::test]
    async fn p2p_collection_add_waits_for_operation_before_ack() {
        let executor = Arc::new(MockQueryExecutor::new()) as Arc<dyn QueryExecutor>;
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let p2p = Arc::new(BlockingAddCollectionsP2P {
            started: Arc::clone(&started),
            release: Arc::clone(&release),
        }) as Arc<dyn P2POperations>;
        let state = AppStateBuilder::new(executor, edge::testing::edge())
            .with_p2p(p2p)
            .build();
        let router = create_router_with_state(state);

        let response_task = nuclei::spawn(
            router.oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v0/p2p/collections")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"["Users"]"#))
                    .expect("request should build"),
            ),
        );

        nuclei::time::timeout(Duration::from_secs(10), started.notified())
            .await
            .expect("P2P operation should start");
        assert!(
            !response_task.is_finished(),
            "handler responded before P2P operation completed"
        );

        release.notify_one();
        let response = response_task
            .join()
            .await
            .expect("router task should join")
            .expect("router should respond");
        assert_eq!(response.status(), StatusCode::OK);
    }

    struct DenyingManageRequester;

    #[async_trait::async_trait]
    impl ManageRequester for DenyingManageRequester {
        async fn manage(
            &self,
            _target_addr: &str,
            _auth_token: Vec<u8>,
            _op: RemoteManageOp,
        ) -> defra_p2p_adapter::Result<()> {
            Err(defra_p2p_adapter::Error::Management(
                "unauthorized".to_owned(),
            ))
        }

        async fn manage_query(
            &self,
            _target_addr: &str,
            _auth_token: Vec<u8>,
            _op: RemoteManageQueryOp,
        ) -> defra_p2p_adapter::Result<RemoteManageQueryResult> {
            Err(defra_p2p_adapter::Error::Management(
                "unauthorized".to_owned(),
            ))
        }
    }

    async fn manage_status_with_state(state: AppState, body: &'static str) -> StatusCode {
        let router = create_router_with_state(state);
        router
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v0/p2p/manage")
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .expect("request should build"),
            )
            .await
            .expect("router should respond")
            .status()
    }

    #[nuclei::test]
    async fn p2p_manage_returns_service_unavailable_when_unset() {
        let executor = Arc::new(MockQueryExecutor::new()) as Arc<dyn QueryExecutor>;
        let state = AppStateBuilder::new(executor, edge::testing::edge()).build();
        let body = r#"{"Target":"addr","AuthToken":"tok","Op":{"Kind":"CollectionAdd","collection_ids":["Users"]}}"#;
        assert_eq!(
            manage_status_with_state(state, body).await,
            StatusCode::SERVICE_UNAVAILABLE
        );
    }

    #[nuclei::test]
    async fn p2p_manage_maps_unauthorized_to_forbidden() {
        let executor = Arc::new(MockQueryExecutor::new()) as Arc<dyn QueryExecutor>;
        let manage = Arc::new(DenyingManageRequester) as Arc<dyn ManageRequester>;
        let state = AppStateBuilder::new(executor, edge::testing::edge())
            .with_manage(manage)
            .build();
        let body = r#"{"Target":"addr","AuthToken":"tok","Op":{"Kind":"CollectionAdd","collection_ids":["Users"]}}"#;
        assert_eq!(
            manage_status_with_state(state, body).await,
            StatusCode::FORBIDDEN
        );
    }

    #[nuclei::test]
    async fn p2p_replicator_add_does_not_ack_when_operation_fails() {
        let status = status_for_p2p_request(
            Method::POST,
            "/api/v0/p2p/replicators",
            r#"{"Collections":["Users"]}"#,
        )
        .await;

        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[nuclei::test]
    async fn p2p_replicator_delete_without_collections_reaches_backend() {
        let status = status_for_p2p_request(
            Method::DELETE,
            "/api/v0/p2p/replicators",
            r#"{"ID":"peer"}"#,
        )
        .await;

        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
}
