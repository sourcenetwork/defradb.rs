use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use crypto::PrivateKey;
use defra_core::signing::SigningConfig;
use defra_core::P2P_API_REFUSED;
use defra_pinc::{DefraProtocol, DefraRegistration, InboundStream, StreamHandler};
use p2p::P2PTransport;
use query::executor::{QueryRequest, QueryResponse};
use query::TransactionHandle;
use regolith::sync::{Event, OnceCell};
use web_time::{SystemTime, UNIX_EPOCH};

use super::super::sign_serve::{drive, Terms};
use super::*;
use crate::rpc::client::tests::endpoint;
use crate::rpc::frame::{self, MAX_MESSAGE};

const ADD: &str = r#"mutation { add_User(input: {name: "Ann"}) { _docID } }"#;
const LONG: Duration = Duration::from_secs(30);

/// What the session's mutation does once the signing starts.
#[derive(Clone, Copy)]
enum Mode {
    /// Asks for the signature of a block that cannot cross the stream.
    HugeWave,
    /// Asks for one block, and ends with the node refusing the commit.
    RefusedAtCommit,
    /// Asks for one block.
    OneBlock,
}

/// Runs the core's session on every stream it is given, as the node does.
struct Drives {
    mode: Mode,
    caller: identity::Did,
    key: String,
}

#[async_trait]
impl StreamHandler for Drives {
    async fn handle(&self, stream: &mut InboundStream) {
        let edge = edge::testing::edge();
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let terms = Terms {
            caller: self.caller.clone(),
            expiration: now.as_secs() + 60,
            start: SessionStart {
                query: ADD.to_owned(),
                operation_name: None,
                variables: None,
                txn_id: None,
                public_key_hex: self.key.clone(),
            },
            limits: query::QueryLimits::default(),
        };
        let mode = self.mode;
        let execution =
            move |_: QueryRequest, signing: SigningConfig, _: Option<TransactionHandle>| {
                let signer = signing.remote_signer.clone().expect("signs remotely");
                async move {
                    let block = match mode {
                        Mode::HugeWave => vec![0; MAX_MESSAGE + 1],
                        Mode::RefusedAtCommit | Mode::OneBlock => b"block".to_vec(),
                    };
                    let signed = signer.sign_batch(vec![Arc::from(block)], None).await;
                    if let Some(Err(failure)) = signed.iter().find(|signed| signed.is_err()) {
                        return QueryResponse::error(failure.to_string());
                    }
                    match mode {
                        Mode::RefusedAtCommit => QueryResponse::error(P2P_API_REFUSED),
                        _ => QueryResponse::success(serde_json::json!({"add_User": []})),
                    }
                }
            };
        let _ = drive(
            &edge,
            &mut stream.send,
            &mut stream.recv,
            terms,
            execution,
            None,
        )
        .await;
    }
}

struct Caller {
    private: crypto::Ed25519PrivateKey,
    did: identity::Did,
    key: String,
}

fn caller() -> Caller {
    let private = crypto::generate_ed25519().unwrap();
    let key = hex::encode(private.public_key().raw());
    let public = crypto::public_key_from_string(crypto::KeyType::Ed25519, &key).unwrap();
    Caller {
        did: identity::Did::new(public.did().unwrap()).unwrap(),
        private,
        key,
    }
}

