//! `DisconnectPeers` sticks on both sides (#3510): the node that disconnects
//! a peer refuses it whichever side dials, the peer it hung up on does not
//! dial it back, and only an explicit dial lifts either.

use pinc::{Admission, Direction, NodeId};

use p2p::transport::{DisconnectGateSnapshot, P2PTransport, PeerId, TransportEvent};

use super::super::admission::Allowlist;
use super::super::disconnect_gate::{DisconnectGate, Insert, PeerFifo, PincAdmission};
use super::super::{PincAllowlistConfig, PincEndpointConfig, PincTransport};
use super::{connect, loopback, run, TestNode, IO_TIMEOUT};

fn node(n: u8) -> NodeId {
    pinc::Identity::from_seed(&[n; 32]).unwrap().node_id()
}

fn gate_of(blocked: usize, quiet: usize) -> DisconnectGateSnapshot {
    DisconnectGateSnapshot {
        blocked,
        quiet,
        capacity: super::super::disconnect_gate::MAX_GATED_PEERS,
        ..Default::default()
    }
}

async fn gate(transport: &PincTransport) -> DisconnectGateSnapshot {
    transport.disconnect_gate().await.unwrap().unwrap()
}

async fn disconnected(node: &mut TestNode, from: &PeerId) {
    node.next(|event| match event {
        TransportEvent::PeerDisconnected(peer) if peer == *from => Some(()),
        _ => None,
    })
    .await;
}

async fn learned(node: &mut TestNode, from: &PeerId) {
    node.next(|event| match event {
        TransportEvent::PeersLearned { peer_id } if peer_id == *from => Some(()),
        _ => None,
    })
    .await;
}

async fn linked(transport: &PincTransport, to: &PeerId) -> bool {
    transport.peer_connection(to).await.unwrap().is_some()
}

/// `b` dials `a`, so `a`'s access hook holds a cached answer admitting `b`'s
/// dials, then `a` disconnects `b`; each waits until its gate holds the other.
async fn hang_up(a: &mut TestNode, b: &mut TestNode) {
    connect(&b.transport, &a.transport).await;
    a.transport.disconnect(&b.id).await.unwrap();
    disconnected(b, &a.id).await;
    assert_eq!(gate(&a.transport).await, gate_of(1, 0));
    assert_eq!(gate(&b.transport).await, gate_of(0, 1));
}

#[test]
fn the_disconnected_peer_cannot_connect_back() {
    run(async {
        let mut a = TestNode::spawn().await;
        let mut b = TestNode::spawn().await;
        hang_up(&mut a, &mut b).await;
        let a_addrs = a.transport.listen_addresses().await.unwrap();
        // b's explicit dial lifts b's quiet, and a refuses it all the same.
        let refused = b.transport.dial_explicit(&a.id, a_addrs).await;
        assert!(refused.is_err(), "a let b back in: {refused:?}");
        assert!(!linked(&a.transport, &b.id).await);
        assert_eq!(gate(&a.transport).await, gate_of(1, 0));
        a.shutdown().await;
        b.shutdown().await;
    });
}

#[test]
fn a_plain_dial_does_not_lift_a_disconnect() {
    run(async {
        let mut a = TestNode::spawn().await;
        let mut b = TestNode::spawn().await;
        hang_up(&mut a, &mut b).await;
        let b_addrs = b.transport.listen_addresses().await.unwrap();
        let refused = a.transport.dial(&b.id, b_addrs).await.unwrap_err();
        assert!(
            refused.to_string().contains("was explicitly disconnected"),
            "{refused}"
        );
        let a_addrs = a.transport.listen_addresses().await.unwrap();
        let refused = b.transport.dial(&a.id, a_addrs).await.unwrap_err();
        assert!(
            refused.to_string().contains("was explicitly disconnected"),
            "{refused}"
        );
        assert_eq!(gate(&a.transport).await, gate_of(1, 0));
        assert_eq!(gate(&b.transport).await, gate_of(0, 1));
        a.shutdown().await;
        b.shutdown().await;
    });
}

/// An explicit dial from the disconnecting side connects the two again and
/// lifts the disconnect on both: the peer's quiet goes when it is dialed.
#[test]
fn an_explicit_dial_lifts_the_disconnect_on_both_sides() {
    run(async {
        let mut a = TestNode::spawn().await;
        let mut b = TestNode::spawn().await;
        hang_up(&mut a, &mut b).await;
        let b_addrs = b.transport.listen_addresses().await.unwrap();
        a.transport.dial_explicit(&b.id, b_addrs).await.unwrap();
        b.transport
            .poll_until_connected(&a.id, IO_TIMEOUT)
            .await
            .unwrap();
        assert_eq!(gate(&a.transport).await, gate_of(0, 0));
        assert_eq!(gate(&b.transport).await, gate_of(0, 0));
        a.shutdown().await;
        b.shutdown().await;
    });
}

/// After the disconnect, a third node hands each side a peer list naming the
/// other: neither dials.
#[test]
fn peer_exchange_dials_neither_side_back() {
    run(async {
        let mut a = TestNode::spawn().await;
        let mut b = TestNode::spawn().await;
        hang_up(&mut a, &mut b).await;
        // x's list names b to a.
        let x = TestNode::spawn().await;
        connect(&x.transport, &b.transport).await;
        connect(&x.transport, &a.transport).await;
        learned(&mut a, &x.id).await;
        // y's list names a to b.
        let y = TestNode::spawn().await;
        connect(&y.transport, &a.transport).await;
        connect(&y.transport, &b.transport).await;
        learned(&mut b, &y.id).await;
        assert!(!linked(&a.transport, &b.id).await);
        assert!(!linked(&b.transport, &a.id).await);
        for node in [a, b, x, y] {
            node.shutdown().await;
        }
    });
}

