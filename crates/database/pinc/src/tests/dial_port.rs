//! A node leaves a UDP flow the network lost by dialing from a second local
//! port, and another peer's link stays on the socket it was on.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use p2p::rt::oneshot;
use p2p::transport::{P2PTransport, PeerAddr, PeerId};
use regolith::sync::SegQueue;

use super::{connect, loopback, run, PincAllowlistConfig, TestNode, IO_TIMEOUT};
use crate::addr::socket_addrs;
use crate::PincTransport;

/// A forwarding socket in front of a node, the network path a dialing node
/// goes through. Once armed it loses the one flow that carries `dead_port`:
/// no datagram leaves the dialer from that local port, and none reaches it.
struct Hop {
    front: SocketAddr,
    armed: Arc<AtomicBool>,
    /// The local ports of the nodes that dialed through the hop, in order.
    dialers: Arc<SegQueue<u16>>,
    task: edge::Task<()>,
}

/// Forward from the returned address to `to`, and answers back to the node
/// that dialed last from a live port.
async fn hop_to(to: SocketAddr, dead_port: u16) -> Hop {
    let armed = Arc::new(AtomicBool::new(false));
    let dialers: Arc<SegQueue<u16>> = Arc::new(SegQueue::new());
    let arm = Arc::clone(&armed);
    let seen = Arc::clone(&dialers);
    let (ready, front) = oneshot::channel();
    let task = edge::testing::edge().spawn_pinned(move || async move {
        let socket = nuclei::Handle::<std::net::UdpSocket>::bind(loopback())
            .await
            .unwrap();
        ready.send(socket.local_addr().unwrap()).unwrap();
        let mut buf = vec![0u8; 2048];
        let mut live: Option<SocketAddr> = None;
        loop {
            let Ok((n, from)) = socket.recv_from(&mut buf).await else {
                return;
            };
            let packet = &buf[..n];
            let armed = arm.load(Ordering::Relaxed);
            if from == to {
                // An answer to a dialer on the dead flow is lost as well.
                if let Some(dialer) = live {
                    if !(armed && dialer.port() == dead_port) {
                        let _ = socket.send_to(packet, dialer).await;
                    }
                }
                continue;
            }
            seen.push(from.port());
            if armed && from.port() == dead_port {
                continue;
            }
            live = Some(from);
            let _ = socket.send_to(packet, to).await;
        }
    });
    Hop {
        front: front.await.unwrap(),
        armed,
        dialers,
        task,
    }
}

impl Hop {
    /// From now on the flow a node dials through on `dead_port` carries
    /// nothing in either direction.
    fn break_flow(&self) {
        self.armed.store(true, Ordering::Relaxed);
    }

    /// The local ports a node dialed from, without a repeat of the port
    /// before.
    fn dialer_ports(&self) -> Vec<u16> {
        let mut ports: Vec<u16> = Vec::new();
        while let Some(port) = self.dialers.pop() {
            if ports.last() != Some(&port) {
                ports.push(port);
            }
        }
        ports
    }

    fn stop(self) {
        self.task.abort();
    }
}

/// Wait, with a bounded backoff, until `transport` no longer holds a link to
/// `peer`.
async fn wait_unlinked(transport: &PincTransport, peer: &PeerId) {
    let deadline = Instant::now() + IO_TIMEOUT;
    let mut pause = Duration::from_millis(10);
    while transport.peer_connection(peer).await.unwrap().is_some() {
        assert!(
            Instant::now() < deadline,
            "the hung-up peer is still linked"
        );
        p2p::rt::time::sleep(pause).await;
        pause = (pause * 2).min(Duration::from_millis(200));
    }
}

