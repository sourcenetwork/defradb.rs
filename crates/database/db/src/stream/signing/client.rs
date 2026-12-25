//! The client's side of a client-sign session.

use bytes::Bytes;
use futures::{Sink, SinkExt, Stream, StreamExt};
use query::executor::{QueryRequest, QueryResponse};
use serde_json::Value;

use super::{ClientFrame, ServerFrame, SessionStart, WaveAnswer};
use crate::block::builder::{ClientCreateError, ClientDeleteError, ClientUpdateError};
use crate::stream::FrameError;

/// Why a client-sign session failed on the client's side.
#[derive(Debug, thiserror::Error)]
pub enum ClientSigningError {
    #[error(
        "the GraphQL mutation differs from the approved document or omits the unaliased _docID"
    )]
    InputMismatch,
    #[error("signing connection failed: {0}")]
    Connection(String),
    /// A request or response exceeded the signing transport limit. If the
    /// request was dispatched, its commit outcome may be unknown.
    #[error(
        "signing message exceeds the transport's limit; a dispatched operation may have completed"
    )]
    MessageTooLarge,
    #[error("invalid signing conversation: {0}")]
    Protocol(String),
    #[error("server requested a block outside the approved graph: {0}")]
    Challenge(#[from] ClientCreateError),
    #[error("server requested a block outside the approved update graph: {0}")]
    UpdateChallenge(#[from] ClientUpdateError),
    #[error("server requested a block outside the approved delete graph: {0}")]
    DeleteChallenge(#[from] ClientDeleteError),
    #[error("server reported success before the approved graph was signed")]
    Incomplete,
    #[error("server returned a different document ID")]
    DocumentId,
}

#[cfg(test)]
#[path = "../../../tests/stream/signing_client.rs"]
mod tests;

impl From<FrameError> for ClientSigningError {
    fn from(error: FrameError) -> Self {
        match error {
            FrameError::TooLarge => Self::MessageTooLarge,
            FrameError::Connection(error) => Self::Connection(error),
            FrameError::Protocol(error) => Self::Protocol(error),
        }
    }
}

/// A graph the client computed and approved before the session: it answers
/// only the waves of its own blocks.
pub trait SignedGraph {
    /// The key that signs the graph, hex-encoded.
    fn public_key_hex(&self) -> &str;
    /// The documents the graph writes, in the order the response returns
    /// them.
    fn doc_ids(&self) -> impl Iterator<Item = &str>;
    /// Whether every block of the graph has been signed.
    fn is_complete(&self) -> bool;
    /// The signatures for one wave, released only when the wave holds
    /// exactly the graph's next blocks.
    fn respond(&mut self, blocks: &[Bytes]) -> crate::Result<Vec<Vec<u8>>>;
    /// The response field of `request` when it is exactly this graph's
    /// mutation selecting the unaliased `_docID`, else `None`.
    fn response_key(&self, request: &QueryRequest) -> Option<String>;
}

/// A mutation checked against its graph, ready to start a session.
pub struct SignedRequest {
    request: QueryRequest,
    txn_id: Option<String>,
    response_key: String,
}

impl SignedRequest {
    /// `request`, to run inside `txn_id` when given, if it is exactly
    /// `graph`'s mutation.
    pub fn new<G>(request: QueryRequest, txn_id: Option<&str>, graph: &G) -> crate::Result<Self>
    where
        G: SignedGraph,
    {
        let response_key = graph
            .response_key(&request)
            .ok_or(ClientSigningError::InputMismatch)?;
        Ok(Self {
            request,
            txn_id: txn_id.map(str::to_owned),
            response_key,
        })
    }

    /// The field of the response that names the documents written.
    pub fn response_key(&self) -> &str {
        &self.response_key
    }
}

/// `response`, when it is what the session's `graph` was signed for: a GraphQL
/// error is the peer's answer as it is, and a success must come after every
/// block was signed and name the documents the graph writes, under
/// `response_key`.
#[cfg_attr(
    all(dylint_lib = "defra_code_shape", not(test)),
    expect(
        crate_result,
        reason = "the session's own protocol failure, which its caller reports as its own"
    )
)]
pub fn accept_response<G>(
    response: QueryResponse,
    response_key: &str,
    graph: &G,
) -> Result<QueryResponse, ClientSigningError>
where
    G: SignedGraph,
{
    if response.errors.is_empty() {
        if !graph.is_complete() {
            return Err(ClientSigningError::Incomplete);
        }
        if !response
            .data
            .as_ref()
            .and_then(|data| data.get(response_key))
            .and_then(Value::as_array)
            .is_some_and(|docs| {
                docs.iter()
                    .map(|doc| doc.get("_docID").and_then(Value::as_str))
                    .eq(graph.doc_ids().map(Some))
            })
        {
            return Err(ClientSigningError::DocumentId);
        }
    }
    Ok(response)
}

