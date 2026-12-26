//! Runs operations of the node API on a peer.
#![cfg_attr(
    all(dylint_lib = "defra_code_shape", not(test)),
    expect(
        crate_result,
        reason = "a call to a peer fails as `CallError` says, which its caller matches on; the crate's own `Result` carries the errors of its P2P operations"
    )
)]

use std::time::Duration;

use defra_core::TxnId;
use defra_pinc::{
    DefraProtocol, PincTransport, Reach, RESET_BUSY, RESET_MESSAGE_TOO_LARGE, RESET_STALLED,
    RESET_UNKNOWN_SERVICE,
};
use p2p::transport::{PeerAddr, PeerId};
use query::executor::{QueryRequest, QueryResponse};
use query::txn::WriteOutcome;
use serde::{Deserialize, Serialize};

use super::assembly::{Pieces, TooLong, DEFAULT_MAX_ANSWER};
use super::frame::{self, Call, Failure, FrameError, Operation, Reader, Reply, VERSION};

/// How long a peer that sent its whole answer has to end the stream.
pub(super) const LAST_READ: Duration = Duration::from_secs(1);

/// Why an operation on a peer gave no result.
#[derive(Debug, thiserror::Error)]
pub enum CallError {
    /// The peer answered with a failure.
    #[error(transparent)]
    Refused(Failure),
    /// The call was not sent.
    #[error(transparent)]
    NotSent(FrameError),
    /// The request is not the write the caller approved to sign: nothing was
    /// sent.
    #[error("{0}")]
    Unapproved(String),
    /// The pieces of an upload could not be read from their source. The stream
    /// was dropped, which stops what the peer did with the pieces it had; for
    /// an import, `outcome` says whether any reached it.
    #[error("the upload's source failed: {reason}")]
    Source {
        reason: String,
        outcome: Option<WriteOutcome>,
    },
    /// The peer ran nothing.
    #[error("peer {peer} is busy: too many open requests")]
    Busy { peer: String },
    /// The peer was never reached: this node could not dial it or finish the
    /// handshake, or its allowlist refused this node. Nothing was sent, so a
    /// write's `outcome` is `aborted`.
    #[error("could not reach peer {peer}: {reason}")]
    Unreachable {
        peer: String,
        reason: String,
        outcome: Option<WriteOutcome>,
    },
    /// The peer is there and serves no API over P2P. It ran nothing, so a
    /// write's `outcome` is `aborted`.
    #[error("peer {peer} does not serve its API over P2P")]
    NotServed {
        peer: String,
        outcome: Option<WriteOutcome>,
    },
    /// No answer came after something was sent. For a write, `outcome` says
    /// whether the peer may have run it: `aborted` when the call never reached
    /// what runs it.
    #[error("no answer from peer {peer}: {reason}")]
    NoAnswer {
        peer: String,
        reason: String,
        outcome: Option<WriteOutcome>,
    },
}

#[derive(Deserialize)]
struct Begun {
    id: u64,
}

#[derive(Deserialize)]
struct Outcome {
    outcome: String,
}

/// A client of the node API of one peer, acting as the identity in its token.
/// It never sends an operation twice.
#[derive(Clone)]
pub struct RpcClient {
    pub(super) transport: PincTransport,
    pub(super) peer: PeerId,
    pub(super) addrs: Vec<PeerAddr>,
    pub(super) token: Option<String>,
    /// The most bytes of one answer sent in pieces this client holds.
    pub(super) max_answer: usize,
}

impl RpcClient {
    /// `addrs` are dialed when the nodes share no connection. `token` names
    /// the peer's ID as its audience; without one the calls are anonymous.
    pub fn new(
        transport: PincTransport,
        peer: PeerId,
        addrs: Vec<PeerAddr>,
        token: Option<String>,
    ) -> Self {
        Self {
            transport,
            peer,
            addrs,
            token,
            max_answer: DEFAULT_MAX_ANSWER,
        }
    }

