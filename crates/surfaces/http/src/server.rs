//! HTTP server configuration and startup.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::DefaultBodyLimit;
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Json};
use axum::Router;
use edge::Edge;
use nuclei::net::TcpListener;
use tower::limit::ConcurrencyLimitLayer;
use tower::Layer;
use tower_http::cors::CorsLayer;
use tower_http::normalize_path::NormalizePathLayer;
use tower_http::trace::TraceLayer;

use query::executor::QueryExecutor;
use query::rest::RestOperations;
use query::txn::WriteOutcome;
use query::QueryLimits;
use serde_json::Map;

use crate::error::Result;
use crate::router::{
    create_router_with_state_and_body_limits, AppState, AppStateBuilder, BackupOperations,
    BlockOperations, BodyLimits, CollectionLookup, CollectionManagementOperations,
    CollectionOperations, DocumentAcpOperations, DumpOperations, EncryptedIndexOperations,
    IndexOperations, ManageRequester, NodeAcpOperations, P2POperations, PurgeOperations,
    ViewOperations,
};

/// Default cap on an inline backup import body (100 MiB).
///
/// Replaces a hardcoded check that used to live in the import handler, where
/// it silently overrode the flag: `0` did not mean unlimited, and a larger
/// flag value could not raise the bound.
pub const DEFAULT_MAX_BACKUP_SIZE: u64 = 100 * 1024 * 1024;

/// Default server-side bound on waiting for a transaction commit: disabled.
pub const DEFAULT_COMMIT_TIMEOUT_MS: u64 = 0;

/// Server configuration options.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// Address to bind to (default: 127.0.0.1:9181).
    pub address: SocketAddr,
    /// Allowed CORS origins. Supports "*" for all origins (matches Go DefraDB).
    /// Empty vec = no CORS headers (browsers block cross-origin requests).
    pub allowed_origins: Vec<String>,
    /// Max request body size in bytes (0 = unlimited).
    pub max_body_size: u64,
    /// Max schema request body size in bytes (0 = unlimited).
    pub max_schema_size: u64,
    /// Max backup import body size in bytes (0 = unlimited).
    ///
    /// Defaults to 100 MiB rather than 0. Unlike Go, whose import reads from a
    /// server-side filepath and has no request body to bound
    /// (`http/handler_store.go:38-51`), ours uploads the backup inline, so this
    /// is the only thing standing between an import and unbounded buffering.
    pub max_backup_size: u64,
    /// Disable signing of commits, even when a node identity is configured.
    /// Mirrors Go's `datastore.nosigning` (`cli/start.go:194`).
    pub no_signing: bool,
    /// Request timeout in seconds (0 = no timeout).
    pub request_timeout: u64,
    /// Bound on waiting for an explicit transaction commit in milliseconds
    /// (0 = no bound). A commit still running when the bound passes keeps
    /// running; the client is told its outcome is unknown.
    pub commit_timeout_ms: u64,
    /// Max concurrent requests (0 = unlimited).
    pub max_concurrent_requests: usize,
    /// Maximum retries after an auto-commit transaction conflict.
    /// GraphQL parsing and filter evaluation limits.
    pub query_limits: QueryLimits,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            address: SocketAddr::from(([127, 0, 0, 1], 9181)),
            allowed_origins: Vec::new(),
            max_body_size: 0,
            max_schema_size: 0,
            max_backup_size: DEFAULT_MAX_BACKUP_SIZE,
            no_signing: false,
            request_timeout: 300,
            commit_timeout_ms: DEFAULT_COMMIT_TIMEOUT_MS,
            max_concurrent_requests: 1000,
            query_limits: QueryLimits::default(),
        }
    }
}

/// Application-owned wrapping of the complete serving router. The callback
/// runs once per router construction, after native and extra routes are merged,
/// including the native fallback. Its body is trusted application code.
pub type RouterTransform = Arc<dyn Fn(Router) -> Router + Send + Sync>;

