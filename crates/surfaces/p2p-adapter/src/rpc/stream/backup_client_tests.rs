//! What a caller of a block backup makes of a peer that answers at once, is
//! busy, or resets its stream, against a scripted target.

use std::convert::Infallible;
use std::time::Duration;

use defra_pinc::{
    DefraProtocol, DefraRegistration, InboundStream, StreamHandler, RESET_BUSY,
    RESET_MESSAGE_TOO_LARGE, RESET_STALLED, RESET_UNKNOWN_SERVICE,
};
use futures::{stream, StreamExt};
use p2p::P2PTransport;
use serde_bytes::ByteBuf;

use super::*;
use crate::rpc::client::tests::endpoint;
use crate::rpc::sign_wire::Ask;

const LONG: Duration = Duration::from_secs(30);

/// What the target does with a stream it takes.
#[derive(Clone)]
enum Script {
    /// Reads the upload to its end message, then answers with `replies`.
    AnswersAtTheEnd(Vec<Reply>),
    /// Reads `pieces` messages of the upload, then leaves the stream, which
    /// resets it.
    LeavesAfter(usize),
    /// Takes the stream and does nothing with it.
    Stays,
    /// Sends these replies at once, and then does nothing.
    Says(Vec<Reply>),
}

struct Target {
    script: Script,
    taken: nuclei::sync::mpsc::Sender<()>,
}

#[async_trait::async_trait]
impl StreamHandler for Target {
    async fn handle(&self, stream: &mut InboundStream) {
        let _ = self.taken.try_send(());
        match &self.script {
            Script::Stays => std::future::pending().await,
            Script::Says(replies) => {
                for reply in replies {
                    frame::write(&mut stream.send, reply).await.unwrap();
                }
                std::future::pending().await
            }
            Script::AnswersAtTheEnd(replies) => {
                let mut inbox = Reader::new(&mut stream.recv);
                loop {
                    match inbox.read::<Ask>().await {
                        Ok(Ask::End) => break,
                        Ok(_) => {}
                        Err(_) => return,
                    }
                }
                for reply in replies {
                    frame::write(&mut stream.send, reply).await.unwrap();
                }
                stream.send.finish().await.unwrap();
            }
            Script::LeavesAfter(pieces) => {
                let mut inbox = Reader::new(&mut stream.recv);
                for _ in 0..*pieces {
                    if inbox.read::<Ask>().await.is_err() {
                        return;
                    }
                }
            }
        }
    }
}

/// A client of a target that runs `script` on every stream, and the streams
/// it took.
async fn scripted(script: Script) -> (RpcClient, nuclei::sync::mpsc::Receiver<()>) {
    let (taken, streams) = nuclei::sync::mpsc::channel(64);
    let target = endpoint(vec![DefraRegistration {
        protocol: DefraProtocol::RpcStream,
        deadline: LONG,
        handler: std::sync::Arc::new(Target { script, taken }),
    }])
    .await;
    let addrs = target.listen_addresses().await.unwrap();
    let peer = target.local_peer_id().clone();
    let client = RpcClient::new(endpoint(Vec::new()).await, peer, addrs, None);
    (client, streams)
}

async fn took(streams: &mut nuclei::sync::mpsc::Receiver<()>) {
    p2p::rt::time::timeout(LONG / 3, streams.recv())
        .await
        .expect("the peer takes the stream in time")
        .expect("the peer took the stream");
}

