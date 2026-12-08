use std::sync::Arc;
use std::time::{Duration, Instant};

use async_tungstenite::tungstenite::{handshake::derive_accept_key, protocol::Role};
use async_tungstenite::WebSocketStream;
use axum::body::Body;
use axum::extract::State;
use axum::http::{header, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use db::stream::signing::{current_lifetime, serve, SessionEnd};
use defra_core::signing::SigningConfig;
use futures::SinkExt;
use query::executor::QueryRequest;
use query::txn::TransactionHandle;

use crate::client_signing_wire::ServerSocket;
use crate::error::HttpError;
use crate::identity_extractor::ExtractIdentity;
use crate::query_context::check_node_access;
use crate::router::{AppState, NodePermission};

type Socket = WebSocketStream<net::rt::FromHyper<hyper::upgrade::Upgraded>>;

/// How long a finished session waits to hand the client its close frame.
const CLOSE_DEADLINE: Duration = Duration::from_secs(5);

pub(crate) fn try_session_slot(
    slots: &Arc<nuclei::sync::Semaphore>,
) -> Result<nuclei::sync::OwnedSemaphorePermit, nuclei::sync::TryAcquireError> {
    slots.clone().try_acquire_owned()
}

fn has_token(value: Option<&axum::http::HeaderValue>, token: &str) -> bool {
    value.and_then(|v| v.to_str().ok()).is_some_and(|v| {
        v.split(',')
            .any(|part| part.trim().eq_ignore_ascii_case(token))
    })
}

pub(crate) async fn upgrade(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    mut request: Request<Body>,
) -> crate::Result<Response> {
    if identity.did().is_none() {
        return Err(HttpError::Unauthorized(
            "client signing requires an authenticated DID".into(),
        ));
    }
    let expiration = identity
        .context()
        .authorization_expiration()
        .ok_or_else(|| {
            HttpError::Unauthorized("client signing requires a verified bearer lifetime".into())
        })?;
    let lifetime = current_lifetime(expiration)
        .ok_or_else(|| HttpError::Unauthorized("bearer expired".into()))?;
    check_node_access(&state, &identity, NodePermission::DocumentUpdate).await?;
    let headers = request.headers();
    if !has_token(headers.get(header::CONNECTION), "upgrade")
        || !has_token(headers.get(header::UPGRADE), "websocket")
        || headers
            .get(header::SEC_WEBSOCKET_VERSION)
            .and_then(|v| v.to_str().ok())
            != Some("13")
    {
        return Err(HttpError::BadRequest(
            "a WebSocket upgrade is required".into(),
        ));
    }
    let key = headers
        .get(header::SEC_WEBSOCKET_KEY)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| HttpError::BadRequest("missing WebSocket key".into()))?;
    if base64::engine::general_purpose::STANDARD
        .decode(key)
        .map_or(true, |key| key.len() != 16)
    {
        return Err(HttpError::BadRequest("invalid WebSocket key".into()));
    }
    let accept = derive_accept_key(key.as_bytes());
    let permit = try_session_slot(&state.signing_slots)
        .map_err(|_| HttpError::ServiceUnavailable("client signing capacity reached".into()))?;
    let upgraded = hyper::upgrade::on(&mut request);
    let edge = state.edge.clone();
    let _task = edge
        .try_spawn(async move {
            let _permit = permit;
            let started = Instant::now();
            if let Ok(Ok(stream)) = nuclei::time::timeout(lifetime, upgraded).await {
                let mut config =
                    async_tungstenite::tungstenite::protocol::WebSocketConfig::default();
                config.max_message_size = Some(crate::client_signing_wire::MAX_MESSAGE);
                config.max_frame_size = Some(crate::client_signing_wire::MAX_FRAME);
                let socket = WebSocketStream::from_raw_socket(
                    net::rt::FromHyper::new(stream),
                    Role::Server,
                    Some(config),
                )
                .await;
                if let Some(remaining) = current_lifetime(expiration) {
                    let _ = nuclei::time::timeout(
                        remaining.min(lifetime.saturating_sub(started.elapsed())),
                        run(socket, state, identity, expiration),
                    )
                    .await;
                }
            }
        })
        .map_err(|_| HttpError::ServiceUnavailable("network edge is shutting down".into()))?;
    Ok((
        StatusCode::SWITCHING_PROTOCOLS,
        [
            (header::CONNECTION, "upgrade"),
            (header::UPGRADE, "websocket"),
            (header::SEC_WEBSOCKET_ACCEPT, accept.as_str()),
        ],
    )
        .into_response())
}

async fn run(socket: Socket, state: AppState, identity: ExtractIdentity, expiration: u64) {
    let Some(caller) = identity.did().cloned() else {
        return;
    };
    let limits = state.query_limits;
    let mut socket = ServerSocket::new(socket);
    // A clean operation leaves the socket open for another start; each one is
    // admitted again, so a grant withdrawn in between ends the connection.
    loop {
        let execution = {
            let state = state.clone();
            let identity = identity.clone();
            move |request: QueryRequest, signing: SigningConfig, txn: Option<TransactionHandle>| {
                let state = state.clone();
                let identity = identity.clone();
                async move {
                    crate::query_context::execute_with_client_signer(
                        &state, &identity, request, signing, txn, expiration,
                    )
                    .await
                }
            }
        };
        let admission = {
            let state = state.clone();
            let identity = identity.clone();
            move || {
                let state = state.clone();
                let identity = identity.clone();
                async move {
                    current_lifetime(expiration).is_some()
                        && check_node_access(&state, &identity, NodePermission::DocumentUpdate)
                            .await
                            .is_ok()
                }
            }
        };
        if serve(
            &mut socket,
            &caller,
            expiration,
            limits,
            execution,
            admission,
        )
        .await
            != SessionEnd::Reusable
        {
            // A close frame, so the client reads the end of the session
            // rather than a reset connection.
            let _ = nuclei::time::timeout(CLOSE_DEADLINE, socket.close()).await;
            return;
        }
        socket.restart();
    }
}

#[cfg(test)]
#[path = "../tests/unit/client_signing.rs"]
mod tests;