#[test]
#[mantra_macros::req_test("defra.net.peers.pinc_dial_port")]
fn a_node_gets_out_of_a_dead_flow_without_moving_a_third_peer() {
    run(async {
        let a = TestNode::spawn().await;
        let c = TestNode::spawn().await;
        let b = TestNode::spawn().await;
        // A third node's link to A uses none of the two flows this test uses.
        connect(&c.transport, &a.transport).await;

        let a_addr = socket_addrs(&a.transport.listen_addresses().await.unwrap())[0];
        let b_listen = socket_addrs(&b.transport.listen_addresses().await.unwrap())[0];
        let hop = hop_to(a_addr, b_listen.port()).await;
        let via_hop = vec![PeerAddr::new(hop.front.to_string())];

        // B reaches A through the hop, from the port it listens on.
        b.transport.dial(&a.id, via_hop.clone()).await.unwrap();
        b.transport
            .poll_until_connected(&a.id, IO_TIMEOUT)
            .await
            .unwrap();
        a.transport
            .poll_until_connected(&b.id, IO_TIMEOUT)
            .await
            .unwrap();

        // The network loses that flow, and B hangs up its side of it, as it
        // does when a link lapses.
        hop.break_flow();
        b.transport.disconnect(&a.id).await.unwrap();
        wait_unlinked(&b.transport, &a.id).await;

        // Two dials from the listening port go unanswered; the next one leaves
        // from the spare port and the link comes back.
        let mut silent = 0;
        let mut back = false;
        for _ in 0..3 {
            match b.transport.dial_explicit(&a.id, via_hop.clone()).await {
                Ok(()) => {
                    back = true;
                    break;
                }
                Err(_) => silent += 1,
            }
        }
        assert!(back, "the link did not come back within three dials");
        assert_eq!(silent, 2, "the socket moved before two silent dials");
        let ports = hop.dialer_ports();
        assert_eq!(
            ports.first().copied(),
            Some(b_listen.port()),
            "the first dial did not leave from the listening port: {ports:?}"
        );
        let last = *ports.last().expect("a dial reached the hop");
        assert_ne!(
            last,
            b_listen.port(),
            "the dial that came back reused the dead flow: {ports:?}"
        );
        assert_eq!(
            ports.iter().filter(|port| **port == last).count(),
            1,
            "more than one dial left from the spare port: {ports:?}"
        );
        b.transport
            .poll_until_connected(&a.id, IO_TIMEOUT)
            .await
            .unwrap();

        // The third node's link to A stayed up through all of it.
        assert!(
            c.transport.peer_connection(&a.id).await.unwrap().is_some(),
            "the flip moved the third node's session"
        );
        assert!(c.transport.connected_peers().await.unwrap().contains(&a.id));

        hop.stop();
        a.shutdown().await;
        b.shutdown().await;
        c.shutdown().await;
    });
}

#[test]
#[mantra_macros::req_test("defra.net.peers.pinc_dial_port")]
fn a_refusal_is_an_answer_and_does_not_move_the_socket() {
    run(async {
        // A refuses B's dials, which is A answering: B keeps its socket.
        let a = TestNode::with_allowlist(PincAllowlistConfig::Explicit(Default::default())).await;
        let b = TestNode::spawn().await;
        let a_addr = socket_addrs(&a.transport.listen_addresses().await.unwrap())[0];
        let b_listen = socket_addrs(&b.transport.listen_addresses().await.unwrap())[0];
        let hop = hop_to(a_addr, b_listen.port()).await;
        let via_hop = vec![PeerAddr::new(hop.front.to_string())];
        for _ in 0..3 {
            let _ = b.transport.dial_explicit(&a.id, via_hop.clone()).await;
            p2p::rt::time::sleep(Duration::from_millis(300)).await;
            assert!(
                !a.transport.connected_peers().await.unwrap().contains(&b.id),
                "A admitted B"
            );
        }
        assert_eq!(
            hop.dialer_ports(),
            vec![b_listen.port()],
            "a refusal moved the dialing socket"
        );
        hop.stop();
        a.shutdown().await;
        b.shutdown().await;
    });
}
