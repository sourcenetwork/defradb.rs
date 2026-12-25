//! The stream of a client-signing call, read and written message by message
//! below the client, to see what the target does between its waves. Every wait
//! has a deadline and none sleeps; what a refused or cut session left is read
//! on the target once its stream has ended.

use db::block::builder::ClientCreateSignatures;
use defra_p2p_adapter::rpc::frame::{Call, Failure, Reply};
use defra_p2p_adapter::rpc::sign_wire::{Ask, Signatures, Wave};
use defra_p2p_adapter::rpc::StreamOperation;
use defra_pinc::{DefraProtocol, ProtocolRecvStream, ProtocolSendStream};
use query::QueryResponse;
use serde_json::{json, Value};

use super::peer_signing::{graph, Fixture, CREATE};
use super::peer_streams::within;

/// One client-signing stream, read and written message by message.
pub(super) struct Raw {
    pub(super) send: ProtocolSendStream,
    recv: ProtocolRecvStream,
    arrived: Vec<u8>,
}

impl Raw {
    pub(super) async fn open(
        fixture: &Fixture,
        token: Option<String>,
        txn: Option<&str>,
        input: &Value,
        key: &str,
    ) -> Self {
        Self::open_query(fixture, CREATE, token, txn, input, key).await
    }

    pub(super) async fn open_query(
        fixture: &Fixture,
        query: &str,
        token: Option<String>,
        txn: Option<&str>,
        input: &Value,
        key: &str,
    ) -> Self {
        let call = Call {
            version: 1,
            token,
            txn: txn.map(str::to_owned),
            operation: StreamOperation::ClientSign {
                query: query.into(),
                operation_name: None,
                variables: Some(json!({ "input": input })),
                public_key: key.into(),
            },
        };
        let (peer, addrs) = defra_pinc::parse_public_peer_addr(&fixture.address).unwrap();
        let transport = fixture
            .caller
            .p2p_system()
            .unwrap()
            .pinc_transport()
            .unwrap()
            .clone();
        let (send, recv) = transport
            .open_defra_stream(
                &peer,
                addrs,
                DefraProtocol::RpcStream,
                call.encode().unwrap(),
            )
            .await
            .unwrap();
        Self {
            send,
            recv,
            arrived: Vec::new(),
        }
    }

    /// The next message, `None` once the peer ended the stream.
    pub(super) async fn next(&mut self) -> Option<Reply> {
        loop {
            if let Some(length) = self.arrived.get(..4) {
                let length = u32::from_be_bytes(length.try_into().unwrap()) as usize;
                if self.arrived.len() >= 4 + length {
                    let rest = self.arrived.split_off(4 + length);
                    let message = std::mem::replace(&mut self.arrived, rest);
                    return Some(defra_core::cbor::from_slice(&message[4..]).unwrap());
                }
            }
            match within("the peer's next message", self.recv.read_chunk()).await {
                Ok(Some(chunk)) => self.arrived.extend_from_slice(&chunk),
                // A peer that leaves a stream unfinished resets it.
                Err(defra_pinc::Error::StreamReset { .. }) | Ok(None) => {
                    assert!(self.arrived.is_empty(), "the stream ended inside a message");
                    return None;
                }
                Err(error) => panic!("the stream failed: {error}"),
            }
        }
    }

    async fn wave(&mut self) -> Wave {
        match self.next().await {
            Some(Reply::Wave(wave)) => wave,
            other => panic!("no wave: {other:?}"),
        }
    }

    /// The failure the peer ends the stream with, then the end.
    pub(super) async fn ends_with(&mut self) -> Failure {
        let Some(Reply::Error(failure)) = self.next().await else {
            panic!("no refusal");
        };
        assert!(self.next().await.is_none(), "the stream goes on");
        failure
    }

    pub(super) async fn write(&mut self, body: Vec<u8>) {
        let mut framed = (body.len() as u32).to_be_bytes().to_vec();
        framed.extend_from_slice(&body);
        self.send.write_vec(framed).await.unwrap();
    }

    /// The signatures of `graph` for `wave`.
    async fn answer(&mut self, graph: &mut ClientCreateSignatures, wave: &Wave) {
        self.answer_with(graph, wave, false).await;
    }

    /// [`Self::answer`], with the first signature changed when `forge` is set.
    async fn answer_with(&mut self, graph: &mut ClientCreateSignatures, wave: &Wave, forge: bool) {
        let mut signatures = graph.respond(&wave.blocks).unwrap();
        if forge {
            signatures[0][0] ^= 1;
        }
        let ask = Ask::Signatures(Signatures {
            wave: wave.wave,
            signatures: signatures.into_iter().map(Into::into).collect(),
        });
        self.write(defra_core::cbor::to_vec(&ask).unwrap()).await;
    }
}

pub(super) async fn waiting(
    fixture: &Fixture,
    seconds: u64,
) -> (Raw, ClientCreateSignatures, Wave) {
    let input = json!({ "name": "Ada" });
    let graph = graph(fixture, &input, &fixture.peer);
    let token = fixture.peer.token(&fixture.address, seconds);
    let key = fixture.peer.signing().public_key_hex.clone();
    let mut raw = Raw::open(fixture, Some(token), None, &input, &key).await;
    let wave = raw.wave().await;
    assert_eq!(wave.wave, 1);
    (raw, graph, wave)
}

