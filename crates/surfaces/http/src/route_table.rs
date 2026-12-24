//! The routes the server serves, one row per method.
//!
//! Kept out of `route_permissions.rs` so the table stays one line per route:
//! formatting it as a function call explodes each row into six lines, and a
//! reviewer needs to be able to scan it for a missing route. `cargo fmt` skips
//! the table and formats everything else.

use axum::http::Method;

use crate::route_permissions::RoutePermission;

use RoutePermission::{Dynamic, Exempt, IdentityOnly};

/// One route the server serves, and what the auth middleware needs to know
/// about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    /// The Axum `MatchedPath` template, in its `/api/v0` form. Mounts are
    /// folded onto that form by `route_permissions::normalize_api_version`
    /// before lookup.
    pub path: &'static str,
    /// The method the handler is registered for, or `None` for the one route
    /// registered with `any()` (the GraphQL websocket), which takes all.
    pub method: Option<Method>,
    /// Whether the edge authenticates the caller before the handler runs.
    pub permission: RoutePermission,
    /// Whether the handler rejects a caller it cannot identify, whatever the
    /// core decides. `Dynamic` means the operation decides, not that it
    /// accepts an anonymous call, so the security block is mandatory here even
    /// where the derived one is optional.
    pub caller_required: bool,
}

impl Route {
    /// Whether this row is the lookup for `method` at its path.
    pub(crate) fn matches(&self, method: &Method) -> bool {
        self.method.as_ref().is_none_or(|own| own == method)
    }
}

// The method a row is registered for. [`ANY`] is the one route registered with
// `any()`, which takes every method. See `Route::method`.
const GET: Option<Method> = Some(Method::GET);
const POST: Option<Method> = Some(Method::POST);
const PATCH: Option<Method> = Some(Method::PATCH);
const DELETE: Option<Method> = Some(Method::DELETE);
const ANY: Option<Method> = None;

/// One row of [`ROUTES`]. `method` names the registered method, `permission`
/// whether the edge authenticates its caller.
const fn row(path: &'static str, method: Option<Method>, permission: RoutePermission) -> Route {
    Route {
        path,
        method,
        permission,
        caller_required: false,
    }
}

/// A row whose handler needs an authenticated caller.
const fn row_caller(
    path: &'static str,
    method: Option<Method>,
    permission: RoutePermission,
) -> Route {
    Route {
        path,
        method,
        permission,
        caller_required: true,
    }
}