/// A stream to a target that runs the session of `mode` for `caller`.
async fn session(
    caller: &Caller,
    mode: Mode,
) -> (impl Sized, impl Sized, ProtocolSendStream, Reader) {
    let target = endpoint(vec![DefraRegistration::new(
        DefraProtocol::RpcStream,
        LONG,
        Arc::new(Drives {
            mode,
            caller: caller.did.clone(),
            key: caller.key.clone(),
        }),
    )])
    .await;
    let addrs = target.listen_addresses().await.unwrap();
    let peer = target.local_peer_id().clone();
    let opener = endpoint(Vec::new()).await;
    let (send, recv) = opener
        .open_defra_stream(&peer, addrs, DefraProtocol::RpcStream, vec![1])
        .await
        .unwrap();
    (target, opener, send, Reader::new(recv))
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

fn failure(reply: Reply) -> Failure {
    match reply {
        Reply::Error(failure) => failure,
        other => panic!("not a failure: {other:?}"),
    }
}

/// A wave that cannot cross the stream ends the session with the 413 the
/// caller is owed, the session's own refusal and not the stream's reset, and
/// no part of it was written.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_wave_too_large_for_one_message_is_refused_with_413_and_never_cut() {
    run(async {
        let caller = caller();
        let (_target, _opener, _send, mut reader) = session(&caller, Mode::HugeWave).await;
        // The first thing on the stream is the refusal, so no wave began.
        let refused = failure(reader.read().await.expect("the session answers"));
        assert_eq!(refused.status, 413);
        assert!(
            refused
                .message
                .starts_with("P2P RPC message too large: 16777"),
            "{}",
            refused.message
        );
        assert_eq!(refused.outcome, Some(WriteOutcome::Aborted));
    });
}

/// What the caller may send is what the open wave needs: a header that
/// announces more ends the session before its body is sent.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn an_answer_larger_than_its_wave_needs_is_refused_before_its_body_is_sent() {
    run(async {
        let caller = caller();
        let (_target, _opener, mut send, mut reader) = session(&caller, Mode::OneBlock).await;
        assert!(matches!(
            reader.read().await.expect("a wave"),
            Reply::Wave(wave) if wave.blocks.len() == 1
        ));
        // Only the length is sent, and it is the most a message may be.
        send.write_all(&(MAX_MESSAGE as u32).to_be_bytes())
            .await
            .unwrap();
        let refused = failure(reader.read().await.expect("the session answers"));
        assert_eq!(refused.status, 413);
        // The bound is the wave's: a constant and a signature's room for its block.
        assert_eq!(
            refused.message,
            "P2P RPC message too large: 16777216 bytes, at most 328"
        );
        assert_eq!(refused.outcome, Some(WriteOutcome::Aborted));
    });
}

/// An answer with a signature for no block is refused as it is, before a
/// string is made of each signature.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn an_answer_with_more_signatures_than_its_wave_has_blocks_is_refused() {
    run(async {
        let caller = caller();
        let (_target, _opener, mut send, mut reader) = session(&caller, Mode::OneBlock).await;
        let Reply::Wave(wave) = reader.read().await.expect("a wave") else {
            panic!("not a wave");
        };
        let signature = serde_bytes::ByteBuf::from(caller.private.sign(&wave.blocks[0]).unwrap());
        let answer = Ask::Signatures(crate::rpc::sign_wire::Signatures {
            wave: wave.wave,
            signatures: vec![signature.clone(), signature],
        });
        frame::write(&mut send, &answer).await.unwrap();
        let Reply::Ok(body) = reader.read().await.expect("the session answers") else {
            panic!("an answer with a signature too many was taken");
        };
        let response: QueryResponse = serde_json::from_slice(&body).unwrap();
        let error = &response.errors[0].message;
        assert!(
            error.contains("an answer holds 2 signatures for a wave of 1 blocks"),
            "{error}"
        );
    });
}

/// The largest honest answer fits what the target allows for its wave.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn an_answer_with_a_signature_for_every_block_of_its_wave_fits() {
    for blocks in [1, 2, 1000, 100_000] {
        let seen = Seen::default();
        seen.open_blocks.store(blocks, Ordering::Relaxed);
        let answer = Ask::Signatures(crate::rpc::sign_wire::Signatures {
            wave: u64::MAX,
            signatures: vec![serde_bytes::ByteBuf::from(vec![0xff; 64]); blocks],
        });
        let size = frame::encode(&answer).unwrap().len();
        assert!(
            size <= seen.allowance(),
            "{size} bytes of {blocks} signatures, of {} allowed",
            seen.allowance()
        );
    }
}

