//! The auth middleware's request context reaches the handler and the client
//! API it calls, each request seeing its own caller.
use std::{sync::Arc, time::Duration};

use axum::{
    body::{to_bytes, Body},
    extract::State,
    http::{
        header::{AUTHORIZATION, HOST},
        Request,
    },
    routing::get,
    Json, Router,
};
use defra_http::request_scope::CallerContext;
use defra_http::router::{AppState, AppStateBuilder};
use defra_http::{MockClient, MockQueryExecutor};
use identity::{new_token, Identity, RawIdentity};
use tower::ServiceExt;

/// Calls the client API in the request's context and answers with the
/// identity acting in it.
async fn observe(
    State(state): State<AppState>,
    CallerContext(context): CallerContext,
) -> Json<Option<String>> {
    let client = state.client.clone().expect("client API");
    client
        .add_collection(&context, "", schema::IfExists::Refuse)
        .await
        .expect("the mock adds nothing");
    Json(context.identity().map(str::to_owned))
}

fn token(identity: &RawIdentity) -> String {
    String::from_utf8(
        new_token(
            identity,
            Duration::from_secs(3600),
            Some("localhost:9181".into()),
            None,
        )
        .unwrap(),
    )
    .unwrap()
}

#[test]
fn each_request_binds_its_own_caller() {
    edge::testing::edge()
        .block_on(async {
            let alice = RawIdentity::from_private_key(crypto::generate_ed25519().unwrap()).unwrap();
            let bob = RawIdentity::from_private_key(crypto::generate_ed25519().unwrap()).unwrap();
            let client = Arc::new(MockClient::new().without_document_acp());
            let state =
                AppStateBuilder::new(Arc::new(MockQueryExecutor::new()), edge::testing::edge())
                    .with_client(client.clone())
                    .build();
            let app = Router::new()
                .route("/probe", get(observe))
                .route_layer(axum::middleware::from_fn_with_state(
                    state.clone(),
                    defra_http::auth_middleware::auth_middleware,
                ))
                .with_state(state);
            let request = |token: Option<String>| {
                let builder = Request::builder()
                    .uri("/probe")
                    .header(HOST, "localhost:9181");
                match token {
                    Some(token) => builder.header(AUTHORIZATION, format!("Bearer {token}")),
                    None => builder,
                }
                .body(Body::empty())
                .unwrap()
            };

            let (a, b, anonymous) = nuclei::join!(
                app.clone().oneshot(request(Some(token(&alice)))),
                app.clone().oneshot(request(Some(token(&bob)))),
                app.oneshot(request(None)),
            );
            let mut expected = Vec::new();
            for (response, caller) in [
                (a.unwrap(), Some(alice.did().unwrap().to_string())),
                (b.unwrap(), Some(bob.did().unwrap().to_string())),
                (anonymous.unwrap(), None),
            ] {
                assert!(response.status().is_success());
                let bytes = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
                let observed: Option<String> = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(observed, caller);
                expected.push(caller);
            }
            let mut called: Vec<_> = client
                .calls_to("add_collection")
                .into_iter()
                .map(|call| call.identity)
                .collect();
            called.sort();
            expected.sort();
            assert_eq!(called, expected);
        })
        .unwrap();
}

async fn bearer(CallerContext(context): CallerContext) -> Json<Option<String>> {
    Json(
        context
            .identity()
            .and_then(|did| context.bearer_token_for(did)),
    )
}

#[test]
fn each_request_carries_its_own_bearer_in_its_context() {
    edge::testing::edge()
        .block_on(async {
            let identity =
                RawIdentity::from_private_key(crypto::generate_ed25519().unwrap()).unwrap();
            let first = token(&identity);
            let second = String::from_utf8(
                new_token(
                    &identity,
                    Duration::from_secs(7200),
                    Some("localhost:9181".into()),
                    None,
                )
                .unwrap(),
            )
            .unwrap();
            assert_ne!(first, second);
            let state =
                AppStateBuilder::new(Arc::new(MockQueryExecutor::new()), edge::testing::edge())
                    .build();
            let app = Router::new()
                .route("/bearer", get(bearer))
                .route_layer(axum::middleware::from_fn_with_state(
                    state.clone(),
                    defra_http::auth_middleware::auth_middleware,
                ))
                .with_state(state);
            let request = |token: &str| {
                Request::builder()
                    .uri("/bearer")
                    .header(HOST, "localhost:9181")
                    .header(AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap()
            };

            let (a, b) = nuclei::join!(
                app.clone().oneshot(request(&first)),
                app.oneshot(request(&second))
            );
            for (response, expected) in [(a.unwrap(), first), (b.unwrap(), second)] {
                assert!(response.status().is_success());
                let bytes = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
                let observed: Option<String> = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(observed, Some(expected));
            }
        })
        .unwrap();
}
