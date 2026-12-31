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
use crate::rpc::client::refusal_tests::reader_holding;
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
    let target = endpoint(vec![DefraRegistration::new(
        DefraProtocol::RpcStream,
        LONG,
        std::sync::Arc::new(Target { script, taken }),
    )])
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
            let empty = reader_holding(&[]).await;
            let some = reader_holding(&[0, 0, 0, 9]).await;
            let before = client.lost_reading(reset(RESET_BUSY), false, false, &empty);
            assert!(matches!(before, CallError::Busy { .. }), "{before:?}");
            let after = client.lost_reading(reset(RESET_BUSY), false, true, &empty);
            assert!(
                matches!(after, CallError::NoAnswer { outcome: None, .. }),
                "{after:?}"
            );
            let held = client.lost_reading(reset(RESET_BUSY), false, false, &some);
            assert!(
                matches!(held, CallError::NoAnswer { outcome: None, .. }),
                "bytes held: {held:?}"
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
            let empty = reader_holding(&[]).await;
            let outcome = |error: CallError| match error {
                CallError::NoAnswer { outcome, .. } | CallError::NotServed { outcome, .. } => {
                    outcome
                }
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
                let error = client.cut(reset(code), &empty, true, sent);
                assert_eq!(outcome(error), Some(expected), "code {code}, sent {sent}");
            }
            // An export runs nothing that writes.
            assert_eq!(
                outcome(client.cut(reset(RESET_STALLED), &empty, false, true)),
                None
            );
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

/// After a write that failed, a read that is the peer's word stands, a reset or
/// bytes that cannot be read; a read that says nothing leaves the write's
/// failure to say it.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.lost_answer")]
fn a_failed_write_gives_way_only_to_a_read_that_is_the_peers_word() {
    edge::testing::edge()
        .block_on(async {
            let (client, _streams) = scripted(Script::Stays).await;
            let empty = reader_holding(&[]).await;
            let some = reader_holding(&[0, 0, 0, 9]).await;
            assert!(some.holds_bytes() && !empty.holds_bytes());
            let reset = |code| {
                FrameError::Stream(defra_pinc::Error::StreamReset {
                    code,
                    source: pinc::Error::new(pinc::ErrorKind::Reset(code), "reset"),
                })
            };
            let garbled =
                || FrameError::Codec(defra_core::cbor::from_slice::<u32>(&[0xff]).unwrap_err());
            let closed =
                || FrameError::Stream(defra_pinc::Error::ConnectionClosed { source: None });
            for sent in [false, true] {
                let busy =
                    |error| client.after_write(error, &empty, Some(reset(RESET_BUSY)), true, sent);
                let not_served = |error| {
                    client.after_write(
                        error,
                        &empty,
                        Some(reset(RESET_UNKNOWN_SERVICE)),
                        true,
                        sent,
                    )
                };
                assert!(
                    matches!(busy(FrameError::TooLarge(2, 1)), CallError::NoAnswer { .. }),
                    "too large"
                );
                assert!(
                    matches!(not_served(garbled()), CallError::NoAnswer { .. }),
                    "garbled"
                );
                assert!(
                    matches!(busy(reset(RESET_STALLED)), CallError::NoAnswer { .. }),
                    "its own reset"
                );
                let partial = || {
                    FrameError::Stream(defra_pinc::Error::UnexpectedEof {
                        expected: 4,
                        received: 2,
                    })
                };
                assert!(
                    matches!(busy(partial()), CallError::NoAnswer { .. }),
                    "half a message"
                );
                let held = client.after_write(closed(), &some, Some(reset(RESET_BUSY)), true, sent);
                assert!(
                    matches!(&held, CallError::NoAnswer { reason, .. } if reason == "connection closed"),
                    "bytes held, and the read is what it says: {held:?}"
                );
                for code in [RESET_BUSY, RESET_UNKNOWN_SERVICE] {
                    let told = client.after_write(reset(code), &some, None, true, sent);
                    assert!(
                        matches!(told, CallError::NoAnswer { .. }),
                        "reset {code} after bytes held: {told:?}"
                    );
                }
                assert!(matches!(busy(closed()), CallError::Busy { .. }), "silent");
                assert!(
                    matches!(not_served(closed()), CallError::NotServed { .. }),
                    "silent"
                );
            }
        })
        .unwrap()
}

/// A peer that said part of a message and then nothing, to an upload whose
/// write was refused, is a lost stream: the write's refusal is not kept once
/// bytes of the peer are held, when the wait for the peer's last word ends.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.lost_answer")]
fn a_silent_peer_that_sent_part_of_a_message_does_not_leave_the_writes_refusal() {
    edge::testing::edge()
        .block_on(async {
            let (client, _streams) = scripted(Script::Stays).await;
            for (code, bytes, busy) in [
                (RESET_BUSY, &[0, 0, 0, 9][..], false),
                (RESET_UNKNOWN_SERVICE, &[0, 0, 0, 9][..], false),
                (RESET_BUSY, &[][..], true),
            ] {
                let mut reader = reader_holding(bytes).await;
                let stopped = Stopped::Write {
                    error: Some(reset(code)),
                    sent: false,
                    ended: false,
                };
                let Settled::Failed(told) = client.settle(stopped, &mut reader, true).await else {
                    panic!("the peer answered");
                };
                let refused = matches!(told, CallError::Busy { .. } | CallError::NotServed { .. });
                assert_eq!(refused, busy, "reset {code}: {told:?}");
            }
        })
        .unwrap()
}

/// A `client`'s export whose replies are read through `replies`, before any.
async fn export_reading(client: &RpcClient, replies: Reader) -> RpcExport {
    let (send, _) = client
        .open_backup(StreamOperation::BackupExportChain)
        .await
        .unwrap();
    RpcExport {
        client: client.clone(),
        _send: send,
        replies,
        first: None,
        started: false,
        over: false,
    }
}

/// The same peer in the other paths a stream is lost in: the answer to an
/// upload, a read that stopped it, and the next piece of an export.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.lost_answer")]
fn a_stream_lost_after_part_of_a_message_is_no_refusal_in_any_path() {
    edge::testing::edge()
        .block_on(async {
            let (client, _streams) = scripted(Script::Stays).await;
            for (bytes, busy) in [(&[0, 0, 0, 9][..], false), (&[][..], true)] {
                let told = |error: CallError, lost: Option<WriteOutcome>| match error {
                    CallError::Busy { .. } if busy => {}
                    CallError::NoAnswer { outcome, .. } if !busy && outcome == lost => {}
                    other => panic!("busy {busy}, lost {lost:?}: {other:?}"),
                };
                // No piece of an import was sent, so it is `aborted`; an
                // export is a read and has no outcome.
                let aborted = Some(WriteOutcome::Aborted);
                let held = reader_holding(bytes).await;
                told(
                    client
                        .answer(Err(reset(RESET_BUSY)), &held, false)
                        .unwrap_err(),
                    aborted,
                );
                let mut held = reader_holding(bytes).await;
                let stopped = Stopped::Read(reset(RESET_BUSY), false);
                let Settled::Failed(error) = client.settle(stopped, &mut held, true).await else {
                    panic!("the peer answered");
                };
                told(error, aborted);
                let mut export = export_reading(&client, reader_holding(bytes).await).await;
                told(
                    export.piece(Err(reset(RESET_BUSY))).unwrap().unwrap_err(),
                    None,
                );
            }
        })
        .unwrap()
}

/// Once a piece of an export arrived the peer has run it, so a reset that would
/// say it had no place is a lost stream, though nothing of a next message is
/// held.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.lost_answer")]
fn an_export_reset_after_a_piece_is_no_refusal() {
    edge::testing::edge()
        .block_on(async {
            let (client, _streams) = scripted(Script::Stays).await;
            let mut export = export_reading(&client, reader_holding(&[]).await).await;
            let piece = export.piece(Ok(Reply::Chunk(ByteBuf::from(vec![9u8; 10]))));
            assert_eq!(piece.unwrap().unwrap(), vec![9u8; 10]);
            let error = export.piece(Err(reset(RESET_BUSY))).unwrap().unwrap_err();
            assert!(
                matches!(error, CallError::NoAnswer { outcome: None, .. }),
                "{error:?}"
            );
        })
        .unwrap()
}

/// What a stopped upload is decided to be.
#[derive(Debug)]
enum Expect {
    Busy,
    Refused(u16, Option<WriteOutcome>),
    NoAnswer(Option<WriteOutcome>),
    NotServed(Option<WriteOutcome>),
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
            Expect::NotServed(Some(Aborted)),
        ),
        (
            "unserved end write after pieces",
            write(Some(RESET_UNKNOWN_SERVICE), true, true),
            Script::Stays,
            true,
            Expect::NotServed(Some(Aborted)),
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
            Expect::NotServed(None),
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
            Expect::NotServed(Some(Aborted)),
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
                    (
                        Settled::Failed(CallError::NotServed { outcome, .. }),
                        Expect::NotServed(want),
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