/// Whether the request is an explicit transaction commit.
fn is_commit_request(request: &axum::extract::Request) -> bool {
    if request.method() != Method::POST {
        return false;
    }
    crate::go_paths::API_PREFIXES.iter().any(|prefix| {
        let Some(path) = request.uri().path().strip_prefix(prefix) else {
            return false;
        };
        matches!(
            path.split('/').collect::<Vec<_>>().as_slice(),
            ["", "tx", _]
        )
    })
}

/// Whether a request may commit, so that a node stopping while it runs
/// cannot say what it did: any unsafe method, and a GraphQL GET whose
/// operation is a mutation, which `graphql_get` runs as a POST would. Only
/// a GET whose query names `mutation` is parsed.
fn may_commit(request: &axum::extract::Request, limits: QueryLimits) -> bool {
    if !request.method().is_safe() {
        return true;
    }
    let graphql = crate::go_paths::API_PREFIXES
        .iter()
        .any(|prefix| request.uri().path().strip_prefix(prefix) == Some("/graphql"));
    graphql
        && request.method() == Method::GET
        && axum::extract::Query::<crate::handlers::GraphqlQueryParams>::try_from_uri(request.uri())
            .is_ok_and(|axum::extract::Query(params)| {
                params.query.contains("mutation")
                    && crate::handlers::graphql::graphql_is_write(
                        &params.query,
                        params.operation_name.as_deref(),
                        limits,
                    )
            })
}

/// HTTP server for DefraDB.
pub struct Server {
    config: ServerConfig,
    tls: Option<crate::TlsConfig>,
    executor: Arc<dyn QueryExecutor>,
    /// The network runtime the server's requests run on.
    edge: Edge,
    /// The worker pool its data-path routes run on.
    pool: Option<workers::Pool>,
    /// The document ACP is the node's own store: its routes run on the pool.
    local_acp: bool,
    rest: Option<Arc<dyn RestOperations>>,
    p2p: Option<Arc<dyn P2POperations>>,
    manage: Option<Arc<dyn ManageRequester>>,
    index: Option<Arc<dyn IndexOperations>>,
    encrypted_index: Option<Arc<dyn EncryptedIndexOperations>>,
    backup: Option<Arc<dyn BackupOperations>>,
    storage_stats: Option<Arc<crate::handlers::storage_stats::StorageStatsScans>>,
    block: Option<Arc<dyn BlockOperations>>,
    schema: Option<Arc<dyn CollectionOperations>>,
    nac: Option<Arc<dyn NodeAcpOperations>>,
    collection_mgmt: Option<Arc<dyn CollectionManagementOperations>>,
    collection_lookup: Option<Arc<dyn CollectionLookup>>,
    doc_acp: Option<Arc<dyn DocumentAcpOperations>>,
    view: Option<Arc<dyn ViewOperations>>,
    dump: Option<Arc<dyn DumpOperations>>,
    purge: Option<Arc<dyn PurgeOperations>>,
    event_bus: Option<Arc<dyn events::Bus>>,
    node_options: Option<Arc<Map<String, serde_json::Value>>>,
    node_identity_did: Option<String>,
    dev_mode: bool,
    extra_routes: Option<Router>,
    authenticated_routes: Option<Router>,
    router_transform: Option<RouterTransform>,
}

/// Serves `router`, which is not a [`Server`]'s (a test fixture), on a bound
/// listener, its connections on `edge`.
pub async fn serve_router(
    listener: std::net::TcpListener,
    router: Router,
    edge: Edge,
) -> std::io::Result<()> {
    net::server::serve(TcpListener::new(listener)?, None, router, edge).await
}

impl Server {
    /// Create a new server with the given executor, running on `edge`.
    pub fn new<E>(executor: E, edge: Edge) -> Self
    where
        E: QueryExecutor + 'static,
    {
        Self::from_arc_with_config(Arc::new(executor), ServerConfig::default(), edge)
    }

    /// Create a server with custom configuration.
    pub fn with_config<E>(executor: E, config: ServerConfig, edge: Edge) -> Self
    where
        E: QueryExecutor + 'static,
    {
        Self::from_arc_with_config(Arc::new(executor), config, edge)
    }

