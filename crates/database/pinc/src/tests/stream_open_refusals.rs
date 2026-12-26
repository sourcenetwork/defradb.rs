//! A stream that cannot be opened tells this node's own refusal from a peer
//! that could not be reached: the first is `NotSent`, the second
//! `NotConnected`, and callers act on which.

use std::time::Duration;

use super::{connect, loopback, run, seeds, TestNode};
use crate::{
    Error, PincAllowlistConfig, PincEndpointConfig, PincTransport, Priority, Reach, StreamProtocol,
};
use p2p::transport::P2PTransport;

async fn open_error(from: &PincTransport, to: &PincTransport) -> Error {
    let protocol = StreamProtocol::new(
        b"/test/none/1",
        Priority::Sync,
        1024,
        Duration::from_secs(5),
    );
    let addrs = to.listen_addresses().await.unwrap();
    from.open_stream(to.local_peer_id(), addrs, &protocol, b"once".to_vec())
        .await
        .err()
        .expect("the stream opened")
}

fn refused_here(error: &Error, says: &str) {
    assert!(matches!(error, Error::NotSent(_)), "{error:?}");
    assert_eq!(error.reach(), Reach::NothingSent);
    assert!(error.to_string().contains(says), "{error}");
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.lost_answer")]
fn a_full_connection_table_is_this_nodes_refusal_not_an_unreached_peer() {
    run(async {
        let mut config = PincEndpointConfig::new(seeds(), loopback());
        config.max_connections = 1;
        let caller = TestNode::with_config(config).await;
        let held = TestNode::spawn().await;
        let other = TestNode::spawn().await;
        connect(&caller.transport, &held.transport).await;
        let error = open_error(&caller.transport, &other.transport).await;
        refused_here(&error, "the connection table is full");
        for node in [caller, held, other] {
            node.shutdown().await;
        }
    });
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.lost_answer")]
fn a_peer_this_node_disconnected_is_not_dialed_and_not_called_unreached() {
    run(async {
        let caller = TestNode::spawn().await;
        let peer = TestNode::spawn().await;
        connect(&caller.transport, &peer.transport).await;
        caller.transport.disconnect(&peer.id).await.unwrap();
        let error = open_error(&caller.transport, &peer.transport).await;
        refused_here(&error, "explicitly disconnected");
        caller.shutdown().await;
        peer.shutdown().await;
    });
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.lost_answer")]
fn a_peer_the_operator_denied_is_refused_by_this_nodes_own_access_check() {
    run(async {
        let caller = TestNode::spawn().await;
        let peer = TestNode::spawn().await;
        caller.transport.deny_peer(&peer.id).await.unwrap();
        let error = open_error(&caller.transport, &peer.transport).await;
        assert!(matches!(error, Error::NotSent(_)), "{error:?}");
        assert_eq!(error.reach(), Reach::NothingSent);
        caller.shutdown().await;
        peer.shutdown().await;
    });
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.lost_answer")]
fn a_peer_that_refuses_the_connection_is_an_unreached_peer() {
    run(async {
        let caller = TestNode::spawn().await;
        let peer =
            TestNode::with_allowlist(PincAllowlistConfig::Explicit(Default::default())).await;
        let error = open_error(&caller.transport, &peer.transport).await;
        assert!(matches!(error, Error::NotConnected(_)), "{error:?}");
        assert_eq!(error.reach(), Reach::NoConnection);
        caller.shutdown().await;
        peer.shutdown().await;
    });
}
