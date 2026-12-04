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
/// surface's request context. Any `FnOnce(request, signing, txn) -> future`
/// is one.
pub trait SignedExecution {
    /// The running mutation.
    type Run: Future<Output = QueryResponse>;

    /// Run `request` signing with `signing`, inside `txn` when it names one.
    fn execute(
        self,
        request: QueryRequest,
        signing: SigningConfig,
        txn: Option<TransactionHandle>,
    ) -> Self::Run;
}

impl<X, F> SignedExecution for X
where
    X: FnOnce(QueryRequest, SigningConfig, Option<TransactionHandle>) -> F,
    F: Future<Output = QueryResponse>,
{
    type Run = F;

    fn execute(
        self,
        request: QueryRequest,
        signing: SigningConfig,
        txn: Option<TransactionHandle>,
    ) -> F {
        self(request, signing, txn)
    }
}

/// Whether the session may run `start`: one unencrypted create of one
/// document, or one update or delete of a single document.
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
            query::MutationType::Add => mutations[0].create_input.len() == 1,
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
/// caller's own key; anything else ends the session without a frame. While
/// `execution` runs the mutation, each wave its signer asks for goes out as
/// one [`ServerFrame::Wave`], and the next waits for this one's answer. An
/// answer the ledger refuses fails the signing, and the refusal is final for
/// the session. The result goes out as [`ServerFrame::Response`], the last
/// frame. The session ends early, without a frame, when the bearer expires,
/// the transport closes, or the client breaks the frame order while a wave is
/// open; a transport keep-alive is not a break, and is skipped wherever it
/// arrives. The surface bounds the whole session by [`current_lifetime`].
pub async fn serve<T, X>(
    transport: &mut T,
    caller: &Did,
    expiration: u64,
    limits: QueryLimits,
    execution: X,
) where
    T: Sink<ServerFrame, Error = FrameError> + Stream<Item = Inbound> + Unpin,
    X: SignedExecution,
{
    let Some(Inbound::Start(start)) = transport.next().await else {
        return;
    };
    if current_lifetime(expiration).is_none() || !accepted_mutation(&start, limits) {
        return;
    }
    let Ok(public) =
        crypto::public_key_from_string(crypto::KeyType::Ed25519, &start.public_key_hex)
    else {
        return;
    };
    let public: Arc<dyn crypto::PublicKey> = Arc::from(public);
    if public.did().ok().as_deref() != Some(caller.as_str()) {
        return;
    }
    let txn: Option<TransactionHandle> = match start.txn_id.as_deref().map(str::parse).transpose() {
        Ok(txn) => txn,
        Err(_) => return,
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
    let execution = execution.execute(request, signing, txn).fuse();
    futures::pin_mut!(execution);
    enum Event {
        Done(QueryResponse),
        Wave(Option<Wave>),
        Incoming(Option<Inbound>),
    }
    loop {
        if current_lifetime(expiration).is_none() {
            return;
        }
        let event = {
            let wave = waves.next().fuse();
            let incoming = transport.next().fuse();
            futures::pin_mut!(wave, incoming);
            futures::select! {
                result = execution => Event::Done(result),
                request = wave => Event::Wave(request),
                message = incoming => Event::Incoming(message),
            }
        };
        match event {
            Event::Done(result) => {
                let _ = send(transport, ServerFrame::Response(result)).await;
                return;
            }
            Event::Wave(Some(Wave { payloads, answer })) => {
                if current_lifetime(expiration).is_none() {
                    return;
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
                    return;
                }
                let signatures = loop {
                    match transport.next().await {
                        Some(Inbound::Signatures(signatures)) => break ledger.answer(signatures),
                        Some(Inbound::Malformed(reason)) => break ledger.malformed(reason),
                        // A transport keep-alive has nothing for the session:
                        // the answer it waits for may still come.
                        Some(Inbound::KeepAlive) => continue,
                        _ => return,
                    }
                };
                if current_lifetime(expiration).is_none() || answer.send(signatures).is_err() {
                    return;
                }
            }
            Event::Incoming(Some(Inbound::Signatures(signatures))) => {
                let _ = ledger.answer(signatures);
            }
            Event::Incoming(Some(Inbound::Malformed(reason) | Inbound::Unreadable(reason))) => {
                let _ = ledger.malformed(reason);
            }
            Event::Incoming(Some(Inbound::Start(_))) => {
                let _ = ledger.malformed("the session has already started".to_owned());
            }
            Event::Incoming(Some(Inbound::KeepAlive)) => {}
            Event::Wave(None) | Event::Incoming(None) => return,
        }
    }
}
