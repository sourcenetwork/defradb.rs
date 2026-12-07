use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_tungstenite::tungstenite::{handshake::derive_accept_key, protocol::Role, Message};
use async_tungstenite::WebSocketStream;
use axum::body::Body;
use axum::extract::State;
use axum::http::{header, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use defra_core::signing::{SigningConfig, SigningKeyType};
use futures::{FutureExt, StreamExt};
use query::executor::{QueryRequest, QueryResponse};
use serde::Deserialize;
use serde_json::json;

use crate::client_signer::{SessionSigner, Wave};
use crate::client_signing_waves::SigningWaves;
use crate::error::HttpError;
use crate::identity_extractor::ExtractIdentity;
use crate::query_context::check_node_access;
use crate::router::{AppState, NodePermission};

const SESSION_TIMEOUT: Duration = Duration::from_secs(90);

type Socket = WebSocketStream<net::rt::FromHyper<hyper::upgrade::Upgraded>>;

pub(crate) fn session_lifetime(now: Duration, expiration: u64) -> Option<Duration> {
    let remaining = Duration::from_secs(expiration).checked_sub(now)?;
    (!remaining.is_zero()).then_some(remaining.min(SESSION_TIMEOUT))
}

fn current_lifetime(expiration: u64) -> Option<Duration> {
    session_lifetime(
        SystemTime::now().duration_since(UNIX_EPOCH).ok()?,
        expiration,
    )
}

pub(crate) fn try_session_slot(
    slots: &Arc<nuclei::sync::Semaphore>,
) -> Result<nuclei::sync::OwnedSemaphorePermit, nuclei::sync::TryAcquireError> {
    slots.clone().try_acquire_owned()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    query: String,
    #[serde(default, rename = "operationName")]
    operation_name: Option<String>,
    #[serde(default)]
    variables: Option<serde_json::Value>,
    #[serde(default)]
    txn_id: Option<String>,
    public_key_hex: String,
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

async fn next_json<T>(socket: &mut Socket) -> Option<T>
where
    T: serde::de::DeserializeOwned,
{
    let value = crate::client_signing_wire::receive(socket).await.ok()?;
    serde_json::from_value(value).ok()
}

async fn send_session(socket: &mut Socket, value: &serde_json::Value) -> bool {
    match crate::client_signing_wire::send(socket, value).await {
        Ok(()) => true,
        Err(crate::client_signing_wire::WireError::TooLarge) => {
            let _ =
                crate::client_signing_wire::send(socket, &json!({"error": "message_too_large"}))
                    .await;
            false
        }
        Err(_) => false,
    }
}

fn accepted_mutation(start: &Start, limits: query::QueryLimits) -> bool {
    let variables = match &start.variables {
        Some(serde_json::Value::Object(map)) => {
            Some(map.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        }
        None => None,
        _ => return false,
    };
    let Ok(query::query_parse::ParsedOperation::Mutation {
        mutations,
        explain: None,
        ..
    }) = query::query_parse::parse_request_with_limits(
        &start.query,
        variables.as_ref(),
        start.operation_name.as_deref(),
        limits,
    )
    else {
        return false;
    };
    mutations.len() == 1
        && mutations[0].encryption().is_none()
        && match mutations[0].mutation_type {
            query::MutationType::Add => !mutations[0].create_input.is_empty(),
            query::MutationType::Update => {
                crate::client_signed_update::single_document_target(&mutations[0]).is_some()
                    && !mutations[0].update_input.is_empty()
            }
            query::MutationType::Delete => {
                crate::client_signed_delete::single_document_target(&mutations[0]).is_some()
            }
            _ => false,
        }
}

async fn run(mut socket: Socket, state: AppState, identity: ExtractIdentity, expiration: u64) {
    while let Some(start) = next_json::<Start>(&mut socket).await {
        if run_operation(&mut socket, &state, &identity, expiration, start)
            .await
            .is_none()
        {
            break;
        }
    }
}

async fn run_operation(
    socket: &mut Socket,
    state: &AppState,
    identity: &ExtractIdentity,
    expiration: u64,
    start: Start,
) -> Option<()> {
    if current_lifetime(expiration).is_none() || !accepted_mutation(&start, state.query_limits) {
        return None;
    }
    let public =
        crypto::public_key_from_string(crypto::KeyType::Ed25519, &start.public_key_hex).ok()?;
    let public: Arc<dyn crypto::PublicKey> = Arc::from(public);
    if public.did().ok().as_deref() != identity.did().map(|did| did.as_str()) {
        return None;
    }
    check_node_access(state, identity, NodePermission::DocumentUpdate)
        .await
        .ok()?;
    current_lifetime(expiration)?;
    let txn = start.txn_id.as_deref().map(str::parse).transpose().ok()?;
    let (signer, mut waves) = SessionSigner::new(&start.public_key_hex).ok()?;
    let signing = SigningConfig {
        key_type: SigningKeyType::Ed25519,
        private_key_bytes: Vec::new(),
        public_key_bytes: public.raw_owned(),
        public_key_hex: start.public_key_hex,
        remote_signer: Some(Arc::new(signer)),
        signing_authorization: None,
    };
    let mut request = QueryRequest::new(start.query);
    request.operation_name = start.operation_name;
    request.variables = start.variables;
    request.identity = identity.did().cloned();
    let mut ledger = SigningWaves::new(public);
    let execution = crate::query_context::execute_with_client_signer(
        state, identity, request, signing, txn, expiration,
    )
    .fuse();
    futures::pin_mut!(execution);
    enum Event {
        Done(QueryResponse),
        Wave(Option<Wave>),
        Incoming(Option<Message>),
    }
    loop {
        current_lifetime(expiration)?;
        let event = {
            let wave = waves.recv().fuse();
            let incoming = socket.next().fuse();
            futures::pin_mut!(wave, incoming);
            futures::select! {
                result = execution => Event::Done(result),
                request = wave => Event::Wave(request),
                message = incoming => Event::Incoming(message.and_then(Result::ok)),
            }
        };
        match event {
            Event::Done(result) => {
                let reusable = !result.has_errors() && !ledger.is_refused();
                return (send_session(socket, &json!({"response": result})).await && reusable)
                    .then_some(());
            }
            Event::Wave(Some(wave)) => {
                current_lifetime(expiration)?;
                let number = match ledger.open(&wave.payloads) {
                    Ok(number) => number,
                    Err(refused) => {
                        let _ = wave.answer.send(Err(refused));
                        continue;
                    }
                };
                let payloads = wave.payloads.iter().map(hex::encode).collect::<Vec<_>>();
                if !send_session(socket, &json!({"wave": number, "blocks": payloads})).await {
                    return None;
                }
                let answer = crate::client_signing_wire::receive(socket).await.ok()?;
                if current_lifetime(expiration).is_none()
                    || wave.answer.send(ledger.answer(answer)).is_err()
                {
                    return None;
                }
            }
            Event::Incoming(Some(Message::Text(text))) => {
                let answer = serde_json::from_str(&text).unwrap_or(serde_json::Value::Null);
                if answer.get("query").is_some() {
                    return None;
                }
                let _ = ledger.answer(answer);
            }
            Event::Incoming(Some(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => {}
            Event::Incoming(Some(Message::Binary(_))) => {
                let _ = ledger.answer(serde_json::Value::Null);
            }
            Event::Wave(None) | Event::Incoming(Some(Message::Close(_)) | None) => return None,
        }
    }
}
