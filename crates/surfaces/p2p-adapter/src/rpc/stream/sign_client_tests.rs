//! The caller's half of a signing session against a target that follows a
//! script.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use db::stream::signing::ClientSigningError;
use defra_pinc::{DefraRegistration, InboundStream, StreamHandler};
use nuclei::sync::mpsc;
use p2p::P2PTransport;

use super::*;
use crate::rpc::client::tests::endpoint;

const ADD: &str = r#"mutation { add_User(input: {name: "Ann"}) { _docID } }"#;
const LONG: Duration = Duration::from_secs(30);

/// A graph of blocks the caller approved, released one at a time and in order.
struct Blocks {
    blocks: Vec<Bytes>,
    released: usize,
    approves: bool,
    /// What the caller waits for before it signs: the target has left.
    gate: Option<std::sync::mpsc::Receiver<()>>,
}

impl Blocks {
    fn new(approves: bool) -> Self {
        Self::of(2, approves)
    }

    /// A graph of the first `count` of the blocks.
    fn of(count: usize, approves: bool) -> Self {
        let blocks = [Bytes::from_static(b"first"), Bytes::from_static(b"second")];
        Self {
            blocks: blocks[..count].to_vec(),
            released: 0,
            approves,
            gate: None,
        }
    }
}

impl SignedGraph for Blocks {
    fn public_key_hex(&self) -> &str {
        "00"
    }

    fn doc_ids(&self) -> impl Iterator<Item = &str> {
        std::iter::empty()
    }

    fn is_complete(&self) -> bool {
        self.released == self.blocks.len()
    }

    fn respond(&mut self, blocks: &[Bytes]) -> db::Result<Vec<Vec<u8>>> {
        if let Some(gate) = self.gate.take() {
            gate.recv_timeout(LONG).expect("the target leaves");
        }
        match blocks == [self.blocks[self.released].clone()] {
            true => {
                self.released += 1;
                Ok(vec![vec![7; 64]])
            }
            false => Err(ClientSigningError::Protocol("not the next block".into()).into()),
        }
    }

    fn response_key(&self, _: &QueryRequest) -> Option<String> {
        self.approves.then(|| "add_User".to_owned())
    }
}

/// What a scripted target does with each call.
#[derive(Clone, Copy)]
enum Script {
    /// Asks for the blocks, each in its own wave, as many as it is told, takes
    /// the answers and ends the stream with no result.
    Asks(usize),
    /// Asks for the first block, takes the answer, and answers the call with a
    /// success though the second block was never asked for.
    AnswersEarly,
    /// Asks for a block the graph does not hold, and takes what comes back.
    AsksForAnother,
    /// Asks for the first block and, before the answer comes, says what is
    /// in `Parting` and leaves, so that the stream is stopped under the
    /// caller's answer.
    Leaves(Parting),
    /// Asks for the first block, takes the answer, gives the result and holds
    /// the stream open.
    AnswersThenHolds,
    /// Holds the stream open and says nothing.
    Holds,
    /// Asks for both blocks and takes their signatures, then sends a result
    /// of two pieces of 40 bytes and holds the stream open.
    TooLongResult,
    /// The same, with the result of 65 bytes whole in one frame.
    TooLongWhole,
}