    /// This client, holding at most `bytes` of one answer sent in pieces, in
    /// place of the default: a call, a client-signing result or a subscription
    /// item that goes past it is an error naming the bound, and nothing more is
    /// read.
    pub fn with_max_answer(mut self, bytes: usize) -> Self {
        self.max_answer = bytes;
        self
    }

    /// Runs `request` on the peer, in the peer's transaction `txn` when it
    /// names one. A GraphQL error is in the response, as over HTTP.
    pub async fn execute(
        &self,
        request: QueryRequest,
        txn: Option<TxnId>,
    ) -> Result<QueryResponse, CallError> {
        let enable_signing = request.context.signing_override();
        let operation = Operation::Graphql {
            query: request.query,
            operation_name: request.operation_name,
            variables: request.variables,
            enable_signing,
        };
        self.json(txn, operation).await
    }

    pub async fn begin_transaction(&self, read_only: bool) -> Result<TxnId, CallError> {
        let begun: Begun = self
            .json(None, Operation::BeginTransaction { read_only })
            .await?;
        begun
            .id
            .to_string()
            .parse()
            .map_err(|_| self.no_answer("the transaction id is invalid", None))
    }

    pub async fn commit_transaction(&self, txn: TxnId) -> Result<(), CallError> {
        self.call(Some(txn), Operation::CommitTransaction)
            .await
            .map(drop)
    }

    pub async fn discard_transaction(&self, txn: TxnId) -> Result<(), CallError> {
        self.call(Some(txn), Operation::DiscardTransaction)
            .await
            .map(drop)
    }

    /// What became of transaction `txn`, as the HTTP API names it.
    pub async fn transaction_outcome(&self, txn: TxnId) -> Result<String, CallError> {
        let outcome: Outcome = self.json(Some(txn), Operation::TransactionOutcome).await?;
        Ok(outcome.outcome)
    }

    pub(super) async fn json<T>(
        &self,
        txn: Option<TxnId>,
        operation: Operation,
    ) -> Result<T, CallError>
    where
        T: serde::de::DeserializeOwned,
    {
        let may_write = operation.may_write();
        let body = self.call(txn, operation).await?;
        serde_json::from_slice(&body).map_err(|error| self.no_answer(error, undecided(may_write)))
    }

    /// Sends one operation and reads its whole answer, or the reason there is
    /// none.
    pub async fn call(
        &self,
        txn: Option<TxnId>,
        operation: Operation,
    ) -> Result<Vec<u8>, CallError> {
        let may_write = operation.may_write();
        self.send(txn, operation, may_write).await
    }

    /// Sends `operation` as it is written, whether or not it is one of the
    /// node API: the peer alone decides, and answers as it does for [`call`].
    /// The peer may have run it, as far as the caller can tell. It is there
    /// for the integration tests, whose `CallPeer` action sends a raw
    /// operation through it; a caller of the node API uses [`call`].
    ///
    /// [`call`]: Self::call
    #[doc(hidden)]
    pub async fn call_raw(
        &self,
        txn: Option<TxnId>,
        operation: serde_json::Value,
    ) -> Result<Vec<u8>, CallError> {
        self.send(txn, operation, true).await
    }