    /// Create a server from an Arc'd executor.
    pub fn from_arc(executor: Arc<dyn QueryExecutor>, edge: Edge) -> Self {
        Self::from_arc_with_config(executor, ServerConfig::default(), edge)
    }

    /// Create a server from an Arc'd executor with custom configuration.
    pub fn from_arc_with_config(
        executor: Arc<dyn QueryExecutor>,
        config: ServerConfig,
        edge: Edge,
    ) -> Self {
        Self {
            config,
            tls: None,
            executor,
            edge,
            pool: None,
            local_acp: false,
            rest: None,
            p2p: None,
            manage: None,
            index: None,
            encrypted_index: None,
            backup: None,
            storage_stats: None,
            block: None,
            schema: None,
            nac: None,
            collection_mgmt: None,
            collection_lookup: None,
            doc_acp: None,
            view: None,
            dump: None,
            purge: None,
            event_bus: None,
            node_options: None,
            node_identity_did: None,
            dev_mode: false,
            extra_routes: None,
            authenticated_routes: None,
            router_transform: None,
        }
    }

    /// Serve `routes` beside the API's own.
    /// Application routes whose optional credentials are verified by this node.
    pub fn with_authenticated_routes(mut self, routes: Router) -> Self {
        self.authenticated_routes = Some(routes);
        self
    }

    pub fn with_extra_routes(mut self, routes: Router) -> Self {
        self.extra_routes = Some(routes);
        self
    }

    /// Wrap the complete router, including native authentication, extra routes
    /// and the normalized fallback. The same composition serves HTTP and TLS.
    pub fn with_router_transform(mut self, transform: RouterTransform) -> Self {
        self.router_transform = Some(transform);
        self
    }

    /// Serve HTTPS using a previously validated certificate and private key.
    pub fn with_tls(mut self, config: crate::TlsConfig) -> Self {
        self.tls = Some(config);
        self
    }