impl Raw {
    /// Answers `wave` and every wave after it, then returns what comes next.
    async fn signs(&mut self, graph: &mut ClientCreateSignatures, mut wave: Wave) -> Option<Reply> {
        loop {
            self.answer(graph, &wave).await;
            match self.next().await {
                Some(Reply::Wave(next)) => wave = next,
                other => return other,
            }
        }
    }
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_stream_that_ends_before_its_signatures_arrive_stores_nothing() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let fixture = Fixture::new().await;
            let (mut raw, _graph, _wave) = waiting(&fixture, 600).await;
            raw.send.finish().await.unwrap();
            // The target ends the stream only once the session is over.
            assert!(raw.next().await.is_none());
            assert!(fixture.names().await.is_empty());
            fixture.finish().await;
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_signature_that_does_not_verify_stores_nothing() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let fixture = Fixture::new().await;
            let (mut raw, mut graph, wave) = waiting(&fixture, 600).await;
            raw.answer_with(&mut graph, &wave, true).await;
            let Some(Reply::Ok(body)) = raw.next().await else {
                panic!("a forged signature was taken");
            };
            let response: QueryResponse = serde_json::from_slice(&body).unwrap();
            assert_eq!(
                response.errors[0].message,
                "signature 0 of signing wave 1 does not sign a block of the approved graph"
            );
            assert!(response.data.is_none(), "{:?}", response.data);
            assert!(raw.next().await.is_none());
            assert!(fixture.names().await.is_empty());
            fixture.finish().await;
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_write_signed_while_access_control_is_off_is_not_committed() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let fixture = Fixture::new().await;
            let (mut raw, mut graph, wave) = waiting(&fixture, 600).await;
            let nac = fixture.target.nac_manager();
            nac.disable_as(&fixture.owner.caller()).await.unwrap();
            let Some(Reply::Error(refusal)) = raw.signs(&mut graph, wave).await else {
                panic!("a write signed while NAC is off was answered");
            };
            assert_eq!(
                (refusal.status, refusal.message.as_str()),
                (403, defra_core::P2P_API_REFUSED)
            );
            assert_eq!(refusal.outcome, Some(query::txn::WriteOutcome::Aborted));
            nac.re_enable_as(&fixture.owner.caller()).await.unwrap();
            assert!(raw.next().await.is_none());
            assert!(fixture.names().await.is_empty());
            fixture.finish().await;
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_session_ends_with_its_token_and_stores_nothing() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let fixture = Fixture::new().await;
            let (mut raw, _graph, _wave) = waiting(&fixture, 4).await;
            let refusal = raw.ends_with().await;
            assert_eq!(
                (refusal.status, refusal.message.as_str()),
                (403, "auth token has expired")
            );
            assert_eq!(refusal.outcome, Some(query::txn::WriteOutcome::Aborted));
            assert!(fixture.names().await.is_empty());
            fixture.finish().await;
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_message_too_large_to_read_ends_the_session_and_says_so() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let fixture = Fixture::new().await;
            let (mut raw, _graph, _wave) = waiting(&fixture, 600).await;
            let size: u32 = 16 * 1024 * 1024 + 1;
            raw.send
                .write_vec(size.to_be_bytes().to_vec())
                .await
                .unwrap();
            let refusal = raw.ends_with().await;
            assert_eq!(
                (refusal.status, refusal.message.as_str()),
                (
                    413,
                    "P2P RPC message too large: 16777217 bytes, at most 328"
                )
            );
            assert_eq!(refusal.outcome, Some(query::txn::WriteOutcome::Aborted));
            assert!(fixture.names().await.is_empty());
            fixture.finish().await;
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_node_that_stops_ends_the_session_it_is_waiting_in() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let fixture = Fixture::new().await;
            let (mut raw, _graph, _wave) = waiting(&fixture, 600).await;
            let stopping = futures::future::join(fixture.target.shutdown(), raw.ends_with());
            let (stopped, refusal) = within("the session ends and the node stops", stopping).await;
            stopped.unwrap();
            assert_eq!(
                (refusal.status, refusal.message.as_str()),
                (503, "node is shutting down")
            );
            assert_eq!(refusal.outcome, Some(query::txn::WriteOutcome::Aborted));
            fixture.caller.shutdown().await.unwrap();
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_transaction_that_does_not_parse_is_refused_before_a_wave_is_sent() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let fixture = Fixture::new().await;
            let input = json!({ "name": "Ada" });
            let token = fixture.peer.token(&fixture.address, 600);
            let key = fixture.peer.signing().public_key_hex.clone();
            let mut raw =
                Raw::open(&fixture, Some(token), Some("not a number"), &input, &key).await;
            let refusal = raw.ends_with().await;
            assert_eq!(
                (refusal.status, refusal.message.as_str()),
                (400, "invalid transaction id")
            );
            assert_eq!(refusal.outcome, Some(query::txn::WriteOutcome::Aborted));
            assert!(fixture.names().await.is_empty());
            fixture.finish().await;
        })
        .unwrap()
}
