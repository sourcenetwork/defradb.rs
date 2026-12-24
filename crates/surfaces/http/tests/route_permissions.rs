//! The route table, which the auth middleware consults for every request to
//! decide whether to authenticate its caller.
//!
//! The table is keyed on axum's `MatchedPath`, so a route registered at a
//! second path does not inherit the first path's entry. A missing entry is not
//! a compile error and not a 404: it falls to the unknown-route default, which
//! authenticates the caller, so an exempt route missing its row answers 401 to
//! an anonymous probe. `ROUTES` is the one list, and
//! `every_registered_route_has_a_row` in the crate's own tests scans
//! `router/routes.rs` for a route registered without a row. This file proves
//! each row folds onto its `/api/v0` key under every mount, and that every row
//! resolves in the router.
mod common;

use std::collections::BTreeSet;

use axum::body::Body;
use axum::http::Method;
use axum::http::{Request, StatusCode};
use tower::ServiceExt;

use defra_http::route_permissions::{route_permission, RoutePermission, ROUTES};

#[test]
fn exempt_routes() {
    assert_eq!(
        route_permission("/health-check", &Method::GET),
        RoutePermission::Exempt
    );
    assert_eq!(
        route_permission("/openapi.json", &Method::GET),
        RoutePermission::Exempt
    );
    assert_eq!(
        route_permission("/api/v0/version", &Method::GET),
        RoutePermission::Exempt
    );
    assert_eq!(
        route_permission("/api/v0/graphql/ws", &Method::GET),
        RoutePermission::Exempt
    );
    assert_eq!(
        route_permission("/api/v0/batch/verify", &Method::POST),
        RoutePermission::Exempt
    );
}

#[test]
fn identity_only_routes() {
    assert_eq!(
        route_permission("/api/v0/tx", &Method::POST),
        RoutePermission::IdentityOnly
    );
    assert_eq!(
        route_permission("/api/v0/tx/{id}", &Method::GET),
        RoutePermission::IdentityOnly
    );
    assert_eq!(
        route_permission("/api/v0/tx/{id}", &Method::POST),
        RoutePermission::IdentityOnly
    );
    assert_eq!(
        route_permission("/api/v0/tx/{id}", &Method::DELETE),
        RoutePermission::IdentityOnly
    );
}

#[test]
fn dynamic_routes() {
    assert_eq!(
        route_permission("/api/v0/ccip", &Method::POST),
        RoutePermission::Dynamic
    );
    assert_eq!(
        route_permission("/api/v0/ccip/{sender}/{data}", &Method::GET),
        RoutePermission::Dynamic
    );
    assert_eq!(
        route_permission("/api/v0/graphql", &Method::POST),
        RoutePermission::Dynamic
    );
    assert_eq!(
        route_permission("/api/v0/acp/node/enable", &Method::POST),
        RoutePermission::Dynamic
    );
    assert_eq!(
        route_permission("/api/v0/acp/node/disable", &Method::POST),
        RoutePermission::Dynamic
    );
    assert_eq!(
        route_permission("/api/v0/acp/node/re-enable", &Method::POST),
        RoutePermission::Dynamic
    );
    assert_eq!(
        route_permission("/api/v0/batch/start", &Method::POST),
        RoutePermission::Dynamic
    );
    assert_eq!(
        route_permission("/api/v0/batch/sign", &Method::POST),
        RoutePermission::Dynamic
    );
}

#[test]
fn an_unknown_route_authenticates_its_caller() {
    assert_eq!(
        route_permission("/api/v0/unknown", &Method::GET),
        RoutePermission::Dynamic
    );
}

#[test]
fn all_registered_routes_return_expected_permission() {
    // `ROUTES` is the list; this proves every mount of it folds onto the
    // `/api/v0` row, which is what `normalize_api_version` exists for. That the
    // rows are routes the router serves is
    // `every_listed_route_resolves_in_the_router` below.
    for row in ROUTES {
        let methods = match &row.method {
            Some(method) => vec![method.clone()],
            // The one `any()` route: prove the wildcard rather than skip it.
            None => vec![Method::GET, Method::DELETE],
        };
        for method in methods {
            for candidate in mount_forms(row.path) {
                let actual = route_permission(&candidate, &method);
                assert_eq!(
                    actual, row.permission,
                    "Mismatch for {method} {candidate}: expected {:?}, got {:?}",
                    row.permission, actual
                );
            }
        }
    }
}

