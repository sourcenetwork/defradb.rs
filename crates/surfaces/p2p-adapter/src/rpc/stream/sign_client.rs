//! A caller signs its own write on a peer, on one stream: the peer asks for the
//! signatures of the blocks it builds, wave by wave, and answers with the
//! result. `proofs/tla/P2pRpcSigning.tla` specifies the peer's side.
#![cfg_attr(
    all(dylint_lib = "defra_code_shape", not(test)),
    expect(
        crate_result,
        reason = "a call to a peer fails as `CallError` says, which its caller matches on; the crate's own `Result` carries the errors of its P2P operations"
    )
)]

use std::time::Duration;

use bytes::Bytes;
use db::stream::signing::{
    accept_response, converse, ClientFrame, ClientSigningError, ServerFrame, SignedGraph,
    SignedRequest, SESSION_TIMEOUT,
};
use db::stream::{Duplex, FrameError as SessionFrameError};
use defra_core::TxnId;
use defra_pinc::{DefraProtocol, ProtocolSendStream, Reach, RESET_BUSY, RESET_UNKNOWN_SERVICE};
use futures::StreamExt;
use query::executor::{QueryRequest, QueryResponse};
use query::txn::WriteOutcome;
use regolith::sync::OnceCell;
use serde_bytes::ByteBuf;

use super::{StreamOperation, WRITE_LIMIT};
use crate::rpc::assembly::{Pieces, TooLong};
use crate::rpc::client::{CallError, RpcClient, LAST_READ};
use crate::rpc::frame::{self, Call, Failure, FrameError, Reader, Reply, VERSION};
use crate::rpc::sign_wire::{Ask, Signatures};

/// How long past the peer's own limit a session may take before the caller
/// gives up on it.
const SESSION_GRACE: Duration = Duration::from_secs(10);

impl RpcClient {
    /// A signing session that did not open. A call alone commits nothing,
    /// whether or not it was handed over: the write needs the caller's
    /// signatures.
    pub(in crate::rpc) fn signing_not_opened(&self, error: defra_pinc::Error) -> CallError {
        self.open_failed(error, true, Some(WriteOutcome::Aborted))
    }