    async fn send<O>(
        &self,
        txn: Option<TxnId>,
        operation: O,
        may_write: bool,
    ) -> Result<Vec<u8>, CallError>
    where
        O: Serialize,
    {
        let call = Call {
            version: VERSION,
            token: self.token.clone(),
            txn: txn.map(|txn| txn.to_string()),
            operation,
        };
        let body = call.encode().map_err(CallError::NotSent)?;
        let addrs = self.addrs.clone();
        let (mut send, recv) = self
            .transport
            .open_defra_stream(&self.peer, addrs, DefraProtocol::Rpc, body)
            .await
            .map_err(|error| self.call_not_opened(error, may_write))?;
        // A peer that already stopped the stream still sent its answer.
        let ended = send.finish().await;
        let mut replies = frame::Reader::new(recv);
        let mut result = Pieces::new(self.max_answer);
        let mut chunked = false;
        let answer = loop {
            let reply = replies.read().await.map_err(|error| {
                self.read_stopped(error, ended.as_ref().err(), may_write, chunked, &replies)
            })?;
            match reply {
                Reply::Ok(body) if !chunked => {
                    TooLong::past(self.max_answer, body.len())
                        .map_err(|error| self.no_answer(error, undecided(may_write)))?;
                    break Ok(body.into_vec());
                }
                Reply::Chunk(chunk) => {
                    chunked = true;
                    result
                        .push(&chunk)
                        .map_err(|error| self.no_answer(error, undecided(may_write)))?;
                }
                Reply::End if chunked => break Ok(result.into_bytes()),
                Reply::Error(failure) if !chunked => break Err(CallError::Refused(failure)),
                Reply::Ok(_)
                | Reply::End
                | Reply::Error(_)
                | Reply::Ready
                | Reply::Data(_)
                | Reply::ResyncRequired
                | Reply::Complete
                | Reply::Wave(_) => {
                    return Err(self.no_answer("a malformed result", undecided(may_write)))
                }
            }
        };
        // Leaving before the end would tell the peer its answer was not taken.
        // One that never ends the stream does not hold the answer back.
        let _ = p2p::rt::time::timeout(LAST_READ, replies.end()).await;
        answer
    }

    /// What a read of `replies` that failed came to, given how the request
    /// half ended. The peer has `started` when a frame of it arrived
    /// (`arrived`) or some of one is held in `replies`. The end of the request
    /// half is the peer's refusal when the read says nothing of its own and the
    /// peer has said nothing before it.
    pub(super) fn read_stopped(
        &self,
        error: FrameError,
        ended: Option<&defra_pinc::Error>,
        may_write: bool,
        arrived: bool,
        replies: &Reader,
    ) -> CallError {
        let refusal = ended
            .filter(|_| !arrived && !replies.holds_bytes() && error.says_nothing())
            .and_then(|ended| self.refused_by(ended, may_write));
        refusal.unwrap_or_else(|| self.lost_reading(error, may_write, arrived, replies))
    }

    /// A stream that ended without its answer, read through `replies`: the one
    /// place a read that failed is told, by calls, subscriptions and backups
    /// alike, which takes what the peer already said from the reader, so that
    /// no path can leave it out. `arrived` is whether a frame of the peer was
    /// read before; some of one held in `replies` counts as well, since once
    /// the peer has said anything no reset says it is busy, serves nothing, or
    /// ran nothing.
    pub(super) fn lost_reading(
        &self,
        error: FrameError,
        may_write: bool,
        arrived: bool,
        replies: &Reader,
    ) -> CallError {
        let started = arrived || replies.holds_bytes();
        self.stopped(error, may_write, undecided(may_write), started)
    }

    /// A call that did not open. One lost with its connection may have been
    /// carried by it, so a write is undecided.
    pub(super) fn call_not_opened(&self, error: defra_pinc::Error, may_write: bool) -> CallError {
        self.open_failed(error, may_write, undecided(may_write))
    }

    /// A stream that did not open, told apart in the one place every call,
    /// subscription, signing session and backup uses. `lost` is what a write is
    /// when the connection closed at the open, which only the surface knows: a
    /// call may have been carried, a signing session or a backup's call alone
    /// commits nothing.
    pub(super) fn open_failed(
        &self,
        error: defra_pinc::Error,
        may_write: bool,
        lost: Option<WriteOutcome>,
    ) -> CallError {
        self.stopped(error.into(), may_write, lost, false)
    }