fn pieces(count: usize) -> impl Stream<Item = Result<Vec<u8>, Infallible>> {
    stream::iter((0..count).map(|n| Ok(vec![n as u8; 100])))
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.import")]
fn a_peer_that_answers_the_moment_the_end_arrives_is_taken_at_its_word() {
    edge::testing::edge()
        .block_on(async {
            let (client, _streams) =
                scripted(Script::AnswersAtTheEnd(vec![Reply::Ok(ByteBuf::new())])).await;
            let imports = (0..12).map(|_| async {
                for _ in 0..20 {
                    let imported = client.import_backup(None, pieces(40)).await;
                    assert!(imported.is_ok(), "{imported:?}");
                }
            });
            futures::future::join_all(imports).await;
            let whole = [
                Reply::Chunk(ByteBuf::from(vec![9u8; 10])),
                Reply::Chunk(ByteBuf::from(vec![8u8; 10])),
                Reply::End,
            ];
            let (client, _streams) = scripted(Script::AnswersAtTheEnd(whole.to_vec())).await;
            let exports = (0..12).map(|_| async {
                for _ in 0..20 {
                    let mut export = client.export_backup_chain(pieces(40)).await.unwrap();
                    let mut file = Vec::new();
                    while let Some(piece) = export.next().await {
                        file.extend(piece.unwrap());
                    }
                    assert_eq!(file.len(), 20);
                }
            });
            futures::future::join_all(exports).await;
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.limits")]
fn an_upload_a_busy_peer_resets_is_busy_whichever_half_the_caller_meets_first() {
    edge::testing::edge()
        .block_on(async {
            let (client, mut streams) = scripted(Script::Stays).await;
            let mut held = Vec::new();
            for _ in 0..16 {
                let client = client.clone();
                held.push(edge::testing::edge().spawn(async move {
                    let waiting = stream::pending::<Result<Vec<u8>, Infallible>>();
                    let _ = client.import_backup(None, waiting).await;
                }));
                took(&mut streams).await;
            }
            // Pieces that keep coming, so a write is under way when the reset is.
            let endless = stream::repeat_with(|| Ok::<_, Infallible>(vec![1u8; CHUNK]));
            let error = p2p::rt::time::timeout(LONG / 3, client.import_backup(None, endless))
                .await
                .expect("the peer answers a stream it has no place for")
                .unwrap_err();
            assert!(matches!(error, CallError::Busy { .. }), "{error:?}");
            let error = client.export_backup_chain(stream::repeat_with(|| {
                Ok::<_, Infallible>(vec![1u8; CHUNK])
            }));
            let error = p2p::rt::time::timeout(LONG / 3, error).await.unwrap();
            assert!(
                matches!(error, Err(CallError::Busy { .. })),
                "{:?}",
                error.map(|_| ())
            );
            held.iter().for_each(edge::Task::abort);
        })
        .unwrap()
}

fn reset(code: u64) -> FrameError {
    FrameError::Stream(defra_pinc::Error::StreamReset {
        code,
        source: pinc::Error::new(pinc::ErrorKind::Reset(code), "reset"),
    })
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.limits")]
fn a_reset_for_want_of_a_place_is_busy_only_before_any_frame_of_the_peer() {
    edge::testing::edge()
        .block_on(async {
            let (client, _streams) = scripted(Script::Stays).await;
            let before = client.lost_after(reset(RESET_BUSY), false, false);
            assert!(matches!(before, CallError::Busy { .. }), "{before:?}");
            let after = client.lost_after(reset(RESET_BUSY), false, true);
            assert!(
                matches!(after, CallError::NoAnswer { outcome: None, .. }),
                "{after:?}"
            );
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.lost_answer")]
fn an_import_reset_after_pieces_were_sent_is_indeterminate_unless_nothing_could_run() {
    edge::testing::edge()
        .block_on(async {
            let (client, _streams) = scripted(Script::Stays).await;
            let outcome = |error: CallError| match error {
                CallError::NoAnswer { outcome, .. } => outcome,
                other => panic!("{other:?}"),
            };
            for (code, sent, expected) in [
                (RESET_UNKNOWN_SERVICE, true, WriteOutcome::Aborted),
                (RESET_MESSAGE_TOO_LARGE, true, WriteOutcome::Indeterminate),
                (RESET_STALLED, true, WriteOutcome::Indeterminate),
                (
                    defra_pinc::RESET_CANCELLED,
                    true,
                    WriteOutcome::Indeterminate,
                ),
                (RESET_MESSAGE_TOO_LARGE, false, WriteOutcome::Aborted),
                (RESET_STALLED, false, WriteOutcome::Aborted),
                (defra_pinc::RESET_CANCELLED, false, WriteOutcome::Aborted),
            ] {
                let error = client.cut(reset(code), true, sent);
                assert_eq!(outcome(error), Some(expected), "code {code}, sent {sent}");
            }
            // An export runs nothing that writes.
            assert_eq!(outcome(client.cut(reset(RESET_STALLED), false, true)), None);
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.lost_answer")]
fn a_stream_the_peer_left_after_a_piece_is_indeterminate_and_before_one_is_aborted() {
    edge::testing::edge()
        .block_on(async {
            for (left_after, expected) in [(1, WriteOutcome::Indeterminate), (0, WriteOutcome::Aborted)] {
                let (client, _streams) = scripted(Script::LeavesAfter(left_after)).await;
                let sent = stream::iter((0..left_after).map(|_| Ok::<_, Infallible>(vec![1u8; 10])));
                let waiting = sent.chain(stream::pending());
                let error = p2p::rt::time::timeout(LONG / 3, client.import_backup(None, waiting))
                    .await
                    .expect("the reset ends the call")
                    .unwrap_err();
                assert!(
                    matches!(&error, CallError::NoAnswer { outcome, .. } if *outcome == Some(expected)),
                    "left after {left_after}: {error:?}"
                );
            }
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.import")]
fn an_upload_whose_source_failed_does_not_wait_for_an_end_of_the_stream_it_knows() {
    edge::testing::edge()
        .block_on(async {
            let (client, _streams) = scripted(Script::Stays).await;
            let failing = stream::iter([Ok(vec![1u8; 10]), Err("the file is gone")]);
            let started = std::time::Instant::now();
            let error = client.import_backup(None, failing).await.unwrap_err();
            assert!(matches!(error, CallError::Source { .. }), "{error:?}");
            assert!(started.elapsed() < LAST_READ / 2, "{:?}", started.elapsed());
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.lost_answer")]
fn a_connection_closed_at_open_ran_nothing() {
    edge::testing::edge()
        .block_on(async {
            let (client, _streams) = scripted(Script::Stays).await;
            for (may_write, expected) in [(true, Some(WriteOutcome::Aborted)), (false, None)] {
                let closed = defra_pinc::Error::ConnectionClosed { source: None };
                let error = client.open_failed(closed, may_write);
                assert!(
                    matches!(&error, CallError::NoAnswer { outcome, .. } if *outcome == expected),
                    "{error:?}"
                );
            }
        })
        .unwrap()
}

/// What a stopped upload is decided to be.
#[derive(Debug)]
enum Expect {
    Busy,
    Refused(u16, Option<WriteOutcome>),
    NoAnswer(Option<WriteOutcome>),
    Answered,
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.ends")]
fn an_upload_that_stopped_is_decided_in_one_place_from_what_the_peer_last_said() {
    use WriteOutcome::{Aborted, Indeterminate};
    let write = |code: Option<u64>, sent: bool, ended: bool| Stopped::Write {
        error: code.map(reset),
        sent,
        ended,
    };
    let said_error = || Script::Says(vec![Reply::Error(Failure::new(400, "refused"))]);
    let rows: Vec<(&str, Stopped, Script, bool, Expect)> = vec![
        (
            "busy write, silent peer",
            write(Some(RESET_BUSY), true, false),
            Script::Stays,
            true,
            Expect::Busy,
        ),
        (
            "busy end write, silent peer",
            write(Some(RESET_BUSY), true, true),
            Script::Stays,
            true,
            Expect::Busy,
        ),
        (
            "unserved write after pieces",
            write(Some(RESET_UNKNOWN_SERVICE), true, false),
            Script::Stays,
            true,
            Expect::NoAnswer(Some(Aborted)),
        ),
        (
            "unserved end write after pieces",
            write(Some(RESET_UNKNOWN_SERVICE), true, true),
            Script::Stays,
            true,
            Expect::NoAnswer(Some(Aborted)),
        ),
        (
            "stalled write after pieces",
            write(Some(RESET_STALLED), true, false),
            Script::Stays,
            true,
            Expect::NoAnswer(Some(Indeterminate)),
        ),
        (
            "write timed out after pieces",
            write(None, true, false),
            Script::Stays,
            true,
            Expect::NoAnswer(Some(Indeterminate)),
        ),
        (
            "write timed out before any",
            write(None, false, false),
            Script::Stays,
            true,
            Expect::NoAnswer(Some(Aborted)),
        ),
        (
            "refused after a failed write",
            write(Some(RESET_BUSY), true, false),
            said_error(),
            true,
            Expect::Refused(400, Some(Indeterminate)),
        ),
        (
            "refused after a failed end write",
            write(Some(RESET_STALLED), true, true),
            said_error(),
            true,
            Expect::Refused(400, Some(Indeterminate)),
        ),
        (
            "answer after a failed end write",
            write(Some(RESET_STALLED), true, true),
            Script::Says(vec![Reply::Ok(ByteBuf::new())]),
            true,
            Expect::Answered,
        ),
        (
            "answer before the end was handed over",
            write(Some(RESET_STALLED), true, false),
            Script::Says(vec![Reply::Ok(ByteBuf::new())]),
            true,
            Expect::NoAnswer(Some(Indeterminate)),
        ),
        (
            "first frame of an export after a failed end write",
            write(Some(RESET_BUSY), true, true),
            Script::Says(vec![Reply::Chunk(ByteBuf::from(vec![1]))]),
            false,
            Expect::Answered,
        ),
        (
            "unserved write of an export",
            write(Some(RESET_UNKNOWN_SERVICE), true, false),
            Script::Stays,
            false,
            Expect::NoAnswer(None),
        ),
        (
            "the peer's own reset over the write's",
            write(Some(RESET_BUSY), true, false),
            Script::LeavesAfter(0),
            true,
            Expect::NoAnswer(Some(Indeterminate)),
        ),
        (
            "reset for want of a place, read first",
            Stopped::Read(reset(RESET_BUSY), true),
            Script::Stays,
            true,
            Expect::Busy,
        ),
        (
            "reset unserved, read first",
            Stopped::Read(reset(RESET_UNKNOWN_SERVICE), true),
            Script::Stays,
            true,
            Expect::NoAnswer(Some(Aborted)),
        ),
        (
            "a reply that is no refusal before the end",
            Stopped::Replied(Reply::Ok(ByteBuf::new()), true),
            Script::Stays,
            true,
            Expect::NoAnswer(Some(Indeterminate)),
        ),
    ];
    edge::testing::edge()
        .block_on(async {
            for (name, stopped, script, import, expected) in rows {
                let (client, _streams) = scripted(script).await;
                let operation = StreamOperation::BackupImport { length: None };
                let (_send, mut replies) = client.open_backup(operation).await.unwrap();
                let settled = client.settle(stopped, &mut replies, import).await;
                let held = match (&settled, &expected) {
                    (Settled::Answered(_), Expect::Answered) => true,
                    (Settled::Failed(CallError::Busy { .. }), Expect::Busy) => true,
                    (
                        Settled::Failed(CallError::Refused(failure)),
                        Expect::Refused(status, outcome),
                    ) => failure.status == *status && failure.outcome == *outcome,
                    (
                        Settled::Failed(CallError::NoAnswer { outcome, .. }),
                        Expect::NoAnswer(want),
                    ) => outcome == want,
                    _ => false,
                };
                let got = match &settled {
                    Settled::Answered(_) => "answered".to_owned(),
                    Settled::Failed(error) => format!("{error:?}"),
                };
                assert!(held, "{name}: expected {expected:?}, got {got}");
            }
        })
        .unwrap()
}