    /// Runs the write `request` on the peer, signing each block the peer builds
    /// with `graph`, which holds the blocks the caller approved and the key
    /// that signs them. `txn` is a transaction the peer opened for this caller.
    /// A GraphQL error is in the response, as over HTTP.
    ///
    /// The request is checked against `graph` before anything is sent, and the
    /// peer's waves are answered only with the graph's own blocks. The write is
    /// never sent again: a stream that ends without the result says what is
    /// known of it, `aborted` while a wave was unanswered, `indeterminate`
    /// once every block was signed.
    pub async fn client_sign<G>(
        &self,
        request: QueryRequest,
        txn: Option<TxnId>,
        graph: &mut G,
    ) -> Result<QueryResponse, CallError>
    where
        G: SignedGraph,
    {
        let txn = txn.map(|txn| txn.to_string());
        let call = Call {
            version: VERSION,
            token: self.token.clone(),
            txn: txn.clone(),
            operation: StreamOperation::ClientSign {
                query: request.query.clone(),
                operation_name: request.operation_name.clone(),
                variables: request.variables.clone(),
                public_key: graph.public_key_hex().to_owned(),
            },
        };
        let signed = SignedRequest::new(request, txn.as_deref(), graph)
            .map_err(|error| CallError::Unapproved(error.to_string()))?;
        let body = call.encode().map_err(CallError::NotSent)?;
        let response_key = signed.response_key().to_owned();
        let opening = self.transport.open_defra_stream(
            &self.peer,
            self.addrs.clone(),
            DefraProtocol::RpcStream,
            body,
        );
        let (send, recv) = p2p::rt::time::timeout(WRITE_LIMIT, opening)
            .await
            .map_err(|_| {
                let reason = format!("the peer did not take the call within {WRITE_LIMIT:?}");
                self.no_answer(reason, Some(WriteOutcome::Aborted))
            })?
            .map_err(|error| self.signing_not_opened(error))?;
        let told = OnceCell::new();
        let mut transport = Duplex::new(
            Box::pin(answers(send)),
            Box::pin(replies(Reader::new(recv), &told, self.max_answer)),
        );
        let limit = SESSION_TIMEOUT + SESSION_GRACE;
        let session = p2p::rt::time::timeout(limit, converse(&mut transport, signed, graph)).await;
        let error = match session {
            Ok(Ok(response)) => {
                // Read to its end, so the peer's own last write is taken. The
                // response is held meanwhile, and no wait can lose it.
                let _ = p2p::rt::time::timeout(LAST_READ, transport.next()).await;
                return Ok(response);
            }
            Ok(Err(error)) => error,
            Err(_) => {
                let reason = "the peer did not end the signing session in time";
                return Err(self.no_answer(reason, Some(outcome(graph.is_complete()))));
            }
        };
        // A peer that answered and left stopped this half before the answer was
        // written, but what it said is still to be read.
        let lost_write = matches!(
            &error,
            db::Error::ClientSigning(ClientSigningError::Connection(_))
        );
        let mut heard = None;
        if lost_write && told.get().is_none() {
            let hear = async {
                while told.get().is_none() {
                    match transport.next().await {
                        Some(Ok(ServerFrame::Response(response))) => return Some(response),
                        Some(_) => {}
                        None => return None,
                    }
                }
                None
            };
            heard = p2p::rt::time::timeout(LAST_READ, hear).await.ok().flatten();
        }
        match (told.get(), heard) {
            (Some(Told::Refused(failure)), _) => return Err(CallError::Refused(failure.clone())),
            (Some(Told::Busy), _) => return Err(self.busy()),
            (Some(Told::NotServed), _) => return Err(self.not_served(true)),
            // The peer ran the write and sent its result: what the caller read
            // of it is all that is lost.
            (Some(Told::TooLong(reason)), _) => {
                return Err(self.no_answer(reason, Some(WriteOutcome::Indeterminate)))
            }
            // The result, taken as the session takes one: the peer ran the
            // write, so one that is not what was signed is at best undecided.
            (None, Some(response)) => {
                return accept_response(response, &response_key, graph)
                    .map_err(|error| self.no_answer(error, Some(WriteOutcome::Indeterminate)));
            }
            (None, None) => {}
        }
        // A peer that reports a success the caller did not see signed has run it.
        let reported = matches!(
            &error,
            db::Error::ClientSigning(
                ClientSigningError::Incomplete | ClientSigningError::DocumentId
            )
        );
        Err(self.no_answer(error, Some(outcome(reported || graph.is_complete()))))
    }
}

/// What the peer said besides frames the session reads: it refused the call,
/// the node found it had no place for the stream, or it serves no such
/// protocol; the last two are only known once the stream is read, since opening
/// it hands over the call without waiting.
enum Told {
    Refused(Failure),
    Busy,
    NotServed,
    /// The result went past the bound the caller holds.
    TooLong(String),
}

/// What is known of a write the caller's graph is `signed` all of: with a block
/// unsigned the peer could not commit it.
fn outcome(signed: bool) -> WriteOutcome {
    match signed {
        true => WriteOutcome::Indeterminate,
        false => WriteOutcome::Aborted,
    }
}

/// The caller's frames, written to the stream it keeps open until the result
/// arrives: the call carried the start, so only the answers are written.
fn answers(send: ProtocolSendStream) -> impl futures::Sink<ClientFrame, Error = SessionFrameError> {
    futures::sink::unfold(send, |mut send, frame| async move {
        let ClientFrame::Signatures(answer) = frame else {
            return Ok(send);
        };
        let signatures = answer
            .signatures
            .iter()
            .map(|signature| hex::decode(signature).map(ByteBuf::from))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| SessionFrameError::Protocol(error.to_string()))?;
        let message = Ask::Signatures(Signatures {
            wave: answer.wave,
            signatures,
        });
        match p2p::rt::time::timeout(WRITE_LIMIT, frame::write(&mut send, &message)).await {
            Ok(Ok(())) => Ok(send),
            Ok(Err(error)) => Err(lost(error)),
            Err(_) => Err(SessionFrameError::Connection(format!(
                "the peer took nothing for {WRITE_LIMIT:?}"
            ))),
        }
    })
}

/// What is still to be read of the peer.
enum Next {
    /// A frame, and whether one arrived before it.
    Frame(Reader, bool),
    /// The stream's end, once the result arrived.
    End(Reader),
}