    /// What it came to that a stream stopped with `error`, whether it was
    /// opening, written, finished or read. `lost` is the outcome of a write
    /// that is lost with something sent, and `started` is whether any frame of
    /// the peer arrived: once one has, the peer has run the request, so no
    /// reset says the peer is busy, serves nothing, or ran nothing.
    ///
    /// `aborted` is for the errors that say nothing was run, and for no other:
    /// [`defra_pinc::Reach`] lists them, the peer's resets below name theirs,
    /// and every other error, a new one included, is a lost answer.
    fn stopped(
        &self,
        error: FrameError,
        may_write: bool,
        lost: Option<WriteOutcome>,
        started: bool,
    ) -> CallError {
        let FrameError::Stream(error) = error else {
            return self.no_answer(error, lost);
        };
        let ran_nothing = may_write.then_some(WriteOutcome::Aborted);
        match error.reach() {
            Reach::NoConnection if !started => CallError::Unreachable {
                peer: self.peer.to_string(),
                reason: error.to_string(),
                outcome: ran_nothing,
            },
            Reach::NothingSent if !started => self.no_answer(error, ran_nothing),
            Reach::Reset(code) if !started => match code {
                RESET_BUSY => self.busy(),
                RESET_UNKNOWN_SERVICE => self.not_served(may_write),
                // The peer resets with these before it runs anything.
                RESET_MESSAGE_TOO_LARGE | RESET_STALLED => self.no_answer(error, ran_nothing),
                _ => self.no_answer(error, lost),
            },
            _ => self.no_answer(error, lost),
        }
    }

    /// What the end of the request half says when it is a refusal: a peer with
    /// no place for the stream, or one that serves nothing. Like the same reset
    /// read from the stream, it counts only before a frame of the peer.
    pub(super) fn refused_by(
        &self,
        ended: &defra_pinc::Error,
        may_write: bool,
    ) -> Option<CallError> {
        match ended.reach() {
            Reach::Reset(RESET_BUSY) => Some(self.busy()),
            Reach::Reset(RESET_UNKNOWN_SERVICE) => Some(self.not_served(may_write)),
            _ => None,
        }
    }

    pub(super) fn not_served(&self, may_write: bool) -> CallError {
        CallError::NotServed {
            peer: self.peer.to_string(),
            outcome: may_write.then_some(WriteOutcome::Aborted),
        }
    }

    pub(super) fn busy(&self) -> CallError {
        CallError::Busy {
            peer: self.peer.to_string(),
        }
    }

    pub(super) fn no_answer(
        &self,
        reason: impl std::fmt::Display,
        outcome: Option<WriteOutcome>,
    ) -> CallError {
        CallError::NoAnswer {
            peer: self.peer.to_string(),
            reason: reason.to_string(),
            outcome,
        }
    }
}

/// What is known of an operation that may have run.
fn undecided(may_write: bool) -> Option<WriteOutcome> {
    may_write.then_some(WriteOutcome::Indeterminate)
}

#[cfg(test)]
pub(super) mod tests {
    use p2p::P2PTransport;

    use super::*;

    /// Takes every call, says so, and gives no answer: it leaves at once, or
    /// stays until its deadline.
    struct NoAnswers {
        stays: bool,
        taken: nuclei::sync::mpsc::Sender<Vec<u8>>,
    }

    #[async_trait::async_trait]
    impl defra_pinc::StreamHandler for NoAnswers {
        async fn handle(&self, stream: &mut defra_pinc::InboundStream) {
            self.taken.try_send(stream.request.to_vec()).unwrap();
            if self.stays {
                std::future::pending().await
            }
        }
    }

    pub(in crate::rpc) async fn endpoint(
        defra_protocols: Vec<defra_pinc::DefraRegistration>,
    ) -> PincTransport {
        let config = defra_pinc::PincEndpointConfig {
            defra_protocols,
            ..defra_pinc::PincEndpointConfig::new(
                defra_pinc::PeerSeeds::generate().unwrap(),
                (std::net::Ipv4Addr::LOCALHOST, 0).into(),
            )
        };
        let edge = edge::testing::edge();
        defra_pinc::spawn_endpoint(config, edge).await.unwrap().0
    }