/// Every route the server serves, one row per method, `api_routes` in
/// `router/routes.rs` order.
///
/// The server mounts `api_routes` at every prefix in
/// [`crate::go_paths::API_PREFIXES`]; the rows carry the `/api/v0` form and
/// `route_permissions::normalize_api_version` folds the other mounts onto it.
#[rustfmt::skip]
pub const ROUTES: &[Route] = &[
    // Exempt routes (no auth needed)
    row("/health-check", GET, Exempt),
    row("/openapi.json", GET, Exempt),
    row("/openapi.rs.json", GET, Exempt),
    row("/api/v0/version", GET, Exempt),
    row("/api/v0/graphql/ws", ANY, Exempt),
    row("/api/v0/batch/verify", POST, Exempt),
    // GraphQL
    row_caller("/api/v0/graphql/client-sign", GET, Dynamic),
    row("/api/v0/graphql", GET, Dynamic),
    row("/api/v0/graphql", POST, Dynamic),
    row("/api/v0/ccip", POST, Dynamic),
    row("/api/v0/ccip/{sender}/{data}", GET, Dynamic),
    row("/api/v0/events", GET, Dynamic),
    row("/api/v0/actions", GET, Dynamic),
    row("/api/v0/schema", GET, Dynamic),
    // Transactions
    row("/api/v0/tx", POST, IdentityOnly),
    row("/api/v0/tx/{id}", GET, IdentityOnly),
    row("/api/v0/tx/{id}", POST, IdentityOnly),
    row("/api/v0/tx/{id}", DELETE, IdentityOnly),
    // Collections
    row("/api/v0/collections", GET, Dynamic),
    row("/api/v0/collections", POST, Dynamic),
    row("/api/v0/collections", PATCH, Dynamic),
    row("/api/v0/collections", DELETE, Dynamic),
    row("/api/v0/collections/default", POST, Dynamic),
    row("/api/v0/collections/versions", DELETE, Dynamic),
    row("/api/v0/collections/migrations", POST, Dynamic),
    row("/api/v0/collections/indexes", GET, Dynamic),
    row("/api/v0/collections/{name}", GET, Dynamic),
    row("/api/v0/collections/{name}", POST, Dynamic),
    row("/api/v0/collections/{name}", PATCH, Dynamic),
    row("/api/v0/collections/{name}", DELETE, Dynamic),
    row("/api/v0/collections/{name}/exists", GET, Dynamic),
    row("/api/v0/collections/{name}/truncate", DELETE, Dynamic),
    row("/api/v0/collections/{name}/documents/purge", DELETE, Dynamic),
    row("/api/v0/collections/{name}/history/prune", POST, Dynamic),
    row("/api/v0/collections/{name}/document/{docID}", GET, Dynamic),
    row("/api/v0/collections/{name}/document/{docID}", PATCH, Dynamic),
    row("/api/v0/collections/{name}/document/{docID}", DELETE, Dynamic),
    row("/api/v0/collections/{name}/indexes", GET, Dynamic),
    row("/api/v0/collections/{name}/indexes", POST, Dynamic),
    row("/api/v0/collections/{name}/indexes/{index}", DELETE, Dynamic),
    row("/api/v0/collections/{name}/encrypted-indexes", GET, IdentityOnly),
    row("/api/v0/collections/{name}/encrypted-indexes", POST, IdentityOnly),
    row("/api/v0/collections/{name}/encrypted-indexes/{field}", DELETE, IdentityOnly),
    // P2P
    row("/api/v0/p2p/info", GET, Dynamic),
    row("/api/v0/p2p/sync/status", GET, Dynamic),
    row("/api/v0/p2p/shareable-address", GET, Dynamic),
    row("/api/v0/p2p/active-peers", GET, Dynamic),
    row("/api/v0/p2p/connect", POST, Dynamic),
    row("/api/v0/p2p/disconnect", POST, Dynamic),
    row("/api/v0/p2p/peers/{peer_id}", GET, Dynamic),
    row("/api/v0/p2p/replicators", GET, Dynamic),
    row("/api/v0/p2p/replicators", POST, Dynamic),
    row("/api/v0/p2p/replicators", DELETE, Dynamic),
    row("/api/v0/p2p/collections", GET, Dynamic),
    row("/api/v0/p2p/collections", POST, Dynamic),
    row("/api/v0/p2p/collections", DELETE, Dynamic),
    row("/api/v0/p2p/collections/sync-branchable", POST, Dynamic),
    row("/api/v0/p2p/collections/sync-versions", POST, Dynamic),
    row("/api/v0/p2p/documents", GET, Dynamic),
    row("/api/v0/p2p/documents", POST, Dynamic),
    row("/api/v0/p2p/documents", DELETE, Dynamic),
    row("/api/v0/p2p/documents/sync", POST, Dynamic),
    row("/api/v0/p2p/policies", GET, Dynamic),
    row("/api/v0/p2p/policies/fetch", POST, Dynamic),
    row("/api/v0/p2p/manage", POST, Dynamic),
    row("/api/v0/p2p/manage/query", POST, Dynamic),
    // ACP (Document Access Control)
    row("/api/v0/acp/document/policy", POST, Dynamic),
    row("/api/v0/acp/document/policy/signed", POST, Dynamic),
    row("/api/v0/acp/document/policy/{id}/revision", POST, Dynamic),
    row("/api/v0/acp/document/policy/{id}/revisions", GET, Dynamic),
    row("/api/v0/acp/document/policy/{id}/operations", GET, Dynamic),
    row("/api/v0/acp/document/collection/{name}/bump", POST, Dynamic),
    row(
        "/api/v0/acp/document/collection/{name}/document/{doc_id}/finalize",
        POST,
        Dynamic,
    ),
    row("/api/v0/acp/policy", GET, Dynamic),
    row("/api/v0/acp/policy/{id}", GET, Dynamic),
    row("/api/v0/acp/document/decide", POST, Dynamic),
    // Reads the documents in the caller's transaction, as a query does.
    row_caller("/api/v0/acp/document/is-owner", POST, Dynamic),
    // Decided in the core for the caller, so the handler needs one.
    row_caller("/api/v0/acp/document/relationship", GET, Dynamic),
    row("/api/v0/acp/document/relationship", POST, Dynamic),
    row("/api/v0/acp/document/relationship", DELETE, Dynamic),
    // Listing is gated by the document's owner or managers in the core, so
    // the handler needs a caller.
    row_caller("/api/v0/acp/document/relationships", GET, Dynamic),
    row("/api/v0/acp/document/relationships", POST, Dynamic),
    // ACP Node (NAC via Go-compatible /acp/node/* routes)
    row("/api/v0/acp/node/status", GET, Dynamic),
    row("/api/v0/acp/node/explain", GET, Dynamic),
    row_caller("/api/v0/acp/node/enable", POST, Dynamic),
    row("/api/v0/acp/node/relationship", POST, Dynamic),
    row("/api/v0/acp/node/relationship", DELETE, Dynamic),
    row("/api/v0/acp/node/relationships", POST, Dynamic),
    row_caller("/api/v0/acp/node/source-permission", POST, Dynamic),
    row("/api/v0/acp/node/disable", POST, Dynamic),
    row("/api/v0/acp/node/re-enable", POST, Dynamic),
    // ACP Collection (collection-level NAC relationships; an unidentified
    // caller is rejected in every node state, including under wildcard admin).
    row_caller("/api/v0/acp/collection/relationship", POST, Dynamic),
    row_caller("/api/v0/acp/collection/relationship", DELETE, Dynamic),
    // Backup
    row("/api/v0/backup/export", POST, Dynamic),
    row("/api/v0/backup/import", POST, Dynamic),
    // Block
    row("/api/v0/block/verify-signature", GET, Dynamic),
    row("/api/v0/block/signed", GET, Dynamic),
    // Lens
    row("/api/v0/lens", POST, Dynamic),
    row("/api/v0/lens", GET, Dynamic),
    // Batch signing
    row("/api/v0/batch/start", POST, Dynamic),
    row("/api/v0/batch/sign", POST, Dynamic),
    // Views
    row("/api/v0/view", POST, Dynamic),
    row("/api/v0/view/refresh", POST, Dynamic),
    // Go has no view GC route.
    row("/api/v0/views/gc", POST, Dynamic),
    // Encrypted indexes (global list)
    row("/api/v0/encrypted-indexes", GET, Dynamic),
    // Utility
    row("/api/v0/debug/dump", GET, Dynamic),
    row("/api/v0/purge", POST, Dynamic),
    // A Rust-only route: the handler asks the core for `read-document`.
    row("/api/v0/storage/stats", GET, Dynamic),
    row("/api/v0/node/options", GET, Dynamic),
    row("/api/v0/node/identity", GET, Dynamic),
];
