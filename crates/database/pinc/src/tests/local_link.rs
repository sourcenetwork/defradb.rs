//! Two endpoints that reach each other only over a local link: the link
//! proves each side's node, carries pinc, and its end is reported.

use super::{loopback, next_two_stream_request, run, signed_request, TestNode, IO_TIMEOUT};
use crate::{MemoryRadio, PincEndpointConfig, PincTransport};
use p2p::message::PushLogReply;
use p2p::signing::sign_with_transport;
use p2p::transport::{P2PTransport, PeerId, TransportEvent};

async fn linked_pair() -> (std::sync::Arc<MemoryRadio>, TestNode, TestNode) {
    let radio = MemoryRadio::new();
    let mut nodes = Vec::new();
    for _ in 0..2 {
        let (_, links) = radio.join().unwrap();
        let mut config = PincEndpointConfig::new(super::seeds(), loopback());
        config.max_connections = 8;
        config.links = Some(links);
        nodes.push(TestNode::with_config(config).await);
    }
    let b = nodes.pop().unwrap();
    let a = nodes.pop().unwrap();
    radio.sees(0, 1, b.id.as_str());
    radio.sees(1, 0, a.id.as_str());
    (radio, a, b)
}

async fn link_up(node: &mut TestNode) -> PeerId {
    node.next(|event| match event {
        TransportEvent::PeerLinkUp(peer) => Some(peer),
        _ => None,
    })
    .await
}

async fn link_down(node: &mut TestNode) -> PeerId {
    node.next(|event| match event {
        TransportEvent::PeerLinkDown(peer) => Some(peer),
        _ => None,
    })
    .await
}

/// `a` pushes to `b`, and `b`'s ack comes back.
async fn push_over_link(a: &PincTransport, b: &mut TestNode, label: &str) {
    let request = signed_request(a, label);
    let transport = a.clone();
    let target = b.id.clone();
    let send =
        p2p::rt::spawn(async move { transport.send_two_stream_request(&target, request).await });
    let (peer, request, token) = next_two_stream_request(b).await;
    assert_eq!(&peer, a.local_peer_id());
    let mut reply = PushLogReply::success(&request.message_id);
    sign_with_transport(&b.transport, &mut reply).unwrap();
    b.transport
        .send_pushlog_response(token, reply)
        .await
        .unwrap();
    let reply = p2p::rt::time::timeout(IO_TIMEOUT, send)
        .await
        .expect("the ack arrives over the link")
        .unwrap();
    assert!(reply.err_message.is_none());
}

#[test]
fn nodes_in_range_prove_each_other_and_talk_over_the_link() {
    run(async {
        let (_radio, mut a, mut b) = linked_pair().await;
        assert_eq!(link_up(&mut a).await, b.id);
        assert_eq!(link_up(&mut b).await, a.id);
        a.transport
            .poll_until_connected(&b.id, IO_TIMEOUT)
            .await
            .unwrap();
        b.transport
            .poll_until_connected(&a.id, IO_TIMEOUT)
            .await
            .unwrap();

        let info = a.transport.peer_connection(&b.id).await.unwrap().unwrap();
        assert_eq!(info.path, "link");
        assert_eq!(info.remote_address, None);

        push_over_link(&a.transport, &mut b, "over-link").await;

        a.shutdown().await;
        b.shutdown().await;
    });
}

#[test]
fn a_link_cut_by_the_radio_is_reported_down_and_the_next_link_carries_on() {
    run(async {
        let (radio, mut a, mut b) = linked_pair().await;
        link_up(&mut a).await;
        link_up(&mut b).await;
        a.transport
            .poll_until_connected(&b.id, IO_TIMEOUT)
            .await
            .unwrap();
        push_over_link(&a.transport, &mut b, "before-cut").await;
        radio.cut(0, 1);
        assert_eq!(link_down(&mut a).await, b.id);
        assert_eq!(link_down(&mut b).await, a.id);
        // Still in range, the radio links them again, and the pinc
        // connection goes on over the new link.
        assert_eq!(link_up(&mut a).await, b.id);
        assert_eq!(link_up(&mut b).await, a.id);
        push_over_link(&a.transport, &mut b, "after-cut").await;
        a.shutdown().await;
        b.shutdown().await;
    });
}

