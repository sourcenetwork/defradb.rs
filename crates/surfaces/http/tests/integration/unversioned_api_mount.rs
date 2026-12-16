//! Go mounts its whole router at `/api` with no version segment
//! (`r.Handle("/*", router)`, `http/handler.go:126`), where Rust mounted only
//! `/api/v0` and `/api/v1`, so every unversioned request 404'd.
//!
//! The mount is driven by `go_paths::API_PREFIXES`, and the route table folds
//! every prefix in that same list onto the v0 key: a form that resolves but
//! does not fold authenticates its caller even where the route is exempt.
//!
//! Parameterized templates are exercised through the real router in
//! `route_permission_matching.rs`; this file focuses on mount equivalence.

use crate::common;
use common::*;

use axum::{body::Body, http::Request, Router};
use defra_http::router::{AppStateBuilder, NodeAcpOperations};
use defra_http::{MockNodeAcpOperations, MockQueryExecutor};
use std::sync::Arc;
use tower::ServiceExt;

/// One route per nesting style the router uses, all unparameterized.
const PATHS: &[(&str, Method)] = &[
    ("/schema", Method::GET),
    ("/version", Method::GET),
    ("/collections", Method::GET),
    ("/p2p/replicators", Method::GET),
    ("/view/refresh", Method::POST),
    ("/node/identity", Method::GET),
];

/// Every prefix must answer a given request the same way, not merely resolve.
/// `!= NOT_FOUND` would pass with the unversioned mount answering 405 while
/// the versioned ones answer 400.
#[test]
fn every_mount_answers_a_request_identically() {
    edge::testing::edge()
        .block_on(async {
            // Pinned literally: a test that only iterates the constant stops covering
            // the unversioned mount the moment the constant loses it.
            assert!(
                defra_http::go_paths::API_PREFIXES.contains(&"/api"),
                "the unversioned mount must stay in API_PREFIXES"
            );

            for (path, method) in PATHS {
                let mut answers = Vec::new();
                for prefix in defra_http::go_paths::API_PREFIXES {
                    let answer = Call::post(&format!("{prefix}{path}"))
                        .method(method.clone())
                        .json("{}")
                        .authenticated()
                        .send()
                        .await;
                    assert_ne!(
                        answer.0,
                        StatusCode::NOT_FOUND,
                        "{prefix}{path} did not resolve: {}",
                        answer.1
                    );
                    answers.push((prefix, answer));
                }
                let (first_prefix, first) = &answers[0];
                for (prefix, answer) in &answers[1..] {
                    assert_eq!(
                        answer, first,
                        "{prefix}{path} disagrees with {first_prefix}{path}"
                    );
                }
            }
        })
        .unwrap();
}

/// The call this change exists to serve. Go advertises `POST /api/graphql`
/// with a query body (`node/node_api.go`), and a GET without `query` is a 400
/// on both, so asserting the GET proves nothing about the mount.
#[test]
fn an_unversioned_graphql_post_is_served() {
    edge::testing::edge()
        .block_on(async {
            let (status, body) = Call::post("/api/graphql")
                .json(r#"{"query":"{ __typename }"}"#)
                .authenticated()
                .send()
                .await;
            assert_eq!(status, StatusCode::OK, "/api/graphql: {body}");

            let mut answers = Vec::new();
            for prefix in defra_http::go_paths::API_PREFIXES {
                let (status, body) = Call::post(&format!("{prefix}/graphql"))
                    .json(r#"{"query":"{ __typename }"}"#)
                    .authenticated()
                    .send()
                    .await;
                assert_eq!(status, StatusCode::OK, "{prefix}/graphql: {body}");
                answers.push((prefix, status, body));
            }
            let (first_prefix, _, first_body) = &answers[0];
            for (prefix, _, body) in &answers[1..] {
                assert_eq!(
                    body, first_body,
                    "{prefix}/graphql disagrees with {first_prefix}/graphql"
                );
            }
        })
        .unwrap();
}

/// The regression: this was a 404.
#[test]
fn an_unversioned_request_is_not_a_404() {
    edge::testing::edge()
        .block_on(async {
            let (status, body) = Call::post("/api/collections")
                .method(Method::GET)
                .authenticated()
                .send()
                .await;
            assert_ne!(status, StatusCode::NOT_FOUND, "{body}");
        })
        .unwrap();
}

/// `MatchedPath` for the unversioned mount is `/api/version`, not
/// `/api/v0/version`. Without the fold an exempt route drops to the
/// unknown-route default and authenticates its caller.
#[test]
fn the_unversioned_form_keeps_its_real_permission() {
    for (path, method) in [
        ("/version", Method::GET),
        ("/batch/verify", Method::POST),
        ("/graphql/ws", Method::GET),
    ] {
        assert_eq!(
            route_permission(&format!("/api{path}"), &method),
            RoutePermission::Exempt,
            "/api{path} lost its exemption"
        );
    }
}

/// A prefix added to `API_PREFIXES` must fold without a second edit here, or
/// its exempt routes authenticate their callers.
#[test]
fn every_mounted_prefix_folds() {
    for prefix in defra_http::go_paths::API_PREFIXES {
        assert_eq!(
            route_permission(&format!("{prefix}/version"), &Method::GET),
            RoutePermission::Exempt,
            "{prefix}/version does not fold onto the v0 key"
        );
    }
}

/// The fold rewrites rather than rejects, so a near-miss has to land somewhere
/// harmless: `/api/v2/version` becomes `/api/v0/v2/version`, which is no table
/// key, and authenticates its caller.
#[test]
fn near_miss_version_segments_land_on_the_unknown_route_default() {
    for path in ["/api/v10/version", "/api/v2/version", "/apiversion"] {
        assert_eq!(
            route_permission(path, &Method::GET),
            RoutePermission::Dynamic,
            "{path} should fall to the unknown-route default"
        );
    }
}

/// Through the real middleware stack, which is what `server.rs` applies: an
/// exempt route mounted unversioned authenticates no one, so a caller with a
/// bearer the node cannot verify still reaches it, while the same bearer on a
/// route that authenticates its caller is refused.
#[test]
fn the_unversioned_mount_is_enforced_as_its_real_permission() {
    edge::testing::edge()
        .block_on(async {
            async fn status_of(method: Method, uri: &str) -> StatusCode {
                let (owner, _) = nac_owner();
                let nac = Arc::new(MockNodeAcpOperations::enabled_with_owner(owner));
                let state =
                    AppStateBuilder::new(Arc::new(MockQueryExecutor::new()), edge::testing::edge())
                        .with_nac(nac as Arc<dyn NodeAcpOperations>)
                        .build();
                let router: Router = defra_http::create_router_with_state(state.clone())
                    .route_layer(axum::middleware::from_fn_with_state(
                        state,
                        defra_http::auth_middleware::auth_middleware,
                    ));

                router
                    .oneshot(
                        Request::builder()
                            .method(method)
                            .uri(uri)
                            .header(axum::http::header::HOST, TEST_HOST)
                            .header(axum::http::header::AUTHORIZATION, "Bearer not-a-token")
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .expect("router should respond")
                    .status()
            }

            assert_eq!(
                status_of(Method::GET, "/api/version").await,
                StatusCode::OK,
                "the unversioned version route must stay exempt"
            );
            assert_eq!(
                status_of(Method::GET, "/api/collections").await,
                StatusCode::FORBIDDEN,
                "a route that authenticates its caller refuses a bearer it cannot verify"
            );
        })
        .unwrap();
}