/// The same route as every prefix in `go_paths::API_PREFIXES` mounts it.
fn mount_forms(v0_path: &str) -> Vec<String> {
    let Some(suffix) = v0_path.strip_prefix("/api/v0") else {
        return vec![v0_path.to_string()];
    };
    defra_http::go_paths::API_PREFIXES
        .iter()
        .map(|prefix| format!("{prefix}{suffix}"))
        .collect()
}

#[test]
fn every_mount_form_uses_the_same_permission_as_v0() {
    for (v0_path, method) in [
        ("/api/v0/version", Method::GET),
        ("/api/v0/graphql", Method::POST),
        ("/api/v0/collections/{name}", Method::POST),
        ("/api/v0/p2p/replicators", Method::DELETE),
        ("/api/v0/acp/node/disable", Method::POST),
        ("/api/v0/backup/export", Method::POST),
        ("/api/v0/block/signed", Method::GET),
    ] {
        let expected = route_permission(v0_path, &method);
        for candidate in mount_forms(v0_path) {
            assert_eq!(
                route_permission(&candidate, &method),
                expected,
                "{candidate} disagrees with {v0_path} for {method}"
            );
        }
    }
}

/// Every row resolves in the router.
///
/// A row that does not is a route the generated OpenAPI document would
/// advertise and the server would answer 404 for. `TRACE` keeps the probe
/// independent of what a handler does: a registered path answers 405 for a
/// method it does not take, and only an unregistered one falls through to 404.
#[test]
fn every_listed_route_resolves_in_the_router() {
    edge::testing::edge()
        .block_on(async {
            let app = common::router();
            for row in ROUTES {
                let path = common::concrete_path(row.path);
                for candidate in mount_forms(&path) {
                    let response = app
                        .clone()
                        .oneshot(
                            Request::builder()
                                .method(Method::TRACE)
                                .uri(&candidate)
                                .body(Body::empty())
                                .unwrap(),
                        )
                        .await
                        .expect("router should respond");
                    assert_ne!(
                        response.status(),
                        StatusCode::NOT_FOUND,
                        "{candidate} is listed in ROUTES and not served"
                    );
                }
            }
        })
        .unwrap();
}