/// The one mutation of a parsed request, when the request holds exactly one
/// and does not explain it.
pub(super) fn single_mutation(request: &QueryRequest) -> Option<query::mapper::Mutation> {
    let variables = match &request.variables {
        Some(Value::Object(map)) => Some(
            map.iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        ),
        None => None,
        _ => return None,
    };
    let Ok(query::query_parse::ParsedOperation::Mutation {
        mut mutations,
        explain: None,
        ..
    }) = query::query_parse::parse_request_with_limits(
        &request.query,
        variables.as_ref(),
        request.operation_name.as_deref(),
        query::QueryLimits::default(),
    )
    else {
        return None;
    };
    (mutations.len() == 1).then(|| mutations.remove(0))
}

/// Run the client's side of one session on `transport`: start `request`,
/// answer each wave from `graph`, and check the response. `graph` must be the
/// one `request` was checked against; one that does not approve it fails
/// before anything is sent, so no mutation starts unapproved. A failure after
/// the start leaves the mutation's outcome unknown.
pub async fn converse<T, G>(
    transport: &mut T,
    request: SignedRequest,
    graph: &mut G,
) -> crate::Result<QueryResponse>
where
    T: Sink<ClientFrame, Error = FrameError>
        + Stream<Item = Result<ServerFrame, FrameError>>
        + Unpin,
    G: SignedGraph,
{
    Ok(session(transport, request, graph).await?)
}

/// [`converse`], failing with the client-side reason.
async fn session<T, G>(
    transport: &mut T,
    request: SignedRequest,
    graph: &mut G,
) -> Result<QueryResponse, ClientSigningError>
where
    T: Sink<ClientFrame, Error = FrameError>
        + Stream<Item = Result<ServerFrame, FrameError>>
        + Unpin,
    G: SignedGraph,
{
    let SignedRequest {
        request,
        txn_id,
        response_key,
    } = request;
    if graph.response_key(&request).as_deref() != Some(response_key.as_str()) {
        return Err(ClientSigningError::InputMismatch);
    }
    transport
        .send(ClientFrame::Start(SessionStart {
            query: request.query,
            operation_name: request.operation_name,
            variables: request.variables,
            txn_id,
            public_key_hex: graph.public_key_hex().to_owned(),
        }))
        .await?;
    loop {
        let frame = transport.next().await.ok_or_else(|| {
            ClientSigningError::Connection("connection closed before a message".into())
        })??;
        match frame {
            ServerFrame::MessageTooLarge => return Err(ClientSigningError::MessageTooLarge),
            ServerFrame::Wave { wave, blocks } => {
                let signatures = graph.respond(&blocks).map_err(signing_error)?;
                let signatures = signatures.iter().map(hex::encode).collect();
                transport
                    .send(ClientFrame::Signatures(WaveAnswer { wave, signatures }))
                    .await?;
            }
            ServerFrame::Response(response) => {
                return accept_response(response, &response_key, graph);
            }
        }
    }
}

/// The client-side reason in `error`, which a [`SignedGraph`] answers with.
fn signing_error(error: crate::Error) -> ClientSigningError {
    match error {
        crate::Error::ClientSigning(error) => error,
        other => ClientSigningError::Protocol(other.to_string()),
    }
}
