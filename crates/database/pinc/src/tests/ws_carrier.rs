//! A hub serving WebSocket carriers (`HubConfig::ws`), and a node whose only
//! route to it is one: the node names the hub by its carrier ticket alone, so
//! its `pinc::Relay` has no UDP address at all — no hub session over UDP, no
//! tunnel, no hole punch. It still joins its topics, and reaches a peer by
//! peer id, over the carrier.

use std::net::SocketAddr;

use super::{loopback, run, TestNode, IO_TIMEOUT};
use crate::carrier_stream::HANDSHAKE_TIMEOUT;
use crate::{spawn_hub, HubConfig, PincAllowlistConfig, PincEndpointConfig};
use futures::io::{AsyncReadExt, AsyncWriteExt};
use p2p::topics::DefraTopic;
use p2p::transport::P2PTransport;

/// A hub with one WebSocket listener on loopback, open, relaying: its UDP
/// ticket and its carrier ticket.
async fn ws_hub() -> (String, String) {
    let mut config = HubConfig::new(super::seeds(), loopback());
    config.members = PincAllowlistConfig::AcceptAll;
    config.ws = vec![loopback()];
    let (udp, carriers, task) = spawn_hub(config, edge::testing::edge()).await.unwrap();
    std::mem::forget(task);
    let [carrier] = carriers.as_slice() else {
        panic!("a `--ws` hub prints one carrier ticket, got {carriers:?}");
    };
    assert!(
        carrier.contains("@ws://"),
        "the carrier ticket names `ws://`: {carrier}"
    );
    (udp, carrier.clone())
}

/// A node naming `hubs`.
async fn node_on(hubs: &[String]) -> TestNode {
    let mut config = PincEndpointConfig::new(super::seeds(), loopback());
    config.hubs = hubs.to_vec();
    config.max_connections = 8;
    TestNode::with_config(config).await
}

/// The ticket names an address the hub answers a WebSocket upgrade on, so
/// the wrong port (its UDP one, say) fails here rather than in a node.
#[test]
fn a_carrier_ticket_names_a_listener_that_answers_a_websocket_upgrade() {
    run(async {
        let (_, carrier) = ws_hub().await;
        let (_, rest) = carrier.split_once("@ws://").expect("a `ws://` ticket");
        let ws: SocketAddr = rest.parse().expect("the ticket names an address");
        let mut socket = nuclei::net::TcpStream::connect(ws)
            .await
            .expect("the ticket dials");
        let request = format!(
            "GET / HTTP/1.1\r\nHost: {ws}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        socket
            .write_all(request.as_bytes())
            .await
            .expect("the request goes out");
        let mut head = [0u8; 64];
        let read = nuclei::time::timeout(HANDSHAKE_TIMEOUT, socket.read(&mut head))
            .await
            .expect("the upgrade is answered in time")
            .expect("the listener answers");
        assert!(
            head.get(..read)
                .is_some_and(|head| head.starts_with(b"HTTP/1.1 101")),
            "the listener answers a WebSocket upgrade, not bytes: {:?}",
            String::from_utf8_lossy(head.get(..read).unwrap_or_default())
        );
    });
}

#[test]
fn a_node_naming_only_a_carrier_ticket_joins_through_it() {
    run(async {
        let (_, carrier) = ws_hub().await;
        let node = node_on(&[carrier]).await;
        assert!(
            node.transport
                .subscribe(DefraTopic::collection("c1"))
                .await
                .unwrap(),
            "the node's only route to its hub is the carrier, and its join went through it"
        );
        node.shutdown().await;
    });
}

#[test]
fn members_of_a_carrier_only_hub_reach_each_other_by_id() {
    run(async {
        let (_, carrier) = ws_hub().await;
        let a = node_on(std::slice::from_ref(&carrier)).await;
        let b = node_on(&[carrier]).await;
        let topic = DefraTopic::collection("c1");
        assert!(a.transport.subscribe(topic.clone()).await.unwrap());
        assert!(b.transport.subscribe(topic).await.unwrap());
        b.transport.dial(&a.id, Vec::new()).await.unwrap();
        b.transport
            .poll_until_connected(&a.id, IO_TIMEOUT)
            .await
            .unwrap();
        a.shutdown().await;
        b.shutdown().await;
    });
}

/// The negative control: the same node shape, its carrier address one
/// nothing listens on. The join never happens, so it was the carrier that
/// carried it.
#[test]
fn a_dead_carrier_ticket_never_joins() {
    run(async {
        let (_, carrier) = ws_hub().await;
        let (id, _) = carrier.split_once('@').expect("a ticket names its hub");
        let dead = format!("{id}@ws://127.0.0.1:1");
        let node = node_on(&[dead]).await;
        let refused = node
            .transport
            .subscribe(DefraTopic::collection("c1"))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            refused.contains("no pinc hub confirmed the join of c1"),
            "{refused}"
        );
        node.shutdown().await;
    });
}
