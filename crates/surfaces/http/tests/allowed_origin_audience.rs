//! A node behind a proxy is reached at an allowed origin's host, so a token
//! minted for that host acts as its signer, as one minted for the request's
//! `Host` does; the wildcard origin `*` and the opaque origin `null` name no
//! node, so a token minted for either is refused.

use std::time::Duration;

use axum::body::{to_bytes, Body};
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, HOST};
use axum::http::{Request, StatusCode};
use defra_http::{MockQueryExecutor, Server, ServerConfig};
use identity::{new_token, Did, Identity, RawIdentity};
use tower::ServiceExt;

const HOST_SEEN: &str = "10.0.0.7:9181";

fn token_for(audience: &str) -> (Did, String) {
    let signer = RawIdentity::from_private_key(crypto::generate_ed25519().unwrap()).unwrap();
    let token = new_token(
        &signer,
        Duration::from_secs(300),
        Some(audience.to_owned()),
        None,
    )
    .unwrap();
    (
        signer.did().unwrap(),
        format!("Bearer {}", String::from_utf8(token).unwrap()),
    )
}

/// Sends a query with `authorization` to a node allowing `origins`, reached
/// at [`HOST_SEEN`]: the status, the body and the identity of every query
/// the node ran.
async fn query(origins: &[&str], authorization: &str) -> (StatusCode, String, Vec<Option<Did>>) {
    let executor = MockQueryExecutor::new();
    let config = ServerConfig {
        allowed_origins: origins.iter().map(|origin| (*origin).to_owned()).collect(),
        ..Default::default()
    };
    let request = Request::post("/api/v0/graphql")
        .header(HOST, HOST_SEEN)
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, authorization)
        .body(Body::from(r#"{"query":"{ users { name } }"}"#))
        .unwrap();
    let response = Server::with_config(executor.clone(), config, edge::testing::edge())
        .router()
        .unwrap()
        .oneshot(request)
        .await
        .unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let callers = executor.callers();
    (status, String::from_utf8_lossy(&body).into_owned(), callers)
}

fn run<F>(test: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    edge::testing::edge().block_on(test).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.auth.accepted")]
fn a_token_for_an_allowed_origins_host_acts_as_its_signer() {
    run(async {
        let origins = ["https://Node.Example.com:8443", "*", "null"];
        for audience in ["node.example.com:8443", HOST_SEEN] {
            let (did, authorization) = token_for(audience);
            let (status, body, callers) = query(&origins, &authorization).await;
            assert_eq!(status, StatusCode::OK, "{audience}: {body}");
            assert_eq!(callers, vec![Some(did)], "{audience}");
        }
    });
}

#[test]
#[mantra_macros::req_test("defra.auth.rejected.audience_mismatch")]
fn a_token_for_no_allowed_host_is_refused_and_runs_nothing() {
    run(async {
        for audience in ["other.example.com:8443", "*", "null"] {
            let (_, authorization) = token_for(audience);
            let (status, body, callers) = query(
                &["https://node.example.com:8443", "*", "null"],
                &authorization,
            )
            .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{audience}: {body}");
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&body).unwrap()["error"],
                "auth token audience does not match the request host",
                "{audience}"
            );
            assert!(
                callers.is_empty(),
                "{audience}: the refused query ran: {callers:?}"
            );
        }
    });
}