    /// Set REST operations for collection/document endpoints.
    ///
    /// When REST operations are configured, the server enables additional endpoints:
    /// - `GET /api/v1/collections` - List all collections
    /// - `POST /api/v1/collections/{name}` - Create document(s)
    /// - `GET /api/v1/collections/{name}` - List collection document IDs
    /// - `PATCH /api/v1/collections/{name}` - Update documents matching a filter
    /// - `DELETE /api/v1/collections/{name}` - Delete documents matching a filter
    /// - `GET /api/v1/collections/{name}/document/{docID}` - Get document
    /// - `PATCH /api/v1/collections/{name}/document/{docID}` - Update document
    /// - `DELETE /api/v1/collections/{name}/document/{docID}` - Delete document
    pub fn with_rest<R: RestOperations + 'static>(mut self, rest: R) -> Self {
        self.rest = Some(Arc::new(rest));
        self
    }

    /// Set REST operations from an Arc.
    pub fn with_rest_arc(mut self, rest: Arc<dyn RestOperations>) -> Self {
        self.rest = Some(rest);
        self
    }

    /// Set P2P operations for peer-to-peer networking endpoints.
    ///
    /// When P2P operations are configured, the server enables additional endpoints:
    /// - `GET /api/v0/p2p/info` - Get P2P node info (peer ID, addresses)
    /// - `GET /api/v0/p2p/shareable-address` - Get the single best shareable P2P address
    /// - `GET /api/v0/p2p/active-peers` - List connected peers
    /// - `POST /api/v0/p2p/connect` - Connect to peers
    /// - And other P2P management endpoints
    pub fn with_p2p<P: P2POperations + 'static>(mut self, p2p: P) -> Self {
        self.p2p = Some(Arc::new(p2p));
        self
    }

    /// Set P2P operations from an Arc.
    pub fn with_p2p_arc(mut self, p2p: Arc<dyn P2POperations>) -> Self {
        self.p2p = Some(p2p);
        self
    }

    /// Set the outbound management requester from an Arc.
    ///
    /// When configured, the server can relay management requests to P2P-only
    /// peers on behalf of HTTP callers.
    pub fn with_manage_arc(mut self, manage: Arc<dyn ManageRequester>) -> Self {
        self.manage = Some(manage);
        self
    }

    /// Set index operations from an Arc.
    pub fn with_index_arc(mut self, index: Arc<dyn IndexOperations>) -> Self {
        self.index = Some(index);
        self
    }

    /// Set encrypted index operations from an Arc.
    pub fn with_encrypted_index_arc(
        mut self,
        encrypted_index: Arc<dyn EncryptedIndexOperations>,
    ) -> Self {
        self.encrypted_index = Some(encrypted_index);
        self
    }

    /// Serve storage statistics from the node's open database.
    pub fn with_storage_stats<S>(mut self, database: Arc<db::DB<S>>) -> Self
    where
        S: storage::corekv::Store + 'static,
    {
        self.storage_stats = Some(Arc::new(
            crate::handlers::storage_stats::StorageStatsScans::new(database),
        ));
        self
    }

    /// Set backup operations from an Arc.
    pub fn with_backup_arc(mut self, backup: Arc<dyn BackupOperations>) -> Self {
        self.backup = Some(backup);
        self
    }

    /// Set block operations from an Arc.
    pub fn with_block_arc(mut self, block: Arc<dyn BlockOperations>) -> Self {
        self.block = Some(block);
        self
    }

    /// Set schema operations for schema management endpoints.
    ///
    /// When schema operations are configured, the server enables:
    /// - `POST /api/v0/collections` - Add schema from SDL
    pub fn with_schema<S: CollectionOperations + 'static>(mut self, schema: S) -> Self {
        self.schema = Some(Arc::new(schema));
        self
    }

    /// Set schema operations from an Arc.
    pub fn with_schema_arc(mut self, schema: Arc<dyn CollectionOperations>) -> Self {
        self.schema = Some(schema);
        self
    }

    /// Set NAC (Node Access Control) operations from an Arc.
    pub fn with_nac_arc(mut self, nac: Arc<dyn NodeAcpOperations>) -> Self {
        self.nac = Some(nac);
        self
    }

    /// Set document ACP operations from an Arc.
    pub fn with_doc_acp_arc(mut self, doc_acp: Arc<dyn DocumentAcpOperations>) -> Self {
        self.doc_acp = Some(doc_acp);
        self
    }

    /// Set collection management operations from an Arc.
    pub fn with_collection_mgmt_arc(
        mut self,
        collection_mgmt: Arc<dyn CollectionManagementOperations>,
    ) -> Self {
        self.collection_mgmt = Some(collection_mgmt);
        self
    }

    /// Set the collection lookup the event stream uses, for a host without the management routes.
    pub fn with_collection_lookup_arc(
        mut self,
        collection_lookup: Arc<dyn CollectionLookup>,
    ) -> Self {
        self.collection_lookup = Some(collection_lookup);
        self
    }

    /// Set view operations from an Arc.
    pub fn with_view_arc(mut self, view: Arc<dyn ViewOperations>) -> Self {
        self.view = Some(view);
        self
    }

    /// Set dump operations from an Arc.
    pub fn with_dump_arc(mut self, dump: Arc<dyn DumpOperations>) -> Self {
        self.dump = Some(dump);
        self
    }

    /// Set what `/purge` asks to wipe and restart the node. Without it the
    /// route answers 501.
    pub fn with_purge_arc(mut self, purge: Arc<dyn PurgeOperations>) -> Self {
        self.purge = Some(purge);
        self
    }

    /// Set event bus for GraphQL subscriptions.
    ///
    /// When an event bus is configured, the server enables WebSocket
    /// subscriptions at `/api/v0/graphql/ws`. Without an event bus,
    /// subscription requests will receive an error.
    pub fn with_event_bus_arc(mut self, bus: Arc<dyn events::Bus>) -> Self {
        self.event_bus = Some(bus);
        self
    }

    /// Run the data-path routes (collections, indexes, schema, views, lens,
    /// backups, blocks, node ACP) on `pool`, the database's worker pool, when
    /// it has one.
    pub fn with_pool(mut self, pool: Option<workers::Pool>) -> Self {
        self.pool = pool;
        self
    }

    /// The document ACP is the node's own store: its routes run on the pool
    /// too.
    pub fn with_local_acp(mut self) -> Self {
        self.local_acp = true;
        self
    }

    /// Set the effective node configuration exposed by `/node/options`.
    pub fn with_node_options(mut self, options: Map<String, serde_json::Value>) -> Self {
        self.node_options = Some(Arc::new(options));
        self
    }

    /// Set the node identity DID for signing config fallback.
    pub fn with_node_identity_did(mut self, did: String) -> Self {
        self.node_identity_did = Some(did);
        self
    }

    /// Enable development mode (allows purge and other dev-only operations).
    pub fn with_dev_mode(mut self, dev_mode: bool) -> Self {
        self.dev_mode = dev_mode;
        self
    }

    /// Set GraphQL parsing and filter evaluation limits.
    pub fn with_query_limits(mut self, limits: QueryLimits) -> Self {
        self.config.query_limits = limits;
        self
    }

    /// Assemble the router's [`AppState`] from the configured components.
    ///
    /// Separated from [`Self::router`] so tests can observe what the server
    /// actually puts into state -- notably `signing_enabled`, whose whole
    /// defect class is a value computed correctly and never consumed.
    pub(crate) fn app_state(&self) -> AppState {
        // Build state with all configured components
        let mut builder = AppStateBuilder::new(Arc::clone(&self.executor), self.edge.clone())
            .with_pool(self.pool.clone());
        if let Some(ref rest) = self.rest {
            builder = builder.with_rest(Arc::clone(rest));
        }
        if let Some(ref p2p) = self.p2p {
            builder = builder.with_p2p(Arc::clone(p2p));
        }
        if let Some(ref manage) = self.manage {
            builder = builder.with_manage(Arc::clone(manage));
        }
        if let Some(ref index) = self.index {
            builder = builder.with_index(Arc::clone(index));
        }
        if let Some(ref encrypted_index) = self.encrypted_index {
            builder = builder.with_encrypted_index(Arc::clone(encrypted_index));
        }
        if let Some(ref source) = self.storage_stats {
            builder = builder.with_storage_stats(Arc::clone(source));
        }
        if let Some(ref backup) = self.backup {
            builder = builder.with_backup(Arc::clone(backup));
        }
        if let Some(ref block) = self.block {
            builder = builder.with_block(Arc::clone(block));
        }
        if let Some(ref schema) = self.schema {
            builder = builder.with_schema(Arc::clone(schema));
        }
        if let Some(ref nac) = self.nac {
            builder = builder.with_nac(Arc::clone(nac));
        }
        if let Some(ref collection_mgmt) = self.collection_mgmt {
            builder = builder.with_collection_mgmt(Arc::clone(collection_mgmt));
        }
        if let Some(ref collection_lookup) = self.collection_lookup {
            builder = builder.with_collection_lookup(Arc::clone(collection_lookup));
        }
        if let Some(ref doc_acp) = self.doc_acp {
            builder = builder.with_doc_acp(Arc::clone(doc_acp));
        }
        if let Some(ref view) = self.view {
            builder = builder.with_view(Arc::clone(view));
        }
        if let Some(ref dump) = self.dump {
            builder = builder.with_dump(Arc::clone(dump));
        }
        if let Some(ref purge) = self.purge {
            builder = builder.with_purge(Arc::clone(purge));
        }
        if let Some(ref event_bus) = self.event_bus {
            builder = builder.with_event_bus(Arc::clone(event_bus));
        }
        if let Some(ref options) = self.node_options {
            builder = builder.with_node_options((**options).clone());
        }
        if let Some(ref did) = self.node_identity_did {
            builder = builder.with_node_identity_did(did.clone());
            builder = builder.with_signing_enabled(self.signing_enabled());
        }
        builder = builder.with_dev_mode(self.dev_mode);
        builder = builder.with_query_limits(self.config.query_limits);
        builder.build()
    }

    /// Build the router with all routes and middleware.
    ///
    /// CORS configuration matches Go DefraDB behavior:
    /// - Empty origins = no CORS headers (browsers block cross-origin requests)
    /// - "*" in origins = allow all origins
    /// - Otherwise, case-insensitive matching against configured origins
    ///
    /// Returns an error if any configured CORS origins are invalid.
    pub fn router(&self) -> Result<Router> {
        let cors = self.build_cors_layer()?;
        let state = self.app_state();
        let state_for_middleware = state.clone();
        let limits = BodyLimits {
            schema: self.route_body_limit(self.config.max_schema_size),
            backup_import: self.route_body_limit(self.config.max_backup_size),
        };
        let mut router = create_router_with_state_and_body_limits(state, limits);

        // Global auth middleware: enforces route-level permissions before handlers
        // run, and binds the caller's identity to the request task for DB-layer
        // NAC checks. Applied via route_layer so MatchedPath is available.
        router = router.route_layer(axum::middleware::from_fn_with_state(
            state_for_middleware,
            crate::auth_middleware::auth_middleware,
        ));

        // Outermost route layer: a data-path route runs whole on the worker
        // pool, its auth middleware included, so what the middleware binds to
        // the request is there when the handler reads it.
        if let Some(ref pool) = self.pool {
            let on_pool = crate::pool_layer::OnPool::new(pool.clone());
            router = router.route_layer(if self.local_acp {
                on_pool.with_local_acp()
            } else {
                on_pool
            });
        }

        // Apply global body limit (0 = unlimited)
        if self.config.max_body_size > 0 {
            router = router.layer(DefaultBodyLimit::max(self.config.max_body_size as usize));
        } else {
            router = router.layer(DefaultBodyLimit::disable());
        }

        // Every request, extra routes included, runs as a task of the server's
        // edge, admitted and counted until its handler ends, so a node's
        // shutdown drains the requests in flight and refuses new ones before
        // they write, ahead of stopping what their writes depend on (P2P's
        // durable head markers). A task, not the connection's future, with no
        // deadline of its own and inside the request timeout: a client that
        // goes away mid-request, or a request that times out, drops only its
        // wait, while the handler, and the pool work it started, run to their
        // end inside the drain. Accepted connections outlive the accept loop.
        let edge = self.edge.clone();
        let limits = self.config.query_limits;
        let admitted = axum::middleware::from_fn(
            move |request: axum::extract::Request, next: axum::middleware::Next| {
                // A read commits nothing, so a node that stops while it runs
                // has no commit to describe.
                let commits = may_commit(&request, limits);
                let handled = edge.spawn(next.run(request)).within(Duration::MAX);
                async move {
                    match handled.await {
                        Ok(response) => response,
                        // The node stopped while the request was admitted: its
                        // handler may have committed before it was cut off, so
                        // the answer to a request that can commit is
                        // indeterminate and never resent
                        // (`defra.txn.commit_outcome.no_resend`).
                        Err(edge::EdgeError::Closed) => {
                            let mut body = serde_json::json!({"error": "node is shutting down"});
                            if commits {
                                body["outcome"] = serde_json::json!(WriteOutcome::Indeterminate);
                            }
                            (StatusCode::SERVICE_UNAVAILABLE, axum::Json(body)).into_response()
                        }
                        Err(error) => {
                            tracing::error!(%error, "HTTP request task failed");
                            StatusCode::INTERNAL_SERVER_ERROR.into_response()
                        }
                    }
                }
            },
        );
        router = router.layer(admitted.clone());

        // Outside `admitted`: when the bound passes it drops only the wait on
        // the handler's task, so every step of the commit still runs.
        if self.config.commit_timeout_ms > 0 {
            let limit = Duration::from_millis(self.config.commit_timeout_ms);
            router = router.layer(axum::middleware::from_fn(
                move |request: axum::extract::Request, next: axum::middleware::Next| async move {
                    if !is_commit_request(&request) {
                        return next.run(request).await;
                    }
                    match nuclei::time::timeout(limit, next.run(request)).await {
                        Ok(response) => response,
                        Err(_) => {
                            tracing::error!(
                                commit_timeout_ms = limit.as_millis(),
                                "transaction commit exceeded its server-side bound"
                            );
                            (
                                StatusCode::SERVICE_UNAVAILABLE,
                                Json(serde_json::json!({
                                    "error": format!(
                                        "commit outcome unknown after {} milliseconds",
                                        limit.as_millis()
                                    ),
                                    // The commit runs on and may land
                                    // (`defra.txn.commit_outcome.indeterminate`).
                                    "outcome": WriteOutcome::Indeterminate,
                                })),
                            )
                                .into_response()
                        }
                    }
                },
            ));
        }

        // Apply concurrency limit (0 = unlimited)
        if self.config.max_concurrent_requests > 0 {
            router = router.layer(ConcurrencyLimitLayer::new(
                self.config.max_concurrent_requests,
            ));
        }

        // Apply request timeout (0 = no timeout)
        if self.config.request_timeout > 0 {
            let limit = Duration::from_secs(self.config.request_timeout);
            router = router.layer(axum::middleware::from_fn(
                move |request: axum::extract::Request, next: axum::middleware::Next| async move {
                    nuclei::time::timeout(limit, next.run(request))
                        .await
                        .unwrap_or_else(|_| StatusCode::REQUEST_TIMEOUT.into_response())
                },
            ));
        }

        router = router.layer(TraceLayer::new_for_http()).layer(cors);

        // Router layers run after route matching, so normalize misses through a
        // clone that already carries the complete auth and request middleware.
        let normalized = NormalizePathLayer::trim_trailing_slash().layer(router.clone());
        let mut router = router.fallback_service(normalized);
        if let Some(routes) = &self.authenticated_routes {
            router = router.merge(
                routes
                    .clone()
                    .route_layer(axum::middleware::from_fn_with_state(
                        self.app_state(),
                        crate::auth_middleware::authenticate_application,
                    ))
                    .layer(admitted.clone()),
            );
        }
        if let Some(extra) = &self.extra_routes {
            router = router.merge(extra.clone().layer(admitted.clone()));
        }
        if let Some(transform) = &self.router_transform {
            router = transform(router).layer(admitted);
        }
        Ok(router)
    }

    /// Build CORS layer matching Go DefraDB behavior.
    fn build_cors_layer(&self) -> Result<CorsLayer> {
        if self.config.allowed_origins.is_empty() {
            // No origins configured = no CORS headers (matches Go DefraDB)
            return Ok(CorsLayer::new());
        }

        // Check for wildcard (matches Go DefraDB: if "*" in origins, allow all)
        let allow_any = self.config.allowed_origins.iter().any(|o| o == "*");

        // Build CORS layer with Go DefraDB settings
        let cors = CorsLayer::new()
            // Methods matching Go DefraDB: GET, HEAD, POST, PATCH, DELETE
            .allow_methods([
                Method::GET,
                Method::HEAD,
                Method::POST,
                Method::PATCH,
                Method::DELETE,
            ])
            // Headers matching Go DefraDB: Content-Type, Authorization
            .allow_headers([header::CONTENT_TYPE, header::AUTHORIZATION])
            // MaxAge matching Go DefraDB: 300 seconds
            .max_age(Duration::from_secs(300));

        if allow_any {
            Ok(cors.allow_origin(tower_http::cors::Any))
        } else {
            // Validate and convert all origins upfront - fail fast on invalid origins
            let valid_origins = self.validate_cors_origins()?;
            Ok(cors.allow_origin(valid_origins))
        }
    }

    /// Validate CORS origins and convert to HeaderValues.
    /// Fails fast if any origin is invalid rather than silently skipping.
    fn validate_cors_origins(&self) -> Result<Vec<HeaderValue>> {
        let mut valid_origins = Vec::new();
        let mut invalid_origins = Vec::new();

        for origin in &self.config.allowed_origins {
            // Skip wildcard (handled separately)
            if origin == "*" {
                continue;
            }
            // Lowercase for case-insensitive matching (matches Go DefraDB)
            let lower = origin.to_lowercase();
            match lower.parse::<HeaderValue>() {
                Ok(hv) => valid_origins.push(hv),
                Err(_) => invalid_origins.push(origin.clone()),
            }
        }

        if !invalid_origins.is_empty() {
            let msg = format!(
                "invalid CORS origins: {:?}. Origins must be valid HTTP header values.",
                invalid_origins
            );
            tracing::error!("{}", msg);
            return Err(crate::error::HttpError::BadRequest(msg));
        }

        Ok(valid_origins)
    }

    /// Binds the configured address and serves until shutdown. Call it on
    /// the network runtime.
    pub async fn run(self) -> Result<()> {
        let listener = TcpListener::bind(self.config.address)
            .await
            .map_err(|e| self.bind_error(e))?;
        self.serve(listener).await
    }

    /// Serves on `listener`, already bound by the caller, until shutdown.
    /// Call it on the network runtime.
    pub async fn serve_on(self, listener: std::net::TcpListener) -> Result<()> {
        let listener = TcpListener::new(listener).map_err(|e| self.bind_error(e))?;
        self.serve(listener).await
    }

    async fn serve(self, listener: TcpListener) -> Result<()> {
        let router = self.router()?;
        let address = listener
            .get_ref()
            .local_addr()
            .unwrap_or(self.config.address);
        let scheme = if self.tls.is_some() { "https" } else { "http" };
        tracing::info!("Providing HTTP API at {scheme}://{address}");

        let tls = self.tls.map(|tls| tls.acceptor());
        let result = net::server::serve(listener, tls, router, self.edge).await;
        result.map_err(|e| {
            tracing::error!(error = %e, "HTTP server encountered fatal error");
            crate::error::HttpError::Internal(format!("server error: {}", e))
        })?;

        Ok(())
    }

    fn bind_error(&self, e: std::io::Error) -> crate::error::HttpError {
        let hint = match e.kind() {
            std::io::ErrorKind::AddrInUse => "port is already in use",
            std::io::ErrorKind::PermissionDenied => "permission denied (try port > 1024)",
            std::io::ErrorKind::AddrNotAvailable => "address not available on this host",
            _ => "check network configuration",
        };
        tracing::error!(
            address = %self.config.address,
            error = %e,
            hint = hint,
            "Failed to bind HTTP server"
        );
        crate::error::HttpError::Internal(format!(
            "failed to bind to {}: {} ({})",
            self.config.address, e, hint
        ))
    }

    /// Get the configured address.
    pub fn address(&self) -> SocketAddr {
        self.config.address
    }

    /// Whether commits should be signed.
    ///
    /// Signing requires a configured node identity, and `--no-signing` turns it
    /// off even when one is present. Matches Go, which keeps the identity for
    /// ACP purposes and gates only the signature
    /// (`cli/start.go:194`, `internal/db/db.go:164`).
    fn signing_enabled(&self) -> bool {
        self.node_identity_did.is_some() && !self.config.no_signing
    }

    /// Resolve a per-route body cap, clamped so it can never raise the
    /// effective cap above the global `max_body_size`.
    ///
    /// `0` means unlimited for both, matching the CLI flags' documented
    /// meaning: an unset route cap leaves the route bound only by the global
    /// limit, and an unset global limit leaves the route cap standing alone.
    fn route_body_limit(&self, route_limit: u64) -> Option<usize> {
        if route_limit == 0 {
            return None;
        }
        let effective = if self.config.max_body_size == 0 {
            route_limit
        } else {
            route_limit.min(self.config.max_body_size)
        };
        Some(effective as usize)
    }
}

#[cfg(test)]
#[path = "server_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "router_transform_tests.rs"]
mod router_transform_tests;
