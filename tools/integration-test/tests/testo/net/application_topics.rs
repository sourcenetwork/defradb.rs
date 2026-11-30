//! Embedder application topics over the pinc raw topic layer.

#[cfg(feature = "pinc")]
use std::sync::Arc;
#[cfg(feature = "pinc")]
use std::time::Duration;

#[cfg(feature = "pinc")]
use defra_node::{Node, PeerKeySource, PincConfig};

#[cfg(feature = "pinc")]
const IO_TIMEOUT: Duration = Duration::from_secs(30);

#[cfg(feature = "pinc")]
fn peer_id(address: &str) -> String {
    address
        .split_once('@')
        .map_or(address, |(peer_id, _)| peer_id)
        .to_owned()
}

#[cfg(feature = "pinc")]
async fn node_on(edge: edge::Edge, hub: &str) -> Arc<Node> {
    Arc::new(
        Node::builder()
            .with_edge(edge)
            .with_pinc(PincConfig {
                bind: "127.0.0.1:0".parse().unwrap(),
                peer_key: PeerKeySource::Store,
                max_connections: 16,
                hubs: vec![hub.to_owned()],
                ..Default::default()
            })
            .build()
            .await
            .expect("build pinc node"),
    )
}

#[test]
#[cfg(feature = "pinc")]
#[serial_test::serial]
#[mantra_macros::req_test("defra.node.p2p_application_topics")]
fn application_topics_publish_subscribe_attribute_and_bound_payloads() {
    let edge = edge::testing::edge();
    let hub_edge = edge.clone();
    let (hub, hub_task) = workers::block_on(hub_edge.clone().spawn(async move {
        defra_node::spawn_pinc_hub([0x73; 32], "127.0.0.1:0".parse().unwrap(), hub_edge).await
    }))
    .expect("wait for hub")
    .expect("spawn hub")
    .expect("bind hub");

    workers::block_on(async {
        let a = node_on(edge.clone(), &hub).await;
        let b = node_on(edge.clone(), &hub).await;
        let a_addresses = a.peer_info().await.expect("a peer info");
        let b_addresses = b.peer_info().await.expect("b peer info");
        let a_peer_id = peer_id(&a_addresses[0]);
        let b_peer_id = peer_id(&b_addresses[0]);

        let mut messages = a
            .subscribe_p2p_topic("station/up")
            .await
            .expect("subscribe to application topic");
        b.connect(&a_addresses).await.expect("connect pinc peers");

        assert_eq!(a.max_p2p_topic_payload(), 64 * 1024);
        let too_large = b
            .publish_p2p_topic("station/up", vec![7; a.max_p2p_topic_payload() + 1])
            .await
            .expect_err("oversized topic payload");
        assert_eq!(
            too_large.to_string(),
            "invalid request: application topic payload is 65537 bytes, over the 65536 byte limit"
        );
        let invalid_topic = match a.subscribe_p2p_topic("station//up").await {
            Ok(_) => panic!("invalid application topic was accepted"),
            Err(error) => error,
        };
        assert_eq!(
            invalid_topic.to_string(),
            "invalid request: application topic name must be non-empty and must not start, end, or repeat '/'"
        );

        b.publish_p2p_topic("station/up", b"here".to_vec())
            .await
            .expect("publish application topic");
        let message = workers::timeout(IO_TIMEOUT, messages.recv())
            .await
            .expect("application topic message arrives")
            .expect("application topic subscription stays open");
        assert_eq!(message.topic, "station/up");
        assert_eq!(message.publisher, b_peer_id);
        assert_ne!(message.publisher, a_peer_id);
        assert_eq!(message.payload, b"here");

        a.shutdown().await.expect("shutdown a");
        b.shutdown().await.expect("shutdown b");
    })
    .expect("test worker");

    drop(hub_task);
}