/// A refusal of the commit by the serving rule is told as it is, with the
/// write ruled out.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_commit_the_serving_rule_refuses_says_the_write_did_not_happen() {
    run(async {
        let caller = caller();
        let (_target, _opener, mut send, mut reader) =
            session(&caller, Mode::RefusedAtCommit).await;
        let Reply::Wave(wave) = reader.read().await.expect("a wave") else {
            panic!("not a wave");
        };
        let signatures = wave
            .blocks
            .iter()
            .map(|block| serde_bytes::ByteBuf::from(caller.private.sign(block).unwrap()))
            .collect();
        let answer = Ask::Signatures(crate::rpc::sign_wire::Signatures {
            wave: wave.wave,
            signatures,
        });
        frame::write(&mut send, &answer).await.unwrap();
        let refused = failure(reader.read().await.expect("the session answers"));
        assert_eq!(refused.status, 403);
        assert_eq!(refused.message, P2P_API_REFUSED);
        assert_eq!(refused.outcome, Some(WriteOutcome::Aborted));
    });
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_result_that_cannot_be_written_after_the_commit_is_indeterminate() {
    assert_eq!(
        after_signing(&Failure::new(500, "the result is not JSON")),
        WriteOutcome::Indeterminate
    );
    assert_eq!(
        after_signing(&Failure::new(403, P2P_API_REFUSED)),
        WriteOutcome::Aborted
    );
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_cut_session_is_aborted_until_every_wave_it_sent_was_answered() {
    let seen = Seen::default();
    assert_eq!(seen.outcome(), WriteOutcome::Aborted, "no wave was sent");
    seen.waves.store(2, Ordering::Relaxed);
    seen.answers.store(1, Ordering::Relaxed);
    assert_eq!(seen.outcome(), WriteOutcome::Aborted, "a wave is open");
    seen.answers.store(2, Ordering::Relaxed);
    assert_eq!(seen.outcome(), WriteOutcome::Indeterminate);
}

/// Reads what it is sent and says how much room the reader held for it, and
/// when the length of the message has arrived.
struct Holds {
    held: Arc<OnceCell<usize>>,
    length_arrived: Arc<Event>,
}

#[async_trait]
impl StreamHandler for Holds {
    async fn handle(&self, stream: &mut InboundStream) {
        let mut reader = Reader::new(&mut stream.recv);
        let read = reader
            .read_within::<Ask>(|| {
                self.length_arrived.set();
                MAX_MESSAGE
            })
            .await;
        assert!(read.is_err(), "the message never arrived whole");
        let _ = self.held.set(reader.held());
        let _ = stream.send.finish().await;
    }
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_length_announced_and_never_followed_costs_no_room() {
    run(async {
        let held = Arc::new(OnceCell::new());
        let length_arrived = Arc::new(Event::new());
        let target = endpoint(vec![DefraRegistration::new(
            DefraProtocol::RpcStream,
            LONG,
            Arc::new(Holds {
                held: held.clone(),
                length_arrived: length_arrived.clone(),
            }),
        )])
        .await;
        let addrs = target.listen_addresses().await.unwrap();
        let peer = target.local_peer_id().clone();
        let (mut send, mut recv) = endpoint(Vec::new())
            .await
            .open_defra_stream(&peer, addrs, DefraProtocol::RpcStream, vec![1])
            .await
            .unwrap();
        // The most a message may be, and once the target has it, one byte of it.
        send.write_all(&(MAX_MESSAGE as u32).to_be_bytes())
            .await
            .unwrap();
        length_arrived.wait().await;
        send.write_all(&[0]).await.unwrap();
        send.finish().await.unwrap();
        recv.read_to_end(MAX_MESSAGE).await.unwrap();
        let held = *held.get().expect("the handler read");
        assert!(held < 1024 * 1024, "{held} bytes held for one");
    });
}