/// The disconnecting node restarts and forgets its block: the peer it hung up
/// on still does not dial it back, however a list names it.
#[test]
fn the_peer_hung_up_on_keeps_away_from_a_restarted_node() {
    run(async {
        let a_seed = super::seeds();
        let config = |seed| {
            let mut config = PincEndpointConfig::new(seed, loopback());
            config.max_connections = 8;
            config
        };
        let mut a = TestNode::with_config(config(a_seed.clone())).await;
        let mut b = TestNode::spawn().await;
        hang_up(&mut a, &mut b).await;
        a.shutdown().await;
        let a = TestNode::with_config(config(a_seed)).await;
        assert_eq!(gate(&a.transport).await, gate_of(0, 0));
        let mut b = b;
        let y = TestNode::spawn().await;
        connect(&y.transport, &a.transport).await;
        connect(&y.transport, &b.transport).await;
        learned(&mut b, &y.id).await;
        assert!(!linked(&b.transport, &a.id).await);
        assert_eq!(gate(&b.transport).await, gate_of(0, 1));
        for node in [a, b, y] {
            node.shutdown().await;
        }
    });
}

/// A link that ends any other way (here the peer shuts down) quiets nothing.
#[test]
fn a_dropped_link_quiets_nothing() {
    run(async {
        let mut a = TestNode::spawn().await;
        let b = TestNode::spawn().await;
        connect(&a.transport, &b.transport).await;
        let b_id = b.id.clone();
        b.shutdown().await;
        disconnected(&mut a, &b_id).await;
        assert_eq!(gate(&a.transport).await, gate_of(0, 0));
        a.shutdown().await;
    });
}

#[test]
fn the_hook_refuses_a_blocked_peer_every_way_and_a_quiet_one_outbound_only() {
    let admission = PincAdmission {
        allowlist: Allowlist::from_config(&PincAllowlistConfig::AcceptAll).unwrap(),
        gate: DisconnectGate::default(),
    };
    let (blocked, quiet, other) = (node(1), node(2), node(3));
    admission.gate.block(blocked);
    admission.gate.quiet(quiet);
    for dir in [Direction::Inbound, Direction::Outbound, Direction::Gossip] {
        assert!(!admission.admit(&blocked, b"m", dir), "{dir:?}");
        assert!(admission.admit(&other, b"m", dir), "{dir:?}");
    }
    assert!(!admission.admit(&quiet, b"m", Direction::Outbound));
    assert!(admission.admit(&quiet, b"m", Direction::Inbound));
    assert!(admission.admit(&quiet, b"m", Direction::Gossip));
    assert!(admission.gate.lift(&blocked));
    assert!(admission.admit(&blocked, b"m", Direction::Inbound));
}

/// A full set forgets its oldest peer, counts it, and the forgotten peer is
/// admitted again.
#[test]
fn a_full_gate_evicts_its_oldest_peer_and_counts_it() {
    let gate = DisconnectGate::with_capacity(2);
    let admission = PincAdmission {
        allowlist: Allowlist::from_config(&PincAllowlistConfig::AcceptAll).unwrap(),
        gate: gate.clone(),
    };
    for n in 1..=3 {
        gate.block(node(n));
        gate.quiet(node(10 + n));
    }
    let snapshot = gate.snapshot();
    assert_eq!(
        snapshot,
        DisconnectGateSnapshot {
            blocked: 2,
            quiet: 2,
            capacity: 2,
            blocked_evicted_total: 1,
            quiet_evicted_total: 1,
        }
    );
    assert!(admission.admit(&node(1), b"m", Direction::Inbound));
    assert!(!admission.admit(&node(2), b"m", Direction::Inbound));
    assert!(gate.may_dial(&node(11)));
    assert!(!gate.may_dial(&node(12)));
}

/// Only live peers count against the capacity: a removed peer's stale entry
/// never pushes a live one out, and never drops the same peer inserted again.
#[test]
fn a_stale_entry_never_evicts_a_live_peer() {
    let mut fifo = PeerFifo::with_capacity(2);
    assert_eq!(fifo.insert(node(1)), added(None));
    assert_eq!(fifo.insert(node(1)), not_added());
    assert_eq!(fifo.insert(node(2)), added(None));
    assert!(fifo.remove(&node(2)));
    assert_eq!(fifo.insert(node(3)), added(None));
    assert!(fifo.contains(&node(1)) && fifo.contains(&node(3)));
    assert_eq!(fifo.evicted(), 0);

    assert!(fifo.remove(&node(1)));
    assert_eq!(fifo.insert(node(1)), added(None));
    // Past the capacity, the stale entries are skipped and the oldest live
    // peer, 3, leaves; the re-inserted 1 stays.
    assert_eq!(fifo.insert(node(4)), added(Some(node(3))));
    assert!(fifo.contains(&node(1)) && fifo.contains(&node(4)));
    assert_eq!((fifo.len(), fifo.evicted()), (2, 1));
}

/// Removes and re-inserts leave stale entries; the queue never holds more
/// than twice the capacity.
#[test]
fn the_queue_stays_bounded_under_churn() {
    let mut fifo = PeerFifo::with_capacity(2);
    for _ in 0..10 {
        fifo.insert(node(1));
        fifo.remove(&node(1));
        assert!(fifo.queued() <= 4, "{}", fifo.queued());
    }
    assert_eq!((fifo.len(), fifo.evicted()), (0, 0));
}

fn added(evicted: Option<NodeId>) -> Insert {
    Insert {
        added: true,
        evicted,
    }
}

fn not_added() -> Insert {
    Insert {
        added: false,
        evicted: None,
    }
}