    /// A client of a node that takes calls and answers none of them, and what
    /// that node took.
    async fn unanswered(
        stays: bool,
        deadline: Duration,
    ) -> (RpcClient, nuclei::sync::mpsc::Receiver<Vec<u8>>) {
        let (taken, calls) = nuclei::sync::mpsc::channel(64);
        let target = endpoint(vec![defra_pinc::DefraRegistration::new(
            DefraProtocol::Rpc,
            deadline,
            std::sync::Arc::new(NoAnswers { stays, taken }),
        )])
        .await;
        let addrs = target.listen_addresses().await.unwrap();
        let peer = target.local_peer_id().clone();
        (
            RpcClient::new(endpoint(Vec::new()).await, peer, addrs, None),
            calls,
        )
    }

    async fn took(calls: &mut nuclei::sync::mpsc::Receiver<Vec<u8>>) {
        p2p::rt::time::timeout(LONG / 3, calls.recv())
            .await
            .expect("the peer takes the call in time")
            .expect("the peer took the call");
    }

    const ADD: &str = "mutation { add_Users(input: []) { _docID } }";
    const LONG: Duration = Duration::from_secs(30);

    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.lost_answer")]
    fn a_write_the_peer_took_and_did_not_answer_is_sent_once() {
        let run = edge::testing::edge().block_on(async {
            let (client, mut calls) = unanswered(false, LONG).await;
            let error = client.execute(QueryRequest::new(ADD), None).await;
            assert!(
                matches!(
                    &error,
                    Err(CallError::NoAnswer {
                        outcome: Some(WriteOutcome::Indeterminate),
                        ..
                    })
                ),
                "{error:?}"
            );
            took(&mut calls).await;
            assert!(calls.try_recv().is_err(), "the write was sent again");
        });
        run.unwrap();
    }

    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.limits")]
    fn a_call_past_a_peers_places_is_told_the_peer_is_busy() {
        let run = edge::testing::edge().block_on(async {
            let (client, mut calls) = unanswered(true, LONG).await;
            let mut held = Vec::new();
            for _ in 0..32 {
                let client = client.clone();
                held.push(edge::testing::edge().spawn(async move {
                    let _ = client.execute(QueryRequest::new(ADD), None).await;
                }));
                took(&mut calls).await;
            }
            let error = client.execute(QueryRequest::new(ADD), None).await;
            let error = error.unwrap_err().to_string();
            assert!(
                error.ends_with(" is busy: too many open requests"),
                "{error}"
            );
            assert!(calls.try_recv().is_err(), "a refused call runs nothing");
            assert_eq!(telemetry::p2p_rpc_streams_refused_count(), 1);
            held.iter().for_each(edge::Task::abort);
        });
        run.unwrap();
    }

    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.limits")]
    fn a_call_ends_at_its_deadline() {
        let run = edge::testing::edge().block_on(async {
            let (client, mut calls) = unanswered(true, Duration::from_millis(50)).await;
            let call = client.execute(QueryRequest::new(ADD), None);
            let error = p2p::rt::time::timeout(LONG / 3, call)
                .await
                .expect("the peer ends the call");
            assert!(
                matches!(error, Err(CallError::NoAnswer { .. })),
                "{error:?}"
            );
            took(&mut calls).await;
        });
        run.unwrap();
    }

    /// Says each of `replies` and then goes quiet without ending the stream,
    /// so a caller that waits for more is left waiting to the deadline.
    pub(in crate::rpc) struct Says(pub Vec<Reply>);

    #[async_trait::async_trait]
    impl defra_pinc::StreamHandler for Says {
        async fn handle(&self, stream: &mut defra_pinc::InboundStream) {
            for reply in &self.0 {
                frame::write(&mut stream.send, reply).await.unwrap();
            }
            std::future::pending().await
        }
    }

    /// A client of a node that says `replies` to what it is asked on
    /// `protocol`, holding at most `max_answer` bytes of an answer.
    pub(in crate::rpc) async fn hearing(
        protocol: DefraProtocol,
        replies: Vec<Reply>,
        max_answer: usize,
    ) -> RpcClient {
        let target = endpoint(vec![defra_pinc::DefraRegistration::new(
            protocol,
            LONG,
            std::sync::Arc::new(Says(replies)),
        )])
        .await;
        let addrs = target.listen_addresses().await.unwrap();
        let peer = target.local_peer_id().clone();
        RpcClient::new(endpoint(Vec::new()).await, peer, addrs, None).with_max_answer(max_answer)
    }