/// The permission every route was reviewed with, as an independent oracle.
///
/// `ROUTES` is the runtime authority; this list is the review record. A row
/// compared against the lookup that reads it proves nothing, so the values are
/// written out here: changing a permission, or adding or removing a row without
/// updating this list, fails, and the diff shows the change. The values below
/// were checked against the `match` this table replaced, row by row and mount by
/// mount, when the table landed.
const REVIEWED: &[(&str, &str, &str)] = &[
    ("/health-check", "GET", "exempt"),
    ("/openapi.json", "GET", "exempt"),
    ("/openapi.rs.json", "GET", "exempt"),
    ("/api/v0/version", "GET", "exempt"),
    ("/api/v0/graphql/ws", "ANY", "exempt"),
    ("/api/v0/batch/verify", "POST", "exempt"),
    ("/api/v0/graphql/client-sign", "GET", "dynamic"),
    ("/api/v0/graphql", "GET", "dynamic"),
    ("/api/v0/graphql", "POST", "dynamic"),
    ("/api/v0/ccip", "POST", "dynamic"),
    ("/api/v0/ccip/{sender}/{data}", "GET", "dynamic"),
    ("/api/v0/events", "GET", "dynamic"),
    ("/api/v0/actions", "GET", "dynamic"),
    ("/api/v0/schema", "GET", "dynamic"),
    ("/api/v0/tx", "POST", "identity-only"),
    ("/api/v0/tx/{id}", "GET", "identity-only"),
    ("/api/v0/tx/{id}", "POST", "identity-only"),
    ("/api/v0/tx/{id}", "DELETE", "identity-only"),
    ("/api/v0/collections", "GET", "dynamic"),
    ("/api/v0/collections", "POST", "dynamic"),
    ("/api/v0/collections", "PATCH", "dynamic"),
    ("/api/v0/collections", "DELETE", "dynamic"),
    ("/api/v0/collections/default", "POST", "dynamic"),
    ("/api/v0/collections/versions", "DELETE", "dynamic"),
    ("/api/v0/collections/migrations", "POST", "dynamic"),
    ("/api/v0/collections/indexes", "GET", "dynamic"),
    ("/api/v0/collections/{name}", "GET", "dynamic"),
    ("/api/v0/collections/{name}", "POST", "dynamic"),
    ("/api/v0/collections/{name}", "PATCH", "dynamic"),
    ("/api/v0/collections/{name}", "DELETE", "dynamic"),
    ("/api/v0/collections/{name}/exists", "GET", "dynamic"),
    ("/api/v0/collections/{name}/truncate", "DELETE", "dynamic"),
    (
        "/api/v0/collections/{name}/documents/purge",
        "DELETE",
        "dynamic",
    ),
    (
        "/api/v0/collections/{name}/history/prune",
        "POST",
        "dynamic",
    ),
    (
        "/api/v0/collections/{name}/document/{docID}",
        "GET",
        "dynamic",
    ),
    (
        "/api/v0/collections/{name}/document/{docID}",
        "PATCH",
        "dynamic",
    ),
    (
        "/api/v0/collections/{name}/document/{docID}",
        "DELETE",
        "dynamic",
    ),
    ("/api/v0/collections/{name}/indexes", "GET", "dynamic"),
    ("/api/v0/collections/{name}/indexes", "POST", "dynamic"),
    (
        "/api/v0/collections/{name}/indexes/{index}",
        "DELETE",
        "dynamic",
    ),
    (
        "/api/v0/collections/{name}/encrypted-indexes",
        "GET",
        "identity-only",
    ),
    (
        "/api/v0/collections/{name}/encrypted-indexes",
        "POST",
        "identity-only",
    ),
    (
        "/api/v0/collections/{name}/encrypted-indexes/{field}",
        "DELETE",
        "identity-only",
    ),
    ("/api/v0/p2p/info", "GET", "dynamic"),
    ("/api/v0/p2p/sync/status", "GET", "dynamic"),
    ("/api/v0/p2p/shareable-address", "GET", "dynamic"),
    ("/api/v0/p2p/active-peers", "GET", "dynamic"),
    ("/api/v0/p2p/connect", "POST", "dynamic"),
    ("/api/v0/p2p/disconnect", "POST", "dynamic"),
    ("/api/v0/p2p/peers/{peer_id}", "GET", "dynamic"),
    ("/api/v0/p2p/replicators", "GET", "dynamic"),
    ("/api/v0/p2p/replicators", "POST", "dynamic"),
    ("/api/v0/p2p/replicators", "DELETE", "dynamic"),
    ("/api/v0/p2p/collections", "GET", "dynamic"),
    ("/api/v0/p2p/collections", "POST", "dynamic"),
    ("/api/v0/p2p/collections", "DELETE", "dynamic"),
    ("/api/v0/p2p/collections/sync-branchable", "POST", "dynamic"),
    ("/api/v0/p2p/collections/sync-versions", "POST", "dynamic"),
    ("/api/v0/p2p/documents", "GET", "dynamic"),
    ("/api/v0/p2p/documents", "POST", "dynamic"),
    ("/api/v0/p2p/documents", "DELETE", "dynamic"),
    ("/api/v0/p2p/documents/sync", "POST", "dynamic"),
    ("/api/v0/p2p/policies", "GET", "dynamic"),
    ("/api/v0/p2p/policies/fetch", "POST", "dynamic"),
    ("/api/v0/p2p/manage", "POST", "dynamic"),
    ("/api/v0/p2p/manage/query", "POST", "dynamic"),
    ("/api/v0/acp/document/policy", "POST", "dynamic"),
    ("/api/v0/acp/document/policy/signed", "POST", "dynamic"),
    (
        "/api/v0/acp/document/policy/{id}/revision",
        "POST",
        "dynamic",
    ),
    (
        "/api/v0/acp/document/policy/{id}/revisions",
        "GET",
        "dynamic",
    ),
    (
        "/api/v0/acp/document/policy/{id}/operations",
        "GET",
        "dynamic",
    ),
    (
        "/api/v0/acp/document/collection/{name}/bump",
        "POST",
        "dynamic",
    ),
    (
        "/api/v0/acp/document/collection/{name}/document/{doc_id}/finalize",
        "POST",
        "dynamic",
    ),
    ("/api/v0/acp/policy", "GET", "dynamic"),
    ("/api/v0/acp/policy/{id}", "GET", "dynamic"),
    ("/api/v0/acp/document/decide", "POST", "dynamic"),
    ("/api/v0/acp/document/is-owner", "POST", "dynamic"),
    ("/api/v0/acp/document/relationship", "GET", "dynamic"),
    ("/api/v0/acp/document/relationship", "POST", "dynamic"),
    ("/api/v0/acp/document/relationship", "DELETE", "dynamic"),
    ("/api/v0/acp/document/relationships", "GET", "dynamic"),
    ("/api/v0/acp/document/relationships", "POST", "dynamic"),
    ("/api/v0/acp/node/status", "GET", "dynamic"),
    ("/api/v0/acp/node/explain", "GET", "dynamic"),
    ("/api/v0/acp/node/enable", "POST", "dynamic"),
    ("/api/v0/acp/node/relationship", "POST", "dynamic"),
    ("/api/v0/acp/node/relationship", "DELETE", "dynamic"),
    ("/api/v0/acp/node/relationships", "POST", "dynamic"),
    ("/api/v0/acp/node/source-permission", "POST", "dynamic"),
    ("/api/v0/acp/node/disable", "POST", "dynamic"),
    ("/api/v0/acp/node/re-enable", "POST", "dynamic"),
    ("/api/v0/acp/collection/relationship", "POST", "dynamic"),
    ("/api/v0/acp/collection/relationship", "DELETE", "dynamic"),
    ("/api/v0/backup/export", "POST", "dynamic"),
    ("/api/v0/backup/import", "POST", "dynamic"),
    ("/api/v0/block/verify-signature", "GET", "dynamic"),
    ("/api/v0/block/signed", "GET", "dynamic"),
    ("/api/v0/lens", "POST", "dynamic"),
    ("/api/v0/lens", "GET", "dynamic"),
    ("/api/v0/batch/start", "POST", "dynamic"),
    ("/api/v0/batch/sign", "POST", "dynamic"),
    ("/api/v0/view", "POST", "dynamic"),
    ("/api/v0/view/refresh", "POST", "dynamic"),
    ("/api/v0/views/gc", "POST", "dynamic"),
    ("/api/v0/encrypted-indexes", "GET", "dynamic"),
    ("/api/v0/debug/dump", "GET", "dynamic"),
    ("/api/v0/purge", "POST", "dynamic"),
    ("/api/v0/storage/stats", "GET", "dynamic"),
    ("/api/v0/node/options", "GET", "dynamic"),
    ("/api/v0/node/identity", "GET", "dynamic"),
];

