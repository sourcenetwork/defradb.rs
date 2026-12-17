//! Go's wire paths for policy registration and views must resolve on Rust, and
//! the Rust aliases that used to sit beside them must not.
//!
//! Go's client posts policies to `/acp/document/policy` and views to `/view`.

use crate::common;
use common::*;

// ---------------------------------------------------------------------------
// Routing
// ---------------------------------------------------------------------------

/// The constants the router, the CLI and Go's client all have to agree on must
/// actually resolve, under every API version the server mounts. Without this
/// the shared constant is just a fourth copy of the string.
#[test]
fn every_declared_go_path_resolves_under_every_api_version() {
    edge::testing::edge()
        .block_on(async {
            for prefix in defra_http::go_paths::API_PREFIXES {
                for path in defra_http::go_paths::ALL {
                    let (status, body) = Call::post(&format!("{prefix}{path}"))
                        .json("{}")
                        .send()
                        .await;
                    assert_ne!(
                        status,
                        StatusCode::NOT_FOUND,
                        "{prefix}{path} is declared but not served: {body}"
                    );
                }
            }
        })
        .unwrap();
}

/// Go's client posts to `acp/document/policy`. Rust 404'd there.
#[test]
fn gos_policy_path_resolves() {
    edge::testing::edge()
        .block_on(async {
            for version in ["v0", "v1"] {
                let (status, body) = Call::post(&format!("/api/{version}/acp/document/policy"))
                    .body(POLICY)
                    .authenticated()
                    .send()
                    .await;
                assert_ne!(status, StatusCode::NOT_FOUND, "{version}: {body}");
            }
        })
        .unwrap();
}

/// Go's client posts views to `view`, not `views`.
#[test]
fn gos_view_paths_resolve() {
    edge::testing::edge()
        .block_on(async {
            for version in ["v0", "v1"] {
                for (path, body) in [
                    ("view", r#"{"Query":"q","SDL":"s"}"#),
                    ("view/refresh", "{}"),
                ] {
                    let (status, response) = Call::post(&format!("/api/{version}/{path}"))
                        .json(body)
                        .send()
                        .await;
                    assert_ne!(
                        status,
                        StatusCode::NOT_FOUND,
                        "{version}/{path}: {response}"
                    );
                }
            }
        })
        .unwrap();
}

/// Rust-only routes keep their paths.
#[test]
fn the_rust_only_paths_still_resolve() {
    edge::testing::edge()
        .block_on(async {
            let calls = [
                Call::post("/api/v0/views/gc").json("{}"),
                Call::post("/api/v0/acp/policy")
                    .method(Method::GET)
                    .authenticated(),
            ];
            for call in calls {
                let (status, body) = call.send().await;
                assert_ne!(status, StatusCode::NOT_FOUND, "{}: {body}", call.path);
            }
        })
        .unwrap();
}

/// Paths that only aliased a Go route are gone.
#[test]
fn the_removed_aliases_are_not_served() {
    edge::testing::edge()
        .block_on(async {
            let calls = [
                Call::post("/api/v0/acp/policy")
                    .body(POLICY)
                    .authenticated(),
                Call::post("/api/v0/views").json(r#"{"Query":"q","SDL":"s"}"#),
                Call::post("/api/v0/views/refresh").json("{}"),
                Call::post("/api/v0/index").json("{}"),
                Call::post("/api/v0/lens/set").json("{}"),
                Call::post("/api/v0/schema").body("type A { a: String }"),
                Call::post("/api/v0/nac/status").method(Method::GET),
                Call::post("/api/v0/nac/admin").json("{}"),
                Call::post("/api/v0/p2p/replicator").method(Method::GET),
                Call::post("/api/v0/p2p/peers").method(Method::GET),
                Call::post("/api/v0/tx/1/lens").json("{}"),
                Call::post("/api/v0/tx/1/collections").method(Method::GET),
                Call::post("/api/v0/tx/1/schema").body("type A { a: String }"),
                Call::post("/api/v0/collections/by-id/x").method(Method::GET),
                Call::post("/api/v0/collections/by-version/x").method(Method::GET),
                Call::post("/api/v0/collections/versions").method(Method::GET),
                Call::post("/api/v0/collections/x/describe").method(Method::GET),
            ];
            for call in calls {
                let (status, body) = call.send().await;
                assert!(
                    matches!(
                        status,
                        StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
                    ),
                    "{} is still served: {status} {body}",
                    call.path
                );
            }
        })
        .unwrap();
}

/// `/gc` is Rust's own route. Go has no `/view/gc`, and the Go mount must not
/// acquire Rust extras just because it shares a handler set.
#[test]
fn the_go_view_mount_has_no_gc_route() {
    edge::testing::edge()
        .block_on(async {
            let (status, _) = Call::post("/api/v0/view/gc").json("{}").send().await;
            assert_eq!(status, StatusCode::NOT_FOUND);
        })
        .unwrap();
}

/// axum panics at construction on overlapping routes, and this change mounts
/// one router at two prefixes and one handler at two paths. Every other test
/// builds a router, but only this one says that is the thing being checked.
#[test]
fn the_router_builds() {
    edge::testing::edge()
        .block_on(async {
            let _ = router();
        })
        .unwrap();
}

/// A method Go does not register answers 405.
#[test]
fn a_method_mismatch_answers_405() {
    edge::testing::edge()
        .block_on(async {
            for path in ["/api/v0/acp/document/policy", "/api/v0/view/refresh"] {
                let (status, _) = Call::post(path).method(Method::PUT).send().await;
                assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{path}");
            }
        })
        .unwrap();
}
