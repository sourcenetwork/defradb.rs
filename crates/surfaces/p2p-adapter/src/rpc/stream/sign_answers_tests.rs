//! What an answer counts for when the session is cut before it ends.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use defra_pinc::{DefraProtocol, DefraRegistration, InboundStream, StreamHandler};
use futures::StreamExt;
use nuclei::sync::mpsc;
use p2p::P2PTransport;
use serde_bytes::ByteBuf;

use super::*;
use crate::rpc::client::tests::endpoint;
use crate::rpc::frame;
use crate::rpc::sign_wire::Signatures;

const LONG: Duration = Duration::from_secs(30);

/// What the session has sent when the caller's messages arrive.
#[derive(Clone, Copy)]
enum Sent {
    /// Wave number 1 of one block, waiting for its answer.
    Open,
    /// A wave was sent and is not open, and no number is recorded for it.
    Closed,
    /// Wave number 1 of one block is open, and one more wave was sent that is
    /// still owed an answer.
    Owed,
}

/// What the caller sends.
#[derive(Clone, Copy)]
enum Message {
    /// An answer for wave `.0` with `.1` signatures.
    Answer(u64, usize),
    /// A message that is no answer.
    Garbage,
}

/// Reads every message of the caller, and says what the session is left of the
/// write once they are read.
struct Counts {
    sent: Sent,
    outcomes: mpsc::Sender<WriteOutcome>,
}

#[async_trait]
impl StreamHandler for Counts {
    async fn handle(&self, stream: &mut InboundStream) {
        let seen = Seen::default();
        match self.sent {
            Sent::Open => seen.note_wave(1, 1),
            Sent::Closed => seen.waves.store(1, Ordering::Relaxed),
            Sent::Owed => {
                seen.note_wave(1, 1);
                seen.waves.fetch_add(1, Ordering::Relaxed);
            }
        }
        let start = SessionStart {
            query: String::new(),
            operation_name: None,
            variables: None,
            txn_id: None,
            public_key_hex: String::new(),
        };
        let mut frames = inbound(&mut stream.recv, &seen, start);
        while frames.next().await.is_some() {}
        drop(frames);
        self.outcomes.try_send(seen.outcome()).unwrap();
    }
}

/// What a session is left of the write once the caller sent `messages` and
/// left.
fn outcome_after(sent: Sent, messages: &[Message]) -> WriteOutcome {
    let run = edge::testing::edge().block_on(p2p::rt::time::timeout(LONG, async {
        let (outcomes, mut heard) = mpsc::channel(1);
        let target = endpoint(vec![DefraRegistration::new(
            DefraProtocol::RpcStream,
            LONG,
            Arc::new(Counts { sent, outcomes }),
        )])
        .await;
        let addrs = target.listen_addresses().await.unwrap();
        let peer = target.local_peer_id().clone();
        let opener = endpoint(Vec::new()).await;
        let (mut send, _recv) = opener
            .open_defra_stream(&peer, addrs, DefraProtocol::RpcStream, vec![1])
            .await
            .unwrap();
        for message in messages {
            match *message {
                Message::Answer(wave, signatures) => {
                    let answer = Ask::Signatures(Signatures {
                        wave,
                        signatures: vec![ByteBuf::from(vec![7; 64]); signatures],
                    });
                    frame::write(&mut send, &answer).await.unwrap();
                }
                // A length of nothing is a message that cannot be an answer.
                Message::Garbage => send.write_all(&0u32.to_be_bytes()).await.unwrap(),
            }
        }
        send.finish().await.unwrap();
        heard.recv().await.expect("the handler says")
    }));
    run.unwrap().expect("the test finishes in time")
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn an_answer_the_core_takes_as_valid_leaves_the_write_possible() {
    use Message::Answer;
    assert_eq!(
        outcome_after(Sent::Open, &[Answer(1, 1)]),
        WriteOutcome::Indeterminate
    );
    // What follows the last answer is not an answer to anything: with a wave
    // still owed, an empty answer after it would make the write look possible
    // if it were counted.
    assert_eq!(
        outcome_after(Sent::Owed, &[Answer(1, 1)]),
        WriteOutcome::Aborted
    );
    assert_eq!(
        outcome_after(Sent::Owed, &[Answer(1, 1), Answer(1, 0)]),
        WriteOutcome::Aborted
    );
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn an_answer_the_core_refuses_leaves_the_write_ruled_out() {
    use Message::Answer;
    // More signatures than blocks, fewer, and the number of another wave: each
    // is refused by the core, with the write.
    let ruled_out = |sent, messages: &[Message], why| {
        assert_eq!(
            outcome_after(sent, messages),
            WriteOutcome::Aborted,
            "{why}"
        );
    };
    ruled_out(Sent::Open, &[Answer(1, 2)], "too many");
    ruled_out(Sent::Open, &[Answer(1, 0)], "too few");
    ruled_out(Sent::Open, &[Answer(2, 1)], "another wave");
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn nothing_that_follows_a_refused_message_is_an_answer() {
    use Message::{Answer, Garbage};
    let after = |first: Message, then: Message| outcome_after(Sent::Open, &[first, then]);
    // The first message is refused with the session, so an answer that would
    // have been valid for the wave counts for nothing.
    assert_eq!(after(Garbage, Answer(1, 1)), WriteOutcome::Aborted);
    assert_eq!(after(Answer(1, 2), Answer(1, 1)), WriteOutcome::Aborted);
    // With no wave open, an answer holding no signatures is one for the number
    // of the wave last sent, however many signatures none of them is.
    assert_eq!(after(Garbage, Answer(1, 0)), WriteOutcome::Aborted);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn an_answer_with_no_wave_open_counts_for_nothing_whatever_it_names() {
    use Message::Answer;
    // Waves were sent and none is open: the number 0 is that of no wave sent.
    assert_eq!(
        outcome_after(Sent::Closed, &[Answer(0, 0)]),
        WriteOutcome::Aborted
    );
}
