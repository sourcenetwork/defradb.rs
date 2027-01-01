//! A hub serving plain TCP carriers (`HubConfig::tcp`), and a node whose only
//! route to it is one (`defra.cli.hub.tcp`): the listener hands pinc the bare
//! stream, so the node's dial is a TCP connect alone, and its topics and peer
//! fetches run over it as over a WebSocket carrier.

use std::net::SocketAddr;

use super::{loopback, run, TestNode, IO_TIMEOUT};
use crate::{spawn_hub, HubConfig, PincAllowlistConfig, PincEndpointConfig};
use p2p::topics::DefraTopic;
use p2p::transport::P2PTransport;

/// An open hub with one TCP listener on loopback, relaying: its UDP ticket
/// and its carrier ticket.
async fn tcp_hub() -> (String, String) {
    let mut config = HubConfig::new(super::seeds(), loopback());
    config.members = PincAllowlistConfig::AcceptAll;
    config.tcp = vec![loopback()];
    let (udp, carriers, task) = spawn_hub(config, edge::testing::edge()).await.unwrap();
    std::mem::forget(task);
    let [carrier] = carriers.as_slice() else {
        panic!("a `--tcp` hub prints one carrier ticket, got {carriers:?}");
    };
    assert!(
        carrier.contains("@tcp://"),
        "the carrier ticket names `tcp://`: {carrier}"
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

#[test]
fn a_tcp_carrier_ticket_names_a_listener_that_takes_a_tcp_carrier() {
    run(async {
        let (_, carrier) = tcp_hub().await;
        let (_, rest) = carrier.split_once("@tcp://").expect("a `tcp://` ticket");
        let tcp: SocketAddr = rest.parse().expect("the ticket names an address");
        // The listener answers: pinc frames a TCP carrier from the first byte,
        // so a connect that completes is all the ticket promises, and the
        // wrong port (the hub's UDP one, say) fails here.
        nuclei::net::TcpStream::connect(tcp)
            .await
            .expect("the ticket dials a listener that takes a carrier");
    });
}

#[test]
fn a_node_naming_only_a_tcp_ticket_joins_through_it() {
    run(async {
        let (_, carrier) = tcp_hub().await;
        let node = node_on(&[carrier]).await;
        assert!(
            node.transport
                .subscribe(DefraTopic::collection("c1"))
                .await
                .unwrap(),
            "the node's only route to its hub is the TCP carrier, and its join went through it"
        );
        node.shutdown().await;
    });
}

#[test]
fn members_of_a_tcp_only_hub_reach_each_other_by_id() {
    run(async {
        let (_, carrier) = tcp_hub().await;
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
fn a_dead_tcp_ticket_never_joins() {
    run(async {
        let (_, carrier) = tcp_hub().await;
        let (id, _) = carrier.split_once('@').expect("a ticket names its hub");
        let dead = format!("{id}@tcp://127.0.0.1:1");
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