#[test]
fn a_link_closed_before_the_node_takes_it_is_dropped_and_asked_for_again() {
    run(async {
        let radio = MemoryRadio::new();
        let mut nodes = Vec::new();
        for _ in 0..2 {
            let (_, links) = radio.join().unwrap();
            let mut config = PincEndpointConfig::new(super::seeds(), loopback());
            config.max_connections = 8;
            config.links = Some(links);
            nodes.push(TestNode::with_config(config).await);
        }
        let mut b = nodes.pop().unwrap();
        let mut a = nodes.pop().unwrap();
        // The first link `a` opens closes as it is reported, so `a`'s node
        // may hear of the close before it takes the link. Only `a` sees `b`:
        // no link from `b` can stand in for the one `a` must ask for again.
        radio.cut_next_open(0);
        radio.sees(0, 1, b.id.as_str());
        assert_eq!(link_up(&mut a).await, b.id);
        assert_eq!(link_up(&mut b).await, a.id);
        assert_eq!(radio.asked(0, 1), 2, "the cut link is asked for once again");
        push_over_link(&a.transport, &mut b, "after-early-close").await;
        a.shutdown().await;
        b.shutdown().await;
    });
}

#[test]
fn a_handshake_message_the_host_refuses_closes_the_link_and_the_next_one_proves() {
    run(async {
        let radio = MemoryRadio::new();
        let mut nodes = Vec::new();
        for _ in 0..2 {
            let (_, links) = radio.join().unwrap();
            let mut config = PincEndpointConfig::new(super::seeds(), loopback());
            config.max_connections = 8;
            config.links = Some(links);
            nodes.push(TestNode::with_config(config).await);
        }
        let mut b = nodes.pop().unwrap();
        let mut a = nodes.pop().unwrap();
        // Only a sees b, so only a opens a link. a's host takes its hello
        // and refuses its proof, as a full radio queue does. Nothing sends a
        // proof again, and b proves nothing before a's proof checks: left
        // open, the link would wait forever. It closes instead, and the link
        // a opens after it proves.
        radio.refuse_nth_send(0, 2);
        radio.sees(0, 1, b.id.as_str());
        assert_eq!(link_up(&mut a).await, b.id);
        assert_eq!(link_up(&mut b).await, a.id);
        a.transport
            .poll_until_connected(&b.id, IO_TIMEOUT)
            .await
            .unwrap();
        push_over_link(&a.transport, &mut b, "after-refusal").await;
        a.shutdown().await;
        b.shutdown().await;
    });
}

#[test]
fn a_node_with_no_room_for_links_is_refused_at_start() {
    run(async {
        let (_, mut links) = MemoryRadio::new().join().unwrap();
        links.max_links = 0;
        let mut config = PincEndpointConfig::new(super::seeds(), loopback());
        config.links = Some(links);
        let started = crate::spawn_endpoint(config, edge::testing::edge()).await;
        let Err(error) = started else {
            panic!("an endpoint with room for no links started");
        };
        assert_eq!(
            error.to_string(),
            "invalid configuration: max_links must be 1 to 16, got 0"
        );
    });
}

#[test]
fn a_device_that_sends_a_node_its_own_hello_back_never_links_and_is_shut() {
    run(async {
        let radio = MemoryRadio::new();
        let mut nodes = Vec::new();
        for _ in 0..2 {
            let (_, links) = radio.join().unwrap();
            let mut config = PincEndpointConfig::new(super::seeds(), loopback());
            config.max_connections = 8;
            config.links = Some(links);
            nodes.push(TestNode::with_config(config).await);
        }
        let b = nodes.pop().unwrap();
        let mut a = nodes.pop().unwrap();
        // a's own radio place advertises b: the link a opens to it is looped
        // back to a, so each end receives a's own hello.
        radio.sees(0, 0, b.id.as_str());

        let quiet = std::time::Instant::now() + std::time::Duration::from_millis(500);
        while let Some(left) = quiet.checked_duration_since(std::time::Instant::now()) {
            let Ok(event) = p2p::rt::time::timeout(left, a.events.recv()).await else {
                break;
            };
            if let Some(TransportEvent::PeerLinkUp(peer)) = event {
                panic!("a reflected hello linked {peer}");
            }
        }
        assert!(
            radio.links_between(0, 0).is_empty(),
            "the looped link is closed"
        );
        assert_eq!(
            radio.asked(0, 0),
            1,
            "the reflecting device is shut, so it is never asked for again"
        );
        // Shut only until it is lost: back in range, it is asked for once
        // more, and shut again.
        radio.loses(0, 0);
        radio.sees(0, 0, b.id.as_str());
        let again = std::time::Instant::now() + IO_TIMEOUT;
        while radio.asked(0, 0) < 2 {
            assert!(
                std::time::Instant::now() < again,
                "a device back in range is asked for again"
            );
            p2p::rt::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        p2p::rt::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(radio.asked(0, 0), 2, "and is shut again");
        a.shutdown().await;
        b.shutdown().await;
    });
}
