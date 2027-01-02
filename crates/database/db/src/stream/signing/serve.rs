//! The server's side of a client-sign session.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use defra_core::signing::{SigningConfig, SigningKeyType};
use futures::{FutureExt, Sink, SinkExt, Stream, StreamExt};
use identity::Did;
use query::executor::{QueryRequest, QueryResponse};
use query::txn::TransactionHandle;
use query::QueryLimits;
use web_time::{SystemTime, UNIX_EPOCH};

use super::signer::{SessionSigner, Wave};
use super::waves::SigningWaves;
use super::{Inbound, ServerFrame, SessionStart};
use crate::stream::FrameError;

/// The longest a session runs, however long its bearer lasts.
pub const SESSION_TIMEOUT: Duration = Duration::from_secs(90);

/// How long a session may still run at `now` (since the Unix epoch) under a
/// bearer that expires at `expiration` (seconds since the Unix epoch): until
/// the bearer expires, at most [`SESSION_TIMEOUT`]. `None` once it expired.
pub fn session_lifetime(now: Duration, expiration: u64) -> Option<Duration> {
    let remaining = Duration::from_secs(expiration).checked_sub(now)?;
    (!remaining.is_zero()).then_some(remaining.min(SESSION_TIMEOUT))
}

/// [`session_lifetime`] now.
pub fn current_lifetime(expiration: u64) -> Option<Duration> {
    session_lifetime(
        SystemTime::now().duration_since(UNIX_EPOCH).ok()?,
        expiration,
    )
}

/// Runs the session's one mutation with the session's signer, in the
/// surface's request context: `request`, signing with `signing`, inside `txn`
/// when it names one. Any `Fn(request, signing, txn) -> future` is one, so a
/// transport that takes a second operation runs it the same way.
pub trait SignedExecution<Run>:
    Fn(QueryRequest, SigningConfig, Option<TransactionHandle>) -> Run
{
}

impl<X, Run> SignedExecution<Run> for X where
    X: Fn(QueryRequest, SigningConfig, Option<TransactionHandle>) -> Run
{
}

/// Whether a finished session leaves its transport able to take another one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEnd {
    /// The response went out for a clean operation: a new start may follow.
    Reusable,
    /// The session ended for good: it expired, closed, was refused, or its
    /// operation failed.
    Closed,
}

/// What the surface decides for each operation, after the session accepted its
/// start and before the mutation runs: whether the operation may run now. The
/// HTTP surface asks the core for node access again, so a grant withdrawn
/// between two operations on one socket is seen by the second; `&(|| async
/// { true })` admits every start the session accepts.
pub trait SignedAdmission<Check>: Fn() -> Check {}

impl<X, Check> SignedAdmission<Check> for X where X: Fn() -> Check {}

/// Whether the session may run `start`: one unencrypted create of one or
/// more documents, or one update or delete of a single document.
fn accepted_mutation(start: &SessionStart, limits: QueryLimits) -> bool {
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
                super::update::single_document_target(&mutations[0]).is_some()
                    && !mutations[0].update_input.is_empty()
            }
            query::MutationType::Delete => {
                super::delete::single_document_target(&mutations[0]).is_some()
            }
            _ => false,
        }
}

/// Why a session does not take the key its start names.
///
/// The key is Ed25519, in lowercase hex: the hex text is what every block the
/// session signs records as its signer, and so what a created document's ID is
/// made of, so one key has one spelling.
#[derive(Debug, thiserror::Error)]
#[error("the public key is not valid: client signing takes an Ed25519 public key in hex")]
struct InvalidKey;

/// Send one frame; `false` ends the session. A frame too large for the
/// transport is answered with [`ServerFrame::MessageTooLarge`].
async fn send<T>(transport: &mut T, frame: ServerFrame) -> bool
where
    T: Sink<ServerFrame, Error = FrameError> + Unpin,
{
    match transport.send(frame).await {
        Ok(()) => true,
        Err(FrameError::TooLarge) => {
            let _ = transport.send(ServerFrame::MessageTooLarge).await;
            false
        }
        Err(_) => false,
    }
}

