//! What a request half that ended in a refusal, and a read that failed, come to
//! together.

use defra_pinc::{
    DefraProtocol, DefraRegistration, Error, InboundStream, StreamHandler, RESET_BUSY,
    RESET_STALLED, RESET_UNKNOWN_SERVICE,
};
use p2p::P2PTransport;
use query::executor::QueryRequest;
use query::txn::WriteOutcome;

use super::stopped_tests::{reset, told, Told};
use super::tests::endpoint;
use super::*;
use regolith::sync::Event;

use crate::rpc::frame::{FrameError, Reader, Reply, MAX_MESSAGE};

/// Says `bytes`, if any, as its whole answer and then waits.
struct Says(Vec<u8>);

#[async_trait::async_trait]
impl StreamHandler for Says {
    async fn handle(&self, stream: &mut InboundStream) {
        if !self.0.is_empty() {
            stream.send.write_vec(self.0.clone()).await.unwrap();
        }
        std::future::pending().await
    }
}

/// An answer that is no message, or is more than a message may be, came after
/// bytes of the peer: whether the peer ran the call is not known, so a write
/// is neither `aborted` nor decided.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.lost_answer")]
fn an_answer_that_cannot_be_read_leaves_a_write_undecided() {
    edge::testing::edge()
        .block_on(async {
            let garbled = [&[0, 0, 0, 3][..], &[0xff; 3]].concat();
            let too_large = u32::MAX.to_be_bytes().to_vec();
            for (label, answer) in [("garbled", garbled), ("too large", too_large)] {
                let target = endpoint(vec![DefraRegistration::new(
                    DefraProtocol::Rpc,
                    std::time::Duration::from_secs(30),
                    std::sync::Arc::new(Says(answer)),
                )])
                .await;
                let addrs = target.listen_addresses().await.unwrap();
                let peer = target.local_peer_id().clone();
                let client = RpcClient::new(endpoint(Vec::new()).await, peer, addrs, None);
                for (query, expected) in [
                    (
                        "mutation { add_Users(input: []) { _docID } }",
                        Some(WriteOutcome::Indeterminate),
                    ),
                    ("query { Users { _docID } }", None),
                ] {
                    let error = client.execute(QueryRequest::new(query), None).await;
                    assert!(
                        matches!(&error, Err(CallError::NoAnswer { outcome, .. }) if *outcome == expected),
                        "{label}, {query}: {error:?}"
                    );
                }
            }
        })
        .unwrap();
}

fn codec() -> FrameError {
    FrameError::Codec(defra_core::cbor::from_slice::<u32>(&[0xff]).unwrap_err())
}

fn closed() -> FrameError {
    Error::ConnectionClosed { source: None }.into()
}

/// A reader of a stream whose peer said `bytes`, if any, which are the length
/// of a message and no more of it: the reader has what arrived, and waits for
/// the rest.
pub(in crate::rpc) async fn reader_holding(bytes: &[u8]) -> Reader {
    let target = endpoint(vec![DefraRegistration::new(
        DefraProtocol::Rpc,
        std::time::Duration::from_secs(30),
        std::sync::Arc::new(Says(bytes.to_vec())),
    )])
    .await;
    let addrs = target.listen_addresses().await.unwrap();
    let peer = target.local_peer_id().clone();
    let (_send, recv) = endpoint(Vec::new())
        .await
        .open_defra_stream(&peer, addrs, DefraProtocol::Rpc, vec![1])
        .await
        .unwrap();
    let mut reader = Reader::new(recv);
    if !bytes.is_empty() {
        // The reader asks how much a message may hold once its length is here,
        // and a read cut short keeps what arrived.
        let length_arrived = Event::new();
        let read = reader.read_within::<Reply>(|| {
            length_arrived.set();
            MAX_MESSAGE
        });
        let arrived = futures::future::select(Box::pin(read), Box::pin(length_arrived.wait()));
        p2p::rt::time::timeout(std::time::Duration::from_secs(30), arrived)
            .await
            .expect("the bytes arrive in time");
    }
    assert_eq!(reader.holds_bytes(), !bytes.is_empty());
    reader
}