/// What a target that leaves says on its way out.
#[derive(Clone, Copy)]
enum Parting {
    Refuses,
    /// The result of the write, as the JSON of its response.
    Succeeds(&'static str),
    Silence,
}

struct Target {
    script: Script,
    taken: mpsc::Sender<Vec<u8>>,
    /// How many answers the target read from each call.
    heard: mpsc::Sender<usize>,
    /// Told when a target that leaves has left.
    left: std::sync::mpsc::Sender<()>,
}

#[async_trait]
impl StreamHandler for Target {
    async fn handle(&self, stream: &mut InboundStream) {
        self.taken.try_send(stream.request.to_vec()).unwrap();
        let blocks = Blocks::new(true).blocks;
        let (waves, other) = match self.script {
            Script::Asks(waves) => (waves, None),
            Script::AnswersEarly | Script::AnswersThenHolds => (1, None),
            Script::AsksForAnother => (1, Some(Bytes::from_static(b"another"))),
            Script::Leaves(parting) => {
                let wave = crate::rpc::sign_wire::Wave {
                    wave: 1,
                    blocks: vec![ByteBuf::from(blocks[0].to_vec())],
                };
                frame::write(&mut stream.send, &Reply::Wave(wave))
                    .await
                    .unwrap();
                match parting {
                    Parting::Refuses => {
                        let refusal = Failure {
                            outcome: Some(WriteOutcome::Aborted),
                            ..Failure::new(408, "the session was refused")
                        };
                        frame::write(&mut stream.send, &Reply::Error(refusal))
                            .await
                            .unwrap();
                    }
                    Parting::Succeeds(body) => {
                        let reply = Reply::Ok(ByteBuf::from(body.as_bytes().to_vec()));
                        frame::write(&mut stream.send, &reply).await.unwrap();
                    }
                    Parting::Silence => {}
                }
                let _ = stream.send.finish().await;
                self.heard.try_send(0).unwrap();
                self.left.send(()).unwrap();
                return;
            }
            Script::TooLongResult | Script::TooLongWhole => (2, None),
            Script::Holds => std::future::pending().await,
        };
        let mut reader = Reader::new(&mut stream.recv);
        let mut heard = 0;
        for (index, block) in blocks.into_iter().take(waves).enumerate() {
            let block = other.clone().unwrap_or(block);
            let wave = crate::rpc::sign_wire::Wave {
                wave: index as u64 + 1,
                blocks: vec![ByteBuf::from(block.to_vec())],
            };
            frame::write(&mut stream.send, &Reply::Wave(wave))
                .await
                .unwrap();
            if reader.read::<Ask>().await.is_err() {
                break;
            }
            heard += 1;
        }
        if matches!(self.script, Script::TooLongResult | Script::TooLongWhole) {
            let said = match self.script {
                Script::TooLongWhole => vec![Reply::Ok(ByteBuf::from(vec![b'x'; 65]))],
                _ => vec![Reply::Chunk(ByteBuf::from(vec![b'x'; 40])); 2],
            };
            for reply in said {
                frame::write(&mut stream.send, &reply).await.unwrap();
            }
            std::future::pending().await
        }
        if matches!(self.script, Script::AnswersEarly | Script::AnswersThenHolds) {
            let docs = match self.script {
                Script::AnswersThenHolds => serde_json::json!([]),
                _ => serde_json::json!([{"_docID": "bae-1"}]),
            };
            let done = serde_json::json!({"data": {"add_User": docs}});
            let body = serde_json::to_vec(&done).unwrap();
            let reply = Reply::Ok(ByteBuf::from(body));
            frame::write(&mut stream.send, &reply).await.unwrap();
        }
        self.heard.try_send(heard).unwrap();
        if matches!(self.script, Script::AnswersThenHolds) {
            std::future::pending::<()>().await;
        }
        let _ = stream.send.finish().await;
    }
}

struct Fixture {
    client: RpcClient,
    taken: mpsc::Receiver<Vec<u8>>,
    heard: mpsc::Receiver<usize>,
    left: Option<std::sync::mpsc::Receiver<()>>,
}

async fn target(script: Script) -> Fixture {
    let (taken, calls) = mpsc::channel(64);
    let (heard, answers) = mpsc::channel(64);
    let (left, gate) = std::sync::mpsc::channel();
    let target = endpoint(vec![DefraRegistration::new(
        DefraProtocol::RpcStream,
        LONG,
        Arc::new(Target {
            script,
            taken,
            heard,
            left,
        }),
    )])
    .await;
    let addrs = target.listen_addresses().await.unwrap();
    let peer = target.local_peer_id().clone();
    Fixture {
        client: RpcClient::new(endpoint(Vec::new()).await, peer, addrs, None),
        taken: calls,
        heard: answers,
        left: Some(gate),
    }
}

/// The write `ADD`, signed by the caller on `fixture`'s target.
async fn sign(fixture: &Fixture, graph: &mut Blocks) -> Result<QueryResponse, CallError> {
    fixture
        .client
        .client_sign(QueryRequest::new(ADD), None, graph)
        .await
}

fn run<F>(test: F)
where
    F: std::future::Future<Output = ()>,
{
    let run = edge::testing::edge().block_on(async {
        p2p::rt::time::timeout(LONG, test)
            .await
            .expect("the test finishes in time")
    });
    run.unwrap();
}

/// A call to a node that is not yet serving peers is refused before anything
/// runs, and a write that did not run is told so.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_node_that_is_not_yet_serving_refuses_a_signing_call_as_one_that_did_not_run() {
    run(async {
        let slot = crate::rpc::serve::RpcSlot::new(
            &edge::testing::edge(),
            &crate::rpc::RpcLimits::default(),
        );
        let target = endpoint(vec![DefraRegistration::new(
            DefraProtocol::RpcStream,
            LONG,
            Arc::new(crate::rpc::stream::serve::Streams(slot)),
        )])
        .await;
        let addrs = target.listen_addresses().await.unwrap();
        let peer = target.local_peer_id().clone();
        let client = RpcClient::new(endpoint(Vec::new()).await, peer, addrs, None);
        let mut graph = Blocks::new(true);
        let error = client
            .client_sign(QueryRequest::new(ADD), None, &mut graph)
            .await;
        assert!(
            matches!(
                &error,
                Err(CallError::Refused(failure))
                    if failure.status == 503
                        && failure.message == "node is starting"
                        && failure.outcome == Some(WriteOutcome::Aborted)
            ),
            "{error:?}"
        );
        assert!(!graph.is_complete());
    });
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_target_that_left_before_the_answer_was_written_is_heard_as_it_left() {
    // One block of the graph is asked, the answer to it is lost to the target's
    // leaving, and what the target said on its way out is what the caller
    // reports: a refusal as it is, a result as the session takes one, and with
    // nothing said the stream is lost with what was signed.
    let none = r#"{"data":{"add_User":[]}}"#;
    let other = r#"{"data":{"add_User":[{"_docID":"bae-1"}]}}"#;
    let boom = r#"{"errors":[{"message":"boom"}]}"#;
    let cases: [(Parting, usize, &str); 6] = [
        (Parting::Refuses, 2, "refused"),
        (Parting::Succeeds(none), 1, "ran"),
        (
            Parting::Succeeds(none),
            2,
            "ran before the graph was signed",
        ),
        (
            Parting::Succeeds(other),
            1,
            "ran with a document it was not asked",
        ),
        (Parting::Succeeds(boom), 2, "failed"),
        (Parting::Silence, 1, "lost"),
    ];
    for (parting, blocks, case) in cases {
        run(async {
            let mut fixture = target(Script::Leaves(parting)).await;
            let mut graph = Blocks::of(blocks, true);
            graph.gate = fixture.left.take();
            let answer = sign(&fixture, &mut graph).await;
            match (case, answer) {
                ("refused", Err(CallError::Refused(failure))) => {
                    assert_eq!(failure.status, 408);
                    assert_eq!(failure.outcome, Some(WriteOutcome::Aborted));
                }
                ("ran", Ok(response)) => assert!(response.errors.is_empty()),
                ("failed", Ok(response)) => assert_eq!(response.errors[0].message, "boom"),
                (
                    "ran before the graph was signed" | "ran with a document it was not asked",
                    Err(CallError::NoAnswer { outcome, .. }),
                ) => assert_eq!(outcome, Some(WriteOutcome::Indeterminate), "{case}"),
                ("lost", Err(CallError::NoAnswer { outcome, .. })) => {
                    assert_eq!(outcome, Some(WriteOutcome::Indeterminate));
                }
                (case, answer) => panic!("{case}: {answer:?}"),
            }
        });
    }
}

/// The caller's result is not held back by a target that does not end the
/// stream after it.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_result_is_returned_though_the_target_never_ends_its_stream() {
    run(async {
        let fixture = target(Script::AnswersThenHolds).await;
        let mut graph = Blocks::of(1, true);
        let answer = p2p::rt::time::timeout(Duration::from_secs(10), sign(&fixture, &mut graph))
            .await
            .expect("the result is not held for the stream's end");
        assert!(answer.expect("the result").errors.is_empty());
    });
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_stream_cut_with_a_wave_still_to_come_is_aborted_and_the_write_is_sent_once() {
    run(async {
        let mut fixture = target(Script::Asks(1)).await;
        let mut graph = Blocks::new(true);
        let error = sign(&fixture, &mut graph).await;
        assert!(
            matches!(
                &error,
                Err(CallError::NoAnswer {
                    outcome: Some(WriteOutcome::Aborted),
                    ..
                })
            ),
            "{error:?}"
        );
        assert!(!graph.is_complete());
        assert_eq!(fixture.heard.recv().await, Some(1));
        assert!(fixture.taken.recv().await.is_some());
        assert!(
            fixture.taken.try_recv().is_err(),
            "the write was sent again"
        );
    });
}

/// A result past what the caller holds is not read to its end: the call fails
/// at the piece that passes the bound, naming it, while the target still
/// holds the stream, and the write, which every block of was signed for, is
/// indeterminate.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.message_size.answer")]
fn a_signing_result_past_the_callers_bound_is_indeterminate_and_names_it() {
    run(async {
        for script in [Script::TooLongResult, Script::TooLongWhole] {
            let mut fixture = target(script).await;
            fixture.client = fixture.client.clone().with_max_answer(64);
            let mut graph = Blocks::new(true);
            let error = sign(&fixture, &mut graph).await;
            match error {
                Err(CallError::NoAnswer {
                    reason,
                    outcome: Some(WriteOutcome::Indeterminate),
                    ..
                }) => assert_eq!(reason, "answer is larger than max_answer: 64 bytes"),
                other => panic!("{other:?}"),
            }
            assert!(graph.is_complete());
        }
    });
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_stream_cut_after_the_last_signatures_is_indeterminate_and_the_write_is_sent_once() {
    run(async {
        let mut fixture = target(Script::Asks(2)).await;
        let mut graph = Blocks::new(true);
        let error = sign(&fixture, &mut graph).await;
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
        assert!(graph.is_complete());
        assert_eq!(fixture.heard.recv().await, Some(2));
        assert!(fixture.taken.recv().await.is_some());
        assert!(
            fixture.taken.try_recv().is_err(),
            "the write was sent again"
        );
    });
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_success_before_every_block_was_signed_says_the_write_ran() {
    run(async {
        let fixture = target(Script::AnswersEarly).await;
        let mut graph = Blocks::new(true);
        let error = sign(&fixture, &mut graph).await;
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
        assert!(!graph.is_complete(), "the graph was not all signed");
    });
}

/// A reset for want of a place, or for a protocol the peer does not serve,
/// says so before the peer has sent a frame or part of one, and is a lost
/// stream after.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_refusing_reset_is_told_only_before_any_frame_or_part_of_one() {
    use crate::rpc::client::refusal_tests::reader_holding;

    let reset = |code| {
        FrameError::Stream(defra_pinc::Error::StreamReset {
            code,
            source: pinc::Error::new(pinc::ErrorKind::Reset(code), "reset"),
        })
    };
    edge::testing::edge()
        .block_on(async {
            let empty = reader_holding(&[]).await;
            let some = reader_holding(&[0, 0, 0, 9]).await;
            for (code, expected) in [
                (RESET_BUSY, "busy"),
                (RESET_UNKNOWN_SERVICE, "not served"),
                (defra_pinc::RESET_CANCELLED, ""),
            ] {
                let told = OnceCell::new();
                note_refusal(&told, true, &reset(code), &empty);
                assert!(told.get().is_none(), "a stream that spoke was {expected}");
                note_refusal(&told, false, &reset(code), &some);
                assert!(
                    told.get().is_none(),
                    "a stream that spoke in part was {expected}"
                );
                note_refusal(&told, false, &reset(code), &empty);
                let heard = match told.get() {
                    Some(Told::Busy) => "busy",
                    Some(Told::NotServed) => "not served",
                    _ => "",
                };
                assert_eq!(heard, expected, "{code}");
            }
        })
        .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_block_the_graph_does_not_hold_gets_no_signature() {
    run(async {
        let mut fixture = target(Script::AsksForAnother).await;
        let mut graph = Blocks::new(true);
        let error = sign(&fixture, &mut graph).await;
        assert!(
            matches!(
                &error,
                Err(CallError::NoAnswer {
                    outcome: Some(WriteOutcome::Aborted),
                    ..
                })
            ),
            "{error:?}"
        );
        assert_eq!(graph.released, 0, "the graph signed a block it never held");
        assert_eq!(fixture.heard.recv().await, Some(0), "an answer was sent");
    });
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_request_the_graph_does_not_approve_sends_nothing() {
    run(async {
        let mut fixture = target(Script::Asks(2)).await;
        let error = sign(&fixture, &mut Blocks::new(false)).await;
        assert!(matches!(&error, Err(CallError::Unapproved(_))), "{error:?}");
        assert!(fixture.taken.try_recv().is_err(), "a call was sent");
    });
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.limits")]
fn a_stream_the_peer_has_no_place_for_is_busy_though_it_opened() {
    run(async {
        let mut fixture = target(Script::Holds).await;
        let client = &fixture.client;
        let mut held = Vec::new();
        for _ in 0..16 {
            let call = Call::<StreamOperation> {
                version: VERSION,
                token: None,
                txn: None,
                operation: StreamOperation::Events { event: None },
            };
            let opened = client
                .transport
                .open_defra_stream(
                    &client.peer,
                    client.addrs.clone(),
                    DefraProtocol::RpcStream,
                    call.encode().unwrap(),
                )
                .await
                .unwrap();
            fixture
                .taken
                .recv()
                .await
                .expect("the peer took the stream");
            held.push(opened);
        }
        let error = sign(&fixture, &mut Blocks::new(true)).await;
        assert!(matches!(&error, Err(CallError::Busy { .. })), "{error:?}");
        assert!(fixture.taken.try_recv().is_err(), "a refused call ran");
    });
}