    pub(in crate::rpc) fn chunk(bytes: usize) -> Reply {
        Reply::Chunk(serde_bytes::ByteBuf::from(vec![b'x'; bytes]))
    }

    /// An answer that goes past what the caller holds is not read to its end:
    /// the call fails at the piece that passes the bound, naming it, while
    /// the peer is still sending, and a write is left `indeterminate` since the
    /// peer ran it.
    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.message_size.answer")]
    fn an_answer_past_the_callers_bound_stops_the_read_and_says_so() {
        let run = edge::testing::edge().block_on(async {
            let client = hearing(DefraProtocol::Rpc, vec![chunk(40), chunk(40)], 64).await;
            let write = client.execute(QueryRequest::new(ADD), None);
            let error = p2p::rt::time::timeout(LONG / 3, write)
                .await
                .expect("the call ends at the piece that passes the bound");
            match error {
                Err(CallError::NoAnswer {
                    reason,
                    outcome: Some(WriteOutcome::Indeterminate),
                    ..
                }) => assert_eq!(reason, "answer is larger than max_answer: 64 bytes"),
                other => panic!("{other:?}"),
            }
            let read = client.call(None, Operation::BeginTransaction { read_only: true });
            match p2p::rt::time::timeout(LONG / 3, read)
                .await
                .expect("the call ends at the piece that passes the bound")
            {
                Err(CallError::NoAnswer { outcome: None, .. }) => {}
                other => panic!("a read has no outcome: {other:?}"),
            }
        });
        run.unwrap();
    }

    /// An answer within the bound, in pieces, arrives whole.
    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.message_size.answer")]
    fn an_answer_within_the_callers_bound_arrives_whole() {
        let run = edge::testing::edge().block_on(async {
            let client = hearing(
                DefraProtocol::Rpc,
                vec![chunk(30), chunk(34), Reply::End],
                64,
            )
            .await;
            let call = client.call(None, Operation::BeginTransaction { read_only: true });
            let answer = p2p::rt::time::timeout(LONG / 3, call)
                .await
                .expect("the answer arrives")
                .expect("an answer at the bound is taken");
            assert_eq!(answer.len(), 64);
        });
        run.unwrap();
    }

    /// An answer that comes whole in one frame is held to the bound as one in
    /// pieces is.
    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.message_size.answer")]
    fn an_answer_in_one_frame_is_held_to_the_callers_bound_too() {
        let run = edge::testing::edge().block_on(async {
            let whole = |bytes: usize| Reply::Ok(serde_bytes::ByteBuf::from(vec![b'x'; bytes]));
            let call = |answer: Reply| async move {
                let client = hearing(DefraProtocol::Rpc, vec![answer], 64).await;
                let call = client.execute(QueryRequest::new(ADD), None);
                p2p::rt::time::timeout(LONG / 3, call)
                    .await
                    .expect("the call ends with the answer")
            };
            match call(whole(65)).await {
                Err(CallError::NoAnswer {
                    reason,
                    outcome: Some(WriteOutcome::Indeterminate),
                    ..
                }) => assert_eq!(reason, "answer is larger than max_answer: 64 bytes"),
                other => panic!("{other:?}"),
            }
            // At the bound it is taken: what fails is the body, which is no result.
            assert!(!matches!(
                call(whole(64)).await,
                Err(CallError::NoAnswer { ref reason, .. }) if reason.contains("max_answer")
            ));
        });
        run.unwrap();
    }
}

#[cfg(test)]
#[path = "refusal_tests.rs"]
pub(in crate::rpc) mod refusal_tests;
#[cfg(test)]
#[path = "stopped_tests.rs"]
mod stopped_tests;