/// The peer's frames: each wave, then the result. Reading on after the result
/// waits for the stream's end. The failure the peer refuses with, or that it
/// was busy, is kept in `told`.
fn replies<'a>(
    reader: Reader,
    told: &'a OnceCell<Told>,
    max_answer: usize,
) -> impl futures::Stream<Item = Result<ServerFrame, SessionFrameError>> + 'a {
    let first = Some(Next::Frame(reader, false));
    futures::stream::unfold(first, move |state| async move {
        let (mut reader, started) = match state? {
            Next::Frame(reader, started) => (reader, started),
            Next::End(reader) => {
                reader.end().await;
                return None;
            }
        };
        let frame = next_frame(&mut reader, told, started, max_answer).await;
        let next = match &frame {
            Ok(ServerFrame::Response(_)) => Some(Next::End(reader)),
            Ok(_) => Some(Next::Frame(reader, true)),
            Err(_) => None,
        };
        Some((frame, next))
    })
    .boxed()
}

/// One frame of the peer: a wave, or the result however many pieces it came in.
async fn next_frame(
    reader: &mut Reader,
    told: &OnceCell<Told>,
    mut started: bool,
    max_answer: usize,
) -> Result<ServerFrame, SessionFrameError> {
    let mut pieces: Option<Pieces> = None;
    loop {
        let reply = reader.read::<Reply>().await.map_err(|error| {
            note_refusal(told, started, &error, reader);
            lost(error)
        })?;
        started = true;
        match (reply, pieces.is_some()) {
            (Reply::Wave(wave), false) => {
                let blocks = wave
                    .blocks
                    .into_iter()
                    .map(|block| Bytes::from(block.into_vec()))
                    .collect();
                return Ok(ServerFrame::Wave {
                    wave: wave.wave,
                    blocks,
                });
            }
            (Reply::Ok(body), false) => {
                if let Err(error) = TooLong::past(max_answer, body.len()) {
                    let _ = told.set(Told::TooLong(error.to_string()));
                    return Err(SessionFrameError::Protocol(error.to_string()));
                }
                return response(&body);
            }
            (Reply::Chunk(chunk), _) => {
                let kept = pieces.get_or_insert_with(|| Pieces::new(max_answer));
                if let Err(error) = kept.push(&chunk) {
                    let _ = told.set(Told::TooLong(error.to_string()));
                    return Err(SessionFrameError::Protocol(error.to_string()));
                }
            }
            (Reply::End, true) => {
                let whole = pieces.take().map(Pieces::into_bytes).unwrap_or_default();
                return response(&whole);
            }
            (Reply::Error(failure), false) => {
                let message = failure.message.clone();
                let _ = told.set(Told::Refused(failure));
                return Err(SessionFrameError::Protocol(message));
            }
            _ => return Err(SessionFrameError::Protocol("a malformed message".into())),
        }
    }
}

fn response(body: &[u8]) -> Result<ServerFrame, SessionFrameError> {
    serde_json::from_slice::<QueryResponse>(body)
        .map(ServerFrame::Response)
        .map_err(|error| SessionFrameError::Protocol(error.to_string()))
}

/// A reset with `RESET_BUSY` says the peer had no place for the stream, and one
/// with `RESET_UNKNOWN_SERVICE` that it serves no such protocol, but only
/// before it has sent anything: after a frame, or some of one, they are a stream lost like any
/// other, with the outcome of what was signed.
fn note_refusal(told: &OnceCell<Told>, arrived: bool, error: &FrameError, replies: &Reader) {
    let started = arrived || replies.holds_bytes();
    let FrameError::Stream(error) = error else {
        return;
    };
    match error.reach() {
        Reach::Reset(RESET_BUSY) if !started => {
            let _ = told.set(Told::Busy);
        }
        Reach::Reset(RESET_UNKNOWN_SERVICE) if !started => {
            let _ = told.set(Told::NotServed);
        }
        _ => {}
    }
}

fn lost(error: FrameError) -> SessionFrameError {
    match error {
        FrameError::TooLarge(..) => SessionFrameError::TooLarge,
        error => SessionFrameError::Connection(error.to_string()),
    }
}

#[cfg(test)]
#[path = "sign_client_tests.rs"]
mod tests;
