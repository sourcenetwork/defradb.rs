//! The client's side of a client-sign session over the HTTP WebSocket at
//! `/api/v0/graphql/client-sign`. The session itself is the core's
//! [`converse`]; this only connects the socket.

use std::time::Duration;

use async_tungstenite::tungstenite::client::IntoClientRequest;
use async_tungstenite::tungstenite::Message;
use db::stream::signing::{converse, ClientSigningError, SignedGraph, SignedRequest};
use futures::{Sink, Stream};
use query::executor::{QueryRequest, QueryResponse};

use crate::client_signing_wire::{ClientSocket, MAX_FRAME, MAX_MESSAGE};

/// Why a client-signed mutation over HTTP failed.
#[derive(Debug, thiserror::Error)]
pub enum ClientSignedError {
    #[error("invalid signing endpoint or authorization header: {0}")]
    Request(String),
    #[error("client signing conversation timed out")]
    Timeout,
    #[error(transparent)]
    Session(#[from] ClientSigningError),
}

/// The session's failure in `error`, which the core reports as a
/// client-signing error.
fn session(error: db::Error) -> ClientSignedError {
    match error {
        db::Error::ClientSigning(error) => ClientSignedError::Session(error),
        other => ClientSignedError::Session(ClientSigningError::Protocol(other.to_string())),
    }
}

/// Execute one mutation with a client-owned precomputed graph: a create, an
/// update or a delete. The caller must build `graph` from the exact intended
/// input and a locally trusted schema. A connection failure after dispatch
/// may leave the commit outcome unknown.
pub async fn execute<G>(
    url: &str,
    authorization: &str,
    request: QueryRequest,
    txn_id: Option<&str>,
    graph: &mut G,
) -> crate::Result<QueryResponse>
where
    G: SignedGraph,
{
    Ok(execute_signed(url, authorization, request, txn_id, graph).await?)
}

async fn execute_signed<G>(
    url: &str,
    authorization: &str,
    request: QueryRequest,
    txn_id: Option<&str>,
    graph: &mut G,
) -> Result<QueryResponse, ClientSignedError>
where
    G: SignedGraph,
{
    let request = SignedRequest::new(request, txn_id, graph).map_err(session)?;
    nuclei::time::timeout(
        Duration::from_secs(90),
        conversation(url, authorization, request, graph),
    )
    .await
    .map_err(|_| ClientSignedError::Timeout)?
}

/// Build the authenticated WebSocket handshake for a caller-owned transport.
pub fn websocket_request(url: &str, authorization: &str) -> crate::Result<axum::http::Request<()>> {
    Ok(handshake(url, authorization)?)
}

fn handshake(url: &str, authorization: &str) -> Result<axum::http::Request<()>, ClientSignedError> {
    let mut handshake = url
        .into_client_request()
        .map_err(|error| ClientSignedError::Request(error.to_string()))?;
    let mut auth = authorization
        .parse::<axum::http::HeaderValue>()
        .map_err(|error| ClientSignedError::Request(error.to_string()))?;
    auth.set_sensitive(true);
    handshake
        .headers_mut()
        .insert(axum::http::header::AUTHORIZATION, auth);
    Ok(handshake)
}

/// Bound incoming frames before the transport allocates their payloads.
pub fn websocket_config() -> async_tungstenite::tungstenite::protocol::WebSocketConfig {
    async_tungstenite::tungstenite::protocol::WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE))
        .max_frame_size(Some(MAX_FRAME))
}

/// Run the session on a caller-connected WebSocket. The caller supplies the
/// authenticated handshake, `websocket_config` limits, and an overall
/// deadline using its own runtime. A lost response after dispatch leaves the
/// commit outcome unknown.
pub async fn execute_with_socket<S, E, G>(
    socket: S,
    request: QueryRequest,
    txn_id: Option<&str>,
    graph: &mut G,
) -> crate::Result<QueryResponse>
where
    S: Sink<Message, Error = E> + Stream<Item = Result<Message, E>> + Unpin,
    E: std::fmt::Display,
    G: SignedGraph,
{
    let request = SignedRequest::new(request, txn_id, graph).map_err(session)?;
    Ok(converse(&mut ClientSocket::new(socket), request, graph)
        .await
        .map_err(session)?)
}

async fn conversation<G>(
    url: &str,
    authorization: &str,
    request: SignedRequest,
    graph: &mut G,
) -> Result<QueryResponse, ClientSignedError>
where
    G: SignedGraph,
{
    let handshake = handshake(url, authorization)?;
    let stream = net::connect(handshake.uri())
        .await
        .map_err(|error| ClientSigningError::Connection(error.to_string()))?;
    let (socket, _) =
        async_tungstenite::client_async_with_config(handshake, stream, Some(websocket_config()))
            .await
            .map_err(|error| ClientSigningError::Connection(error.to_string()))?;
    converse(&mut ClientSocket::new(socket), request, graph)
        .await
        .map_err(session)
}