/// A permission as `REVIEWED` spells it.
fn reviewed_permission(name: &str) -> RoutePermission {
    match name {
        "exempt" => RoutePermission::Exempt,
        "dynamic" => RoutePermission::Dynamic,
        "identity-only" => RoutePermission::IdentityOnly,
        other => panic!("{other} is not a route permission"),
    }
}

/// Every row's permission against the reviewed value, and every reviewed value
/// against a row: the two lists have to be the same set.
#[test]
fn the_table_matches_the_reviewed_permissions() {
    let mut reviewed: BTreeSet<(&str, Option<Method>)> = BTreeSet::new();
    for (path, method, permission) in REVIEWED {
        let method = if *method == "ANY" {
            None
        } else {
            Some(Method::from_bytes(method.as_bytes()).expect("a method"))
        };
        let actual = match &method {
            Some(method) => route_permission(path, method),
            None => route_permission(path, &Method::GET),
        };
        assert_eq!(actual, reviewed_permission(permission), "{method:?} {path}");
        assert!(
            reviewed.insert((path, method.clone())),
            "{method:?} {path} is reviewed twice"
        );
    }

    let rows: BTreeSet<(&str, Option<Method>)> = ROUTES
        .iter()
        .map(|row| (row.path, row.method.clone()))
        .collect();
    assert_eq!(
        reviewed, rows,
        "every row has exactly one reviewed permission, and every reviewed \
         permission is a row"
    );
}

/// Axum serves a `HEAD` from the route's `get` registration, with the body
/// removed, and the method reaches the edge unchanged. An implicit HEAD is
/// therefore authorized as the GET it runs — before this held, every HEAD fell
/// to the read default and a public health probe answered 401 under NAC.
#[test]
fn an_implicit_head_takes_the_get_rows_permission() {
    for mount in mount_forms("/api/v0/version") {
        assert_eq!(
            route_permission(&mount, &Method::HEAD),
            RoutePermission::Exempt,
            "HEAD {mount}"
        );
    }
    assert_eq!(
        route_permission("/health-check", &Method::HEAD),
        RoutePermission::Exempt
    );
}
