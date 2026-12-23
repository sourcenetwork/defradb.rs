//! `Node::shutdown` closes the event bus, so a subscription an embedder still
//! holds ends instead of waiting for an update that cannot come.

use std::time::Duration;

use events::EventName;

use crate::{Node, NodeConfig};

#[test]
#[mantra_macros::req_test("defra.events.subscription.shutdown")]
fn shutdown_ends_a_subscription_the_embedder_still_holds() {
    edge::testing::edge()
        .block_on(async {
            let node = Node::builder()
                .with_config(NodeConfig {
                    edge: Some(edge::testing::edge()),
                    development: true,
                    ..Default::default()
                })
                .build()
                .await
                .unwrap();
            let mut subscription = node.subscribe(&[EventName::Update]);
            node.shutdown().await.unwrap();
            let ended = edge::testing::edge()
                .timeout(Duration::from_secs(10), subscription.recv())
                .await
                .expect("the subscription ends once the node is shut down");
            assert!(ended.is_none());
        })
        .unwrap();
}