/// Serve one session for `caller`, whose bearer expires at `expiration`
/// (seconds since the Unix epoch), on `transport`.
///
/// The first frame must start a mutation the session accepts, signed by the
/// caller's own key; anything else ends the session without a frame, except a
/// key that is not an Ed25519 public key in lowercase hex, which is answered
/// with a [`ServerFrame::Response`] that says so before the session ends. While
/// `execution` runs the mutation, each wave its signer asks for goes out as
/// one [`ServerFrame::Wave`], and the next waits for this one's answer. An
/// answer the ledger refuses fails the signing, and the refusal is final for
/// the session. The result goes out as [`ServerFrame::Response`], the last
/// frame. The session ends early, without a frame, when the bearer expires,
/// the transport closes, or the client breaks the frame order while a wave is
/// open; a transport keep-alive is not a break, and is skipped wherever it
/// arrives, before the start included. The surface bounds the whole session
/// by [`current_lifetime`].
///
/// Returns [`SessionEnd::Reusable`] once a clean response went out, so the
/// same transport may take another start with a fresh ledger; a refusal or a
/// failed operation ends it for good. `admission` decides, per operation and
/// after its start is accepted, whether it may run at all; a surface that
/// rechecks node access between operations on one socket answers there.
pub async fn serve<T, X, Run, A, Check>(
    transport: &mut T,
    caller: &Did,
    expiration: u64,
    limits: QueryLimits,
    execution: X,
    admission: A,
) -> SessionEnd
where
    T: Sink<ServerFrame, Error = FrameError> + Stream<Item = Inbound> + Unpin,
    X: SignedExecution<Run>,
    Run: Future<Output = QueryResponse>,
    A: SignedAdmission<Check>,
    Check: Future<Output = bool>,
{
    let start = loop {
        match transport.next().await {
            // A keep-alive has nothing for the session, the start included.
            Some(Inbound::KeepAlive) => continue,
            Some(Inbound::Start(start)) => break start,
            _ => return SessionEnd::Closed,
        }
    };
    if current_lifetime(expiration).is_none() || !accepted_mutation(&start, limits) {
        return SessionEnd::Closed;
    }
    let Some(public) =
        crypto::public_key_from_canonical_hex(crypto::KeyType::Ed25519, &start.public_key_hex)
    else {
        let refusal = QueryResponse::error(InvalidKey.to_string());
        send(transport, ServerFrame::Response(refusal)).await;
        return SessionEnd::Closed;
    };
    let public: Arc<dyn crypto::PublicKey> = Arc::from(public);
    if public.did().ok().as_deref() != Some(caller.as_str()) {
        return SessionEnd::Closed;
    }
    if !admission().await || current_lifetime(expiration).is_none() {
        return SessionEnd::Closed;
    }
    let txn: Option<TransactionHandle> = match start.txn_id.as_deref().map(str::parse).transpose() {
        Ok(txn) => txn,
        Err(_) => return SessionEnd::Closed,
    };
    let (signer, mut waves) = SessionSigner::new(public.clone());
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
    request.identity = Some(caller.clone());
    let mut ledger = SigningWaves::new(public);
    let execution = execution(request, signing, txn).fuse();
    futures::pin_mut!(execution);
    enum Event {
        Done(QueryResponse),
        Wave(Wave),
        Incoming(Option<Inbound>),
    }
    // The signer asks for waves only while it holds the session's signer; an
    // execution that drops its `SigningConfig` early ends the channel while
    // its result is still coming, so that branch is dropped rather than read
    // as the session's end. A finished receiver yields `None` on every poll,
    // so it must not stay in the select.
    let mut waves_open = true;
    loop {
        if current_lifetime(expiration).is_none() {
            return SessionEnd::Closed;
        }
        let event = if waves_open {
            let wave = waves.next().fuse();
            let incoming = transport.next().fuse();
            futures::pin_mut!(wave, incoming);
            futures::select! {
                result = execution => Event::Done(result),
                request = wave => match request {
                    // The last signing round finished: keep waiting for the
                    // execution's own result and the transport.
                    None => {
                        waves_open = false;
                        continue;
                    }
                    Some(wave) => Event::Wave(wave),
                },
                message = incoming => Event::Incoming(message),
            }
        } else {
            let incoming = transport.next().fuse();
            futures::pin_mut!(incoming);
            futures::select! {
                result = execution => Event::Done(result),
                message = incoming => Event::Incoming(message),
            }
        };
        match event {
            Event::Done(result) => {
                let reusable = !result.has_errors() && !ledger.is_refused();
                let sent = send(transport, ServerFrame::Response(result)).await;
                return if sent && reusable {
                    SessionEnd::Reusable
                } else {
                    SessionEnd::Closed
                };
            }
            Event::Wave(Wave { payloads, answer }) => {
                if current_lifetime(expiration).is_none() {
                    return SessionEnd::Closed;
                }
                let number = match ledger.open(&payloads) {
                    Ok(number) => number,
                    Err(refused) => {
                        let _ = answer.send(Err(refused));
                        continue;
                    }
                };
                let blocks = payloads.into_iter().map(Bytes::from_owner).collect();
                if !send(
                    transport,
                    ServerFrame::Wave {
                        wave: number,
                        blocks,
                    },
                )
                .await
                {
                    return SessionEnd::Closed;
                }
                let signatures = loop {
                    match transport.next().await {
                        Some(Inbound::Signatures(signatures)) => break ledger.answer(signatures),
                        Some(Inbound::Malformed(reason)) => break ledger.malformed(reason),
                        // A transport keep-alive has nothing for the session:
                        // the answer it waits for may still come.
                        Some(Inbound::KeepAlive) => continue,
                        _ => return SessionEnd::Closed,
                    }
                };
                if current_lifetime(expiration).is_none() || answer.send(signatures).is_err() {
                    return SessionEnd::Closed;
                }
            }
            Event::Incoming(Some(Inbound::Signatures(signatures))) => {
                let _ = ledger.answer(signatures);
            }
            Event::Incoming(Some(Inbound::Malformed(reason) | Inbound::Unreadable(reason))) => {
                let _ = ledger.malformed(reason);
            }
            // The session reads its start before this loop, so a second one
            // is a client breaking the frame order: it ends the session at
            // once rather than letting the mutation answer it.
            Event::Incoming(Some(Inbound::Start(_))) => return SessionEnd::Closed,
            Event::Incoming(Some(Inbound::KeepAlive)) => {}
            Event::Incoming(None) => return SessionEnd::Closed,
        }
    }
}
