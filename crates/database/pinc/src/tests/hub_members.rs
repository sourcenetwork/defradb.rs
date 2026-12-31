//! A closed hub admits only its members: a member's join is confirmed, and
//! a node it does not list learns that the hub refused it.

use super::{loopback, run, seeds, TestNode};
use crate::{spawn_hub, HubConfig, PeerSeeds, PincAllowlistConfig, PincEndpointConfig};
use p2p::topics::DefraTopic;
use p2p::transport::P2PTransport;

/// The endpoint's peer id derived from its persisted seeds.
fn peer_id(seeds: &PeerSeeds) -> String {
    crate::identity::PincIdentity::from_seeds(seeds)
        .unwrap()
        .peer_id()
        .to_string()
}

/// A node with `seeds` naming only `hub`.
async fn node_on(hub: &str, seeds: PeerSeeds) -> TestNode {
    let mut config = PincEndpointConfig::new(seeds, loopback());
    config.hubs = vec![hub.to_owned()];
    config.max_connections = 8;
    TestNode::with_config(config).await
}

#[test]
fn a_closed_hub_confirms_its_members_join_and_a_node_it_refuses_hears_why_its_join_failed() {
    run(async {
        let (member_seed, stranger_seed) = (seeds(), seeds());
        let mut config = HubConfig::new(seeds(), loopback());
        config.members =
            PincAllowlistConfig::Explicit([peer_id(&member_seed)].into_iter().collect());
        let (hub, _, task) = spawn_hub(config, edge::testing::edge()).await.unwrap();
        let member = node_on(&hub, member_seed).await;
        let stranger = node_on(&hub, stranger_seed.clone()).await;
        let topic = DefraTopic::collection("c1");
        assert!(member.transport.subscribe(topic.clone()).await.unwrap());
        let refused = stranger
            .transport
            .subscribe(topic)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            refused.contains(&format!(
                "no pinc hub confirmed the join of c1 within 12s: the hubs may be unreachable, \
                 or a closed hub may not list this node (peer id {}); if so, ask its operator \
                 to list it with --member, or run the hub with --open",
                peer_id(&stranger_seed)
            )),
            "{refused}"
        );
        member.shutdown().await;
        stranger.shutdown().await;
        drop(task);
    });
}

#[test]
#[mantra_macros::req_test("defra.cli.hub.relay")]
fn a_stopped_relay_releases_its_listen_address() {
    run(async {
        let edge = edge::testing::edge();
        let scope = edge.scope();
        let mut config = HubConfig::new(seeds(), loopback());
        config.relay = true;
        let member_seed = seeds();
        config.members =
            PincAllowlistConfig::Explicit([peer_id(&member_seed)].into_iter().collect());
        let (ticket, _, task) = spawn_hub(config, scope.edge().clone()).await.unwrap();
        let (_, address) = ticket.split_once('@').unwrap();
        let member = node_on(&ticket, member_seed).await;
        assert!(member
            .transport
            .subscribe(DefraTopic::collection("c1"))
            .await
            .unwrap());
        scope.close();
        p2p::rt::time::timeout(std::time::Duration::from_secs(10), task)
            .await
            .expect("relay stopped with a connected member")
            .unwrap();
        let _replacement = std::net::UdpSocket::bind(address).unwrap();
        member.shutdown().await;
    });
}