/// A request half that ended in a refusal speaks only when the read has nothing
/// of its own to say: a reset of the peer's, or bytes of it that are no whole
/// message (one that cannot be read, or ended half way), are its word, and so
/// is any frame or part of one that came before: after a word of the peer no
/// reset says it ran nothing.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.lost_answer")]
fn a_refused_request_half_does_not_outrank_a_read_that_says_something() {
    edge::testing::edge()
        .block_on(async {
            let seeds = defra_pinc::PeerSeeds::generate().unwrap();
            let peer = defra_pinc::peer_id_from_seeds(&seeds).unwrap();
            let client = RpcClient::new(endpoint(Vec::new()).await, peer, Vec::new(), None);
            let eof = |received| {
                FrameError::from(Error::UnexpectedEof {
                    expected: 4,
                    received,
                })
            };
            let empty = reader_holding(&[]).await;
            let some = reader_holding(&[0, 0, 0, 9]).await;
            for (label, read, ended, chunked, reader, expected) in [
                (
                    "too large",
                    FrameError::TooLarge(2, 1),
                    RESET_BUSY,
                    false,
                    &empty,
                    Told::Lost,
                ),
                (
                    "garbled",
                    codec(),
                    RESET_UNKNOWN_SERVICE,
                    false,
                    &empty,
                    Told::Lost,
                ),
                (
                    "ended half way, busy",
                    eof(2),
                    RESET_BUSY,
                    false,
                    &empty,
                    Told::Lost,
                ),
                (
                    "ended half way, not served",
                    eof(2),
                    RESET_UNKNOWN_SERVICE,
                    false,
                    &empty,
                    Told::Lost,
                ),
                (
                    "its own reset",
                    reset(RESET_STALLED).into(),
                    RESET_BUSY,
                    false,
                    &empty,
                    Told::RanNothing,
                ),
                (
                    "a frame arrived, busy",
                    closed(),
                    RESET_BUSY,
                    true,
                    &empty,
                    Told::Lost,
                ),
                (
                    "a frame arrived, not served",
                    closed(),
                    RESET_UNKNOWN_SERVICE,
                    true,
                    &empty,
                    Told::Lost,
                ),
                (
                    "bytes held, busy",
                    closed(),
                    RESET_BUSY,
                    false,
                    &some,
                    Told::Lost,
                ),
                (
                    "bytes held, not served",
                    closed(),
                    RESET_UNKNOWN_SERVICE,
                    false,
                    &some,
                    Told::Lost,
                ),
                (
                    "bytes held, its own busy reset",
                    reset(RESET_BUSY).into(),
                    RESET_STALLED,
                    false,
                    &some,
                    Told::Lost,
                ),
                (
                    "bytes held, its own reset, not served",
                    reset(RESET_UNKNOWN_SERVICE).into(),
                    RESET_STALLED,
                    false,
                    &some,
                    Told::Lost,
                ),
                (
                    "no bytes held, its own busy reset",
                    reset(RESET_BUSY).into(),
                    RESET_STALLED,
                    false,
                    &empty,
                    Told::Busy,
                ),
                (
                    "nothing said, busy",
                    closed(),
                    RESET_BUSY,
                    false,
                    &empty,
                    Told::Busy,
                ),
                (
                    "ended empty, busy",
                    eof(0),
                    RESET_BUSY,
                    false,
                    &empty,
                    Told::Busy,
                ),
                (
                    "nothing said, not served",
                    closed(),
                    RESET_UNKNOWN_SERVICE,
                    false,
                    &empty,
                    Told::NotServed,
                ),
            ] {
                let ended = reset(ended);
                let error = client.read_stopped(read, Some(&ended), true, chunked, reader);
                assert_eq!(told(&error, true), expected, "{label}: {error:?}");
            }
        })
        .unwrap();
}

/// A node whose connection table is full refuses a call to a second peer
/// itself: it says so, and the peer is not called unreached.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.lost_answer")]
fn a_call_this_node_has_no_connection_for_says_so_and_is_aborted() {
    edge::testing::edge()
        .block_on(async {
            let held = endpoint(Vec::new()).await;
            let other = endpoint(Vec::new()).await;
            let config = defra_pinc::PincEndpointConfig {
                max_connections: 1,
                ..defra_pinc::PincEndpointConfig::new(
                    defra_pinc::PeerSeeds::generate().unwrap(),
                    (std::net::Ipv4Addr::LOCALHOST, 0).into(),
                )
            };
            let (caller, ..) = defra_pinc::spawn_endpoint(config, edge::testing::edge())
                .await
                .unwrap();
            caller
                .dial(held.local_peer_id(), held.listen_addresses().await.unwrap())
                .await
                .unwrap();
            caller
                .poll_until_connected(held.local_peer_id(), std::time::Duration::from_secs(10))
                .await
                .unwrap();
            let addrs = other.listen_addresses().await.unwrap();
            let client = RpcClient::new(caller, other.local_peer_id().clone(), addrs, None);
            for (query, expected) in [
                (
                    "mutation { add_Users(input: []) { _docID } }",
                    Some(WriteOutcome::Aborted),
                ),
                ("query { Users { _docID } }", None),
            ] {
                let error = client.execute(QueryRequest::new(query), None).await;
                match &error {
                    Err(CallError::NoAnswer {
                        outcome, reason, ..
                    }) if *outcome == expected => {
                        assert!(reason.contains("the connection table is full"), "{reason}");
                    }
                    other => panic!("{query}: {other:?}"),
                }
            }
        })
        .unwrap();
}
