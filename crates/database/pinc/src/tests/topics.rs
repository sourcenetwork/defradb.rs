//! Topic pubsub over pinc hubs or direct sessions: JOINED and LEFT, head
//! hints, raw topics, the message size limit, and a node on no mesh.

use std::rc::Rc;

use bytes::Bytes;

use super::{connect, hub_with, loopback, run, seed, seeds, TestNode, IO_TIMEOUT};
use crate::addr::{node_id, node_to_peer_id, socket_addrs};
use crate::endpoint::NucleiIo;
use crate::serve::RESET_BUSY;
use crate::services::{self, ALPN_MUX};
use crate::topics::DirectTopicMessage;
use crate::{PeerSeeds, PincEndpointConfig};
use p2p::message::PushLogBroadcast;
use p2p::rt::{mpsc, oneshot};
use p2p::topics::DefraTopic;
use p2p::transport::{P2PTransport, PeerId, TransportEvent};

async fn hub() -> String {
    hub_with(false).await
}

async fn node_on(hub: &str) -> TestNode {
    node_as(hub, seeds()).await
}

async fn node_as(hub: &str, identity: PeerSeeds) -> TestNode {
    let mut config = PincEndpointConfig::new(identity, loopback());
    config.max_connections = 8;
    config.hubs = vec![hub.to_owned()];
    TestNode::with_config(config).await
}

async fn hubless_node(identity: PeerSeeds) -> TestNode {
    let mut config = PincEndpointConfig::new(identity, loopback());
    config.max_connections = 8;
    TestNode::with_config(config).await
}

/// A hubless node that retries a receiver's busy refusal after a pause too
/// short to wait on, and whose outbound topic budget one publish fills.
async fn quick_retry_node() -> TestNode {
    let mut config = PincEndpointConfig::new(seeds(), loopback());
    config.max_connections = 8;
    config.direct_send_retry_base = std::time::Duration::from_millis(10);
    config.outbound_topic_bytes = 1;
    TestNode::with_config(config).await
}

/// Wait until `node` has counted `count` publishes failed after their caller
/// was answered.
async fn failures_counted(transport: &crate::PincTransport, count: u64) {
    p2p::rt::time::timeout(IO_TIMEOUT, async {
        while transport.publish_stats().failed_after_reply < count {
            p2p::rt::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the failed direct publish was never counted");
}

/// Publish on `topic` once the outbound budget has room for it. While a peer is
/// connected and one publish fills the budget, that is once the publish before
/// it has ended, its failure counted if it had one: the endpoint's one thread
/// counts it before it takes the next publish.
async fn publish_once_room_is_back(transport: &crate::PincTransport, topic: &str) {
    p2p::rt::time::timeout(IO_TIMEOUT, async {
        while transport
            .publish(DefraTopic::document(topic), broadcast(vec![9]))
            .await
            .is_err()
        {
            p2p::rt::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the room of the finished send was never given back");
}

async fn joined(node: &mut TestNode, topic: &str) -> PeerId {
    node.next(|event| match event {
        TransportEvent::PeerSubscribed { peer_id, topic: on } if on == topic => Some(peer_id),
        _ => None,
    })
    .await
}

async fn head_hint(node: &mut TestNode) -> (PeerId, String, PushLogBroadcast) {
    node.next(|event| match event {
        TransportEvent::GossipMessage {
            propagation_source,
            topic,
            message,
            ..
        } => Some((propagation_source, topic, message)),
        _ => None,
    })
    .await
}

/// Whether `node` takes a head hint within a short wait.
async fn heard(node: &mut TestNode) -> bool {
    p2p::rt::time::timeout(std::time::Duration::from_millis(50), async {
        loop {
            if let Some(TransportEvent::GossipMessage { .. }) = node.events.recv().await {
                break;
            }
        }
    })
    .await
    .is_ok()
}

#[derive(Clone, Copy)]
enum GossipAction {
    ResetBusy,
    Finish,
    Hold,
}

/// A bare pinc peer that dials `node` and handles each direct gossip stream
/// as `actions` says, reporting the attempt count on `seen`. A `Hold` stream
/// is held until `hold` fires.
async fn gossip_peer(
    node: &crate::PincTransport,
    actions: Vec<GossipAction>,
    hold: oneshot::Receiver<()>,
) -> (PeerId, edge::Task<()>, mpsc::Receiver<u32>) {
    let mut hold = Some(hold);
    let addrs = socket_addrs(&node.listen_addresses().await.unwrap());
    let target = node_id(node.local_peer_id()).unwrap();
    let peer_seed = seed();
    let (peer_tx, peer_rx) = oneshot::channel();
    let (seen_tx, seen_rx) = mpsc::channel(8);
    let task = edge::testing::edge().spawn_pinned(move || async move {
        let socket = nuclei::Handle::<std::net::UdpSocket>::bind(loopback())
            .await
            .unwrap();
        let local = socket.local_addr().unwrap();
        let ep = pinc::Pinc::builder()
            .seed(&peer_seed)
            .unwrap()
            .alpn(ALPN_MUX)
            .local_addr(local)
            .limits(pinc::Limits {
                connections: 2,
                ..pinc::Limits::default()
            })
            .build_io(NucleiIo {
                socket: Rc::new(socket),
            })
            .unwrap();
        let runner = ep.clone();
        let _run = nuclei::spawn_local(async move {
            let _ = runner.run().await;
        });
        let mut to = pinc::NodeAddr::new(target);
        to.direct = addrs;
        let connection = ep.connect(to, ALPN_MUX).await.unwrap();
        let _ = peer_tx.send(node_to_peer_id(&ep.id()));
        let mut attempt = 0;
        for action in actions {
            let (mut send, mut recv) = loop {
                let (tag, send, recv) = connection.accept_bi_tagged().await.unwrap();
                if tag == services::STREAM_GOSSIP {
                    break (send, recv);
                }
            };
            let len = crate::wire::read_length(&mut recv).await.unwrap();
            let mut body = vec![0; len];
            recv.read_exact(&mut body).await.unwrap();
            attempt += 1;
            let _ = seen_tx.try_send(attempt);
            match action {
                GossipAction::ResetBusy => send.reset(RESET_BUSY).await,
                GossipAction::Finish => {
                    let _ = send.finish().await;
                }
                GossipAction::Hold => {
                    if let Some(mut hold) = hold.take() {
                        let _ = (&mut hold).await;
                    }
                    let _ = send.finish().await;
                }
            }
        }
        ep.close().await;
    });
    let peer = peer_rx.await.unwrap();
    node.poll_until_connected(&peer, IO_TIMEOUT).await.unwrap();
    (peer, task, seen_rx)
}

fn broadcast(block: Vec<u8>) -> PushLogBroadcast {
    PushLogBroadcast::new(
        "doc-1".to_owned(),
        Bytes::from(vec![1, 2, 3]),
        "collection1".to_owned(),
        "creator1".to_owned(),
        Bytes::from(block),
    )
}

#[test]
fn a_hubless_topic_name_over_the_limit_is_refused() {
    run(async {
        let node = hubless_node(seeds()).await;
        let error = node
            .transport
            .publish_raw("t".repeat(services::MAX_TOPIC_NAME + 1), b"x".to_vec())
            .await
            .unwrap_err();
        let expected = format!(
            "topic name is longer than {} bytes",
            services::MAX_TOPIC_NAME
        );
        assert!(
            matches!(error, p2p::Error::TopicPublish(ref message) if message == &expected),
            "{error:?}"
        );
        node.shutdown().await;
    });
}

#[test]
fn a_full_topic_payload_and_topic_fit_the_direct_envelope() {
    let topics = [
        (String::new(), vec![0x60]),
        ("t".repeat(23), vec![0x77]),
        ("t".repeat(24), vec![0x78, 24]),
        ("t".repeat(services::MAX_TOPIC_NAME), vec![0x78, 255]),
        (format!("{}t", "\u{e9}".repeat(127)), vec![0x78, 255]),
    ];
    let payloads = [
        (0, vec![0x40]),
        (23, vec![0x57]),
        (24, vec![0x58, 24]),
        (255, vec![0x58, 255]),
        (256, vec![0x59, 1, 0]),
        (65535, vec![0x59, 255, 255]),
        (crate::endpoint::MAX_TOPIC_MESSAGE, vec![0x5a, 0, 1, 0, 0]),
    ];
    for (topic, topic_header) in topics {
        for (size, payload_header) in &payloads {
            let payload = vec![7; *size];
            let body = crate::wire::encode(&DirectTopicMessage {
                topic: topic.clone(),
                payload: payload.clone(),
            })
            .unwrap();
            let mut expected = vec![0xa2, 0x65];
            expected.extend_from_slice(b"topic");
            expected.extend_from_slice(&topic_header);
            expected.extend_from_slice(topic.as_bytes());
            expected.push(0x67);
            expected.extend_from_slice(b"payload");
            expected.extend_from_slice(payload_header);
            expected.extend_from_slice(&payload);
            assert_eq!(body, expected);
            assert_eq!(
                body.len(),
                15 + topic_header.len() + topic.len() + payload_header.len() + size
            );
            assert!(body.len() <= services::MAX_DIRECT_TOPIC_MESSAGE);
            let decoded: DirectTopicMessage = crate::wire::decode(&body).unwrap();
            assert_eq!(decoded.topic, topic);
            assert_eq!(decoded.payload, payload);
        }
    }
}

#[test]
fn connected_subscribers_see_each_other_join_and_leave() {
    run(async {
        let hub = hub().await;
        let mut a = node_on(&hub).await;
        let mut b = node_on(&hub).await;
        let topic = DefraTopic::collection("c1");
        assert!(a.transport.subscribe(topic.clone()).await.unwrap());
        assert!(b.transport.subscribe(topic.clone()).await.unwrap());
        connect(&a.transport, &b.transport).await;
        assert_eq!(joined(&mut a, &topic.to_string()).await, b.id);
        assert_eq!(joined(&mut b, &topic.to_string()).await, a.id);
        assert_eq!(
            a.transport.topic_peers(topic.clone()).await.unwrap(),
            vec![b.id.clone()]
        );
        assert!(b.transport.unsubscribe(topic.clone()).await.unwrap());
        let left = a
            .next(|event| match event {
                TransportEvent::PeerUnsubscribed { peer_id, .. } => Some(peer_id),
                _ => None,
            })
            .await;
        assert_eq!(left, b.id);
        a.shutdown().await;
        b.shutdown().await;
    });
}

#[test]
fn a_direct_connection_carries_a_head_hint_without_a_hub() {
    run(async {
        let a = hubless_node(seeds()).await;
        let mut b = hubless_node(seeds()).await;
        let topic = DefraTopic::document("doc-1");
        a.transport.subscribe(topic.clone()).await.unwrap();
        b.transport.subscribe(topic.clone()).await.unwrap();
        connect(&a.transport, &b.transport).await;
        assert_eq!(
            a.transport.topic_peers(topic.clone()).await.unwrap(),
            vec![b.id.clone()]
        );

        a.transport
            .publish(topic.clone(), broadcast(vec![7]))
            .await
            .unwrap();

        let (source, on, message) = head_hint(&mut b).await;
        assert_eq!(source, a.id);
        assert_eq!(on, topic.to_string());
        assert_eq!(message.block.as_ref(), &[7]);
        a.shutdown().await;
        b.shutdown().await;
    });
}

#[test]
fn a_direct_connection_carries_raw_kms_messages_without_a_hub() {
    run(async {
        let mut a = hubless_node(seeds()).await;
        let mut b = hubless_node(seeds()).await;
        let answers = format!("encryption/{}/_response", a.id);
        b.transport.subscribe(DefraTopic::Encryption).await.unwrap();
        b.transport
            .register_pubsub_rpc_topic("encryption".to_owned())
            .await
            .unwrap();
        a.transport.subscribe_raw(answers.clone()).await.unwrap();
        connect(&a.transport, &b.transport).await;

        a.transport
            .publish_raw("encryption".to_owned(), b"doc-1?".to_vec())
            .await
            .unwrap();
        let request = b
            .next(|event| match event {
                TransportEvent::GossipRawMessage { topic, data, .. } if topic == "encryption" => {
                    Some(data)
                }
                _ => None,
            })
            .await;
        assert_eq!(request, b"doc-1?");

        b.transport
            .publish_raw(answers.clone(), b"key".to_vec())
            .await
            .unwrap();
        let response = a
            .next(|event| match event {
                TransportEvent::GossipRawMessage { topic, data, .. } if topic == answers => {
                    Some(data)
                }
                _ => None,
            })
            .await;
        assert_eq!(response, b"key");
        a.shutdown().await;
        b.shutdown().await;
    });
}

/// A receiver that refuses a direct topic stream with RESET_BUSY is retried
/// with a fresh stream, so the hint is not lost on a transient refusal.
#[test]
fn a_hubless_publish_retries_a_receiver_busy_refusal() {
    run(async {
        let a = quick_retry_node().await;
        let (hold_tx, hold_rx) = oneshot::channel();
        let (_peer, bare, mut seen) = gossip_peer(
            &a.transport,
            vec![
                GossipAction::ResetBusy,
                GossipAction::Finish,
                GossipAction::Hold,
            ],
            hold_rx,
        )
        .await;
        a.transport
            .publish(DefraTopic::document("doc-1"), broadcast(vec![7]))
            .await
            .unwrap();
        assert_eq!(
            p2p::rt::time::timeout(IO_TIMEOUT, seen.recv())
                .await
                .expect("the first direct send never came")
                .unwrap(),
            1
        );
        assert_eq!(
            p2p::rt::time::timeout(IO_TIMEOUT, seen.recv())
                .await
                .expect("the refused direct send was not retried")
                .unwrap(),
            2
        );
        // The receiver is held open until the counts are read: one that closes
        // right after it takes the message can cut its confirmation off, which
        // counts as a failed send.
        publish_once_room_is_back(&a.transport, "doc-2").await;
        let stats = a.transport.publish_stats();
        assert_eq!(stats.failed_after_reply, 0);
        assert_eq!(stats.busy_retried, 1);
        assert_eq!(
            p2p::rt::time::timeout(IO_TIMEOUT, seen.recv())
                .await
                .expect("the publish after the retried one never came")
                .unwrap(),
            3
        );
        let _ = hold_tx.send(());
        bare.await.unwrap();
        a.shutdown().await;
    });
}

/// A receiver that keeps refusing busy is retried a fixed number of times,
/// then the publish counts as failed after its caller was answered.
#[test]
fn a_hubless_publish_a_receiver_keeps_refusing_busy_counts_as_failed() {
    run(async {
        let a = quick_retry_node().await;
        let (_hold_tx, hold_rx) = oneshot::channel();
        // The receiver waits for a fourth stream that never comes: one that
        // closes right after the third refusal can cut that refusal off.
        let (_peer, bare, mut seen) = gossip_peer(
            &a.transport,
            vec![
                GossipAction::ResetBusy,
                GossipAction::ResetBusy,
                GossipAction::ResetBusy,
                GossipAction::Finish,
            ],
            hold_rx,
        )
        .await;
        a.transport
            .publish(DefraTopic::document("doc-1"), broadcast(vec![7]))
            .await
            .unwrap();
        for attempt in 1..=3 {
            assert_eq!(
                p2p::rt::time::timeout(IO_TIMEOUT, seen.recv())
                    .await
                    .expect("a refused direct send was not retried")
                    .unwrap(),
                attempt
            );
        }
        failures_counted(&a.transport, 1).await;
        let stats = a.transport.publish_stats();
        assert_eq!(stats.failed_after_reply, 1);
        assert_eq!(stats.busy_retried, 2);
        a.shutdown().await;
        drop(bare);
    });
}

/// A hubless publish whose payload fills the outbound topic byte budget
/// refuses a second concurrent publish instead of retaining another payload.
#[test]
fn a_hubless_publish_with_a_full_outbound_budget_is_refused() {
    run(async {
        let mut config = PincEndpointConfig::new(seeds(), loopback());
        config.max_connections = 8;
        config.outbound_topic_bytes = 1;
        let a = TestNode::with_config(config).await;
        let (hold_tx, hold_rx) = oneshot::channel();
        let (_peer, bare, mut seen) = gossip_peer(
            &a.transport,
            vec![GossipAction::Hold, GossipAction::Finish],
            hold_rx,
        )
        .await;
        a.transport
            .publish(DefraTopic::document("doc-1"), broadcast(vec![7]))
            .await
            .unwrap();
        assert_eq!(
            p2p::rt::time::timeout(IO_TIMEOUT, seen.recv())
                .await
                .expect("the direct send never came")
                .unwrap(),
            1
        );
        let refused = a
            .transport
            .publish(DefraTopic::document("doc-2"), broadcast(vec![8]))
            .await;
        assert!(
            matches!(refused, Err(p2p::Error::TopicPublish(ref message))
                if message.contains("outbound topic budget")),
            "{refused:?}"
        );
        assert_eq!(a.transport.publish_stats().budget_refused, 1);
        // Once the held send ends, its room is back: a publish gets through.
        let _ = hold_tx.send(());
        publish_once_room_is_back(&a.transport, "doc-3").await;
        assert_eq!(
            p2p::rt::time::timeout(IO_TIMEOUT, seen.recv())
                .await
                .expect("the publish after the release never came")
                .unwrap(),
            2
        );
        bare.await.unwrap();
        a.shutdown().await;
    });
}

/// A budget of no bytes refuses every hubless publish.
#[test]
fn a_hubless_publish_with_no_outbound_budget_is_refused() {
    run(async {
        let mut config = PincEndpointConfig::new(seeds(), loopback());
        config.max_connections = 8;
        config.outbound_topic_bytes = 0;
        let a = TestNode::with_config(config).await;
        let (_hold_tx, hold_rx) = oneshot::channel();
        // The peer stays connected, waiting for a stream that never comes.
        let (_peer, bare, _seen) =
            gossip_peer(&a.transport, vec![GossipAction::Finish], hold_rx).await;
        let refused = a
            .transport
            .publish(DefraTopic::document("doc-1"), broadcast(vec![7]))
            .await;
        assert!(
            matches!(refused, Err(p2p::Error::TopicPublish(ref message))
                if message.contains("outbound topic budget of 0 bytes")),
            "{refused:?}"
        );
        a.shutdown().await;
        drop(bare);
    });
}

/// A direct publish to no peer is a successful publish to no one, not a failed
/// delivery logged after its caller was answered.
#[test]
fn a_hubless_publish_with_no_peer_is_not_a_failure() {
    run(async {
        let a = hubless_node(seeds()).await;
        a.transport
            .subscribe(DefraTopic::document("doc-1"))
            .await
            .unwrap();
        a.transport
            .publish(DefraTopic::document("doc-1"), broadcast(vec![7]))
            .await
            .unwrap();
        p2p::rt::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(a.transport.publish_stats(), crate::PublishStats::default());
        a.shutdown().await;
    });
}

/// The receiver's subscription filter is what keeps a connected peer from
/// taking a topic it never subscribed to, even though direct fanout reaches
/// every connected peer.
#[test]
fn a_direct_connection_ignores_a_topic_its_peer_did_not_subscribe_to() {
    run(async {
        let a = hubless_node(seeds()).await;
        let mut b = hubless_node(seeds()).await;
        let skipped = DefraTopic::document("skipped");
        let subscribed = DefraTopic::document("subscribed");
        b.transport.subscribe(subscribed.clone()).await.unwrap();
        connect(&a.transport, &b.transport).await;

        a.transport
            .publish(skipped.clone(), broadcast(vec![1]))
            .await
            .unwrap();
        let leaked = p2p::rt::time::timeout(std::time::Duration::from_millis(100), async {
            while let Some(event) = b.events.recv().await {
                if matches!(
                    event,
                    TransportEvent::GossipMessage { ref topic, .. } if topic == &skipped.to_string()
                ) {
                    return true;
                }
            }
            false
        })
        .await
        .unwrap_or(false);
        assert!(!leaked, "a peer took a topic it did not subscribe to");

        a.transport
            .publish(subscribed.clone(), broadcast(vec![2]))
            .await
            .unwrap();
        let (_, topic, message) = head_hint(&mut b).await;
        assert_eq!(topic, subscribed.to_string());
        assert_eq!(message.block.as_ref(), &[2]);
        a.shutdown().await;
        b.shutdown().await;
    });
}

/// A connected peer that knows a raw topic but did not subscribe to it takes
/// neither its requests nor its replies.
#[test]
fn a_direct_connection_ignores_a_raw_topic_its_peer_did_not_subscribe_to() {
    run(async {
        let a = hubless_node(seeds()).await;
        let mut b = hubless_node(seeds()).await;
        let skipped = "encryption".to_owned();
        let subscribed = format!("encryption/{}/_response", a.id);
        b.transport
            .register_pubsub_rpc_topic(skipped.clone())
            .await
            .unwrap();
        b.transport.subscribe_raw(subscribed.clone()).await.unwrap();
        connect(&a.transport, &b.transport).await;

        a.transport
            .publish_raw(skipped.clone(), b"not subscribed".to_vec())
            .await
            .unwrap();
        let leaked = p2p::rt::time::timeout(std::time::Duration::from_millis(100), async {
            while let Some(event) = b.events.recv().await {
                if matches!(
                    event,
                    TransportEvent::GossipRawMessage { ref topic, .. } if topic == &skipped
                ) {
                    return true;
                }
            }
            false
        })
        .await
        .unwrap_or(false);
        assert!(!leaked, "a peer took a raw topic it did not subscribe to");

        a.transport
            .publish_raw(subscribed.clone(), b"subscribed".to_vec())
            .await
            .unwrap();
        let data = b
            .next(|event| match event {
                TransportEvent::GossipRawMessage { topic, data, .. } if topic == subscribed => {
                    Some(data)
                }
                _ => None,
            })
            .await;
        assert_eq!(data, b"subscribed");
        a.shutdown().await;
        b.shutdown().await;
    });
}

/// A node that only published on a document topic hears who joins and
/// leaves it, as on gossipsub, but takes none of its messages.
#[test]
fn a_publisher_that_never_subscribed_sees_subscribers_join_and_leave() {
    run(async {
        let hub = hub().await;
        let mut a = node_on(&hub).await;
        let b = node_on(&hub).await;
        let c = node_on(&hub).await;
        let topic = DefraTopic::document("doc-1");
        connect(&a.transport, &b.transport).await;
        a.transport
            .publish(topic.clone(), broadcast(vec![1]))
            .await
            .unwrap();
        assert!(b.transport.subscribe(topic.clone()).await.unwrap());
        assert_eq!(joined(&mut a, &topic.to_string()).await, b.id);
        // The hub pushes c's message to a, a member while it holds the topic.
        c.transport
            .publish(topic.clone(), broadcast(vec![2]))
            .await
            .unwrap();
        assert!(b.transport.unsubscribe(topic.clone()).await.unwrap());
        let left = a
            .next(|event| match event {
                TransportEvent::GossipMessage { .. } => {
                    panic!("a took a message of a topic it never subscribed to")
                }
                TransportEvent::PeerUnsubscribed { peer_id, .. } => Some(peer_id),
                _ => None,
            })
            .await;
        assert_eq!(left, b.id);
        a.shutdown().await;
        b.shutdown().await;
        c.shutdown().await;
    });
}

/// A head hint arrives with its publisher as the provider, its block over
/// 4 KiB and under pinc's 64 KiB topic message limit.
#[test]
fn a_head_hint_with_a_block_over_4_kib_reaches_a_connected_subscriber() {
    run(async {
        let hub = hub().await;
        let a = node_on(&hub).await;
        let mut b = node_on(&hub).await;
        let topic = DefraTopic::document("doc-1");
        b.transport.subscribe(topic.clone()).await.unwrap();
        a.transport.subscribe(topic.clone()).await.unwrap();
        connect(&a.transport, &b.transport).await;
        joined(&mut b, &topic.to_string()).await;
        let block = vec![7; 32 * 1024];
        a.transport
            .publish(topic.clone(), broadcast(block.clone()))
            .await
            .unwrap();
        let (source, on, message) = head_hint(&mut b).await;
        assert_eq!(source, a.id);
        assert_eq!(on, topic.to_string());
        assert_eq!(message.block.as_ref(), block.as_slice());
        assert_eq!(message.authenticated_source_peer_id(), Some(a.id.as_str()));
        a.shutdown().await;
        b.shutdown().await;
    });
}

/// A head hint over the topic message limit never goes to the hub: its
/// document topic's publish sends nothing, since the collection topic's
/// pushes it to every connected peer (`direct_push`).
#[test]
fn a_head_hint_over_the_topic_message_limit_is_not_sent_on_its_topic() {
    run(async {
        let hub = hub().await;
        let a = node_on(&hub).await;
        let result = a
            .transport
            .publish(DefraTopic::document("doc-1"), broadcast(vec![7; 65 * 1024]))
            .await;
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(a.transport.publish_stats().oversized, 0);
        a.shutdown().await;
    });
}

/// A raw publish (a KMS request or reply) waits for a member before it is
/// sent, so it answers first: one larger than a topic message fails its
/// caller instead of vanishing, and is counted.
#[test]
fn an_oversized_raw_publish_fails_its_caller_and_is_counted() {
    run(async {
        let hub = hub().await;
        let a = node_on(&hub).await;
        let limit = crate::endpoint::MAX_TOPIC_MESSAGE;
        assert_eq!(a.transport.max_raw_publish(), Some(limit));
        // p2p's `a_request_and_its_reply_fit_one_pinc_topic_message` sizes
        // KMS batches against this value.
        assert_eq!(limit, 64 * 1024);
        let result = a
            .transport
            .publish_raw("encryption".to_owned(), vec![7; limit + 1])
            .await;
        assert!(
            matches!(
                result,
                Err(p2p::Error::GossipTooLarge { size, limit: max }) if size == limit + 1 && max == limit
            ),
            "{result:?}"
        );
        assert_eq!(a.transport.publish_stats().oversized, 1);
        assert_eq!(a.transport.publish_stats().failed_after_reply, 0);
        a.shutdown().await;
    });
}

/// A raw message of exactly the limit reaches a subscriber whole.
#[test]
fn a_raw_publish_of_one_whole_topic_message_is_delivered() {
    run(async {
        let hub = hub().await;
        let a = node_on(&hub).await;
        let mut b = node_on(&hub).await;
        b.transport.subscribe(DefraTopic::Encryption).await.unwrap();
        b.transport
            .register_pubsub_rpc_topic("encryption".to_owned())
            .await
            .unwrap();
        connect(&a.transport, &b.transport).await;
        let limit = crate::endpoint::MAX_TOPIC_MESSAGE;
        a.transport
            .publish_raw("encryption".to_owned(), vec![7; limit])
            .await
            .unwrap();
        let data = b
            .next(|event| match event {
                TransportEvent::GossipRawMessage { topic, data, .. } if topic == "encryption" => {
                    Some(data)
                }
                _ => None,
            })
            .await;
        assert_eq!(data.len(), limit);
        assert_eq!(a.transport.publish_stats(), crate::PublishStats::default());
        a.shutdown().await;
        b.shutdown().await;
    });
}

/// A revoked publisher reaches no subscriber through another connected peer.
#[test]
fn a_relayed_raw_publish_from_a_revoked_origin_is_not_delivered() {
    run(async {
        let hub = hub().await;
        let a = node_on(&hub).await;
        let mut b = node_on(&hub).await;
        let relay = node_on(&hub).await;
        b.transport.subscribe(DefraTopic::Encryption).await.unwrap();
        b.transport
            .register_pubsub_rpc_topic("encryption".to_owned())
            .await
            .unwrap();
        connect(&a.transport, &relay.transport).await;
        connect(&relay.transport, &b.transport).await;

        a.transport
            .publish_raw("encryption".to_owned(), b"before".to_vec())
            .await
            .unwrap();
        let before = b
            .next(|event| match event {
                TransportEvent::GossipRawMessage { topic, data, .. } if topic == "encryption" => {
                    Some(data)
                }
                _ => None,
            })
            .await;
        assert_eq!(before, b"before");

        b.transport.deny_peer(&a.id).await.unwrap();
        a.transport
            .publish_raw("encryption".to_owned(), b"after".to_vec())
            .await
            .unwrap();
        let after = p2p::rt::time::timeout(IO_TIMEOUT, async {
            loop {
                match b.events.recv().await {
                    Some(TransportEvent::GossipRawMessage { topic, data, .. })
                        if topic == "encryption" =>
                    {
                        break Some(data);
                    }
                    Some(_) => continue,
                    None => break None,
                }
            }
        })
        .await;
        assert!(
            after.is_err(),
            "a revoked origin reached the subscriber: {after:?}"
        );
        a.shutdown().await;
        b.shutdown().await;
        relay.shutdown().await;
    });
}

/// The direct envelope's topic and CBOR headers fit beside a payload of the
/// full topic-message limit.
#[test]
fn a_raw_publish_of_one_whole_topic_message_is_delivered_without_a_hub() {
    run(async {
        let a = hubless_node(seeds()).await;
        let mut b = hubless_node(seeds()).await;
        b.transport.subscribe(DefraTopic::Encryption).await.unwrap();
        b.transport
            .register_pubsub_rpc_topic("encryption".to_owned())
            .await
            .unwrap();
        connect(&a.transport, &b.transport).await;
        let limit = crate::endpoint::MAX_TOPIC_MESSAGE;
        a.transport
            .publish_raw("encryption".to_owned(), vec![7; limit])
            .await
            .unwrap();
        let data = b
            .next(|event| match event {
                TransportEvent::GossipRawMessage { topic, data, .. } if topic == "encryption" => {
                    Some(data)
                }
                _ => None,
            })
            .await;
        assert_eq!(data.len(), limit);
        assert_eq!(a.transport.publish_stats(), crate::PublishStats::default());
        a.shutdown().await;
        b.shutdown().await;
    });
}

/// The KMS shape: a raw request on one topic, answered on the requester's own
/// response topic, neither decoded as a PushLog.
#[test]
fn raw_topics_carry_a_request_and_its_answer_as_bytes() {
    run(async {
        let hub = hub().await;
        let mut a = node_on(&hub).await;
        let mut b = node_on(&hub).await;
        let answers = format!("encryption/{}/_response", a.id);
        b.transport.subscribe(DefraTopic::Encryption).await.unwrap();
        b.transport
            .register_pubsub_rpc_topic("encryption".to_owned())
            .await
            .unwrap();
        a.transport.subscribe_raw(answers.clone()).await.unwrap();
        connect(&a.transport, &b.transport).await;
        a.transport
            .publish_raw("encryption".to_owned(), b"doc-1?".to_vec())
            .await
            .unwrap();
        let (from, request) = b
            .next(|event| match event {
                TransportEvent::GossipRawMessage {
                    source,
                    topic,
                    data,
                    ..
                } if topic == "encryption" => Some((source, data)),
                _ => None,
            })
            .await;
        assert_eq!((from, request.as_slice()), (a.id.clone(), &b"doc-1?"[..]));
        b.transport
            .publish_raw(answers.clone(), b"key".to_vec())
            .await
            .unwrap();
        let answer = a
            .next(|event| match event {
                TransportEvent::GossipRawMessage { topic, data, .. } if topic == answers => {
                    Some(data)
                }
                _ => None,
            })
            .await;
        assert_eq!(answer, b"key");
        a.shutdown().await;
        b.shutdown().await;
    });
}

/// A gossip mesh reaches only peers connected to it; a hub reaches every
/// member. A node with no peer session takes nothing the hub hands it.
#[test]
fn a_node_with_no_peer_takes_no_head_hint() {
    run(async {
        let hub = hub().await;
        let a = node_on(&hub).await;
        let mut b = node_on(&hub).await;
        let mut lonely = node_on(&hub).await;
        let topic = DefraTopic::document("doc-1");
        for transport in [&a.transport, &b.transport, &lonely.transport] {
            transport.subscribe(topic.clone()).await.unwrap();
        }
        connect(&a.transport, &b.transport).await;
        joined(&mut b, &topic.to_string()).await;
        a.transport
            .publish(topic.clone(), broadcast(vec![1]))
            .await
            .unwrap();
        head_hint(&mut b).await;
        let heard = p2p::rt::time::timeout(IO_TIMEOUT, async {
            while let Some(event) = lonely.events.recv().await {
                if matches!(event, TransportEvent::GossipMessage { .. }) {
                    return true;
                }
            }
            false
        })
        .await;
        assert!(
            !matches!(heard, Ok(true)),
            "a node with no peer took a head hint"
        );
        a.shutdown().await;
        b.shutdown().await;
        lonely.shutdown().await;
    });
}

/// A subscribe no hub confirms fails, and takes its topic back, so the
/// coordinator's retry joins afresh and waits again instead of answering at
/// once from the join the failed one left behind.
#[test]
fn a_subscribe_no_hub_confirms_fails_and_its_retry_waits_again() {
    run(async {
        // A plain endpoint named as the hub: it never confirms a join.
        let silent = TestNode::spawn().await;
        let listening = silent.transport.listen_addresses().await.unwrap();
        let hub = crate::best_shareable_public_addr(&silent.id, &listening).unwrap();
        let a = node_on(&hub).await;
        let topic = DefraTopic::collection("c1");
        assert!(a.transport.subscribe(topic.clone()).await.is_err());
        assert!(a.transport.subscribe(topic.clone()).await.is_err());
        a.shutdown().await;
        silent.shutdown().await;
    });
}

/// A node that comes back, as the same identity, after the hub's log of its
/// topic moved past it hears that the topic's messages may be missing.
#[test]
fn a_node_back_after_the_hub_log_moved_past_it_hears_its_topic_was_missed() {
    run(async {
        let hub = hub().await;
        let topic = DefraTopic::document("doc-1");
        let name = topic.to_string();
        let publisher = node_on(&hub).await;
        // The watcher takes messages only while it has a peer; that peer is
        // not the publisher, so the burst goes through the hub's log.
        let bystander = node_on(&hub).await;
        let mut watcher = node_on(&hub).await;
        connect(&bystander.transport, &watcher.transport).await;
        let identity = seeds();
        let mut first = node_as(&hub, identity.clone()).await;
        connect(&bystander.transport, &first.transport).await;
        assert!(first.transport.subscribe(topic.clone()).await.unwrap());
        assert!(watcher.transport.subscribe(topic.clone()).await.unwrap());
        // The hub keeps the first node's place in its log once it has taken a
        // message: publish until both subscribers have one.
        let (mut first_heard, mut watcher_heard) = (false, false);
        for _ in 0..200 {
            publisher
                .transport
                .publish(topic.clone(), broadcast(b"before".to_vec()))
                .await
                .unwrap();
            first_heard = first_heard || heard(&mut first).await;
            watcher_heard = watcher_heard || heard(&mut watcher).await;
            if first_heard && watcher_heard {
                break;
            }
        }
        assert!(
            first_heard && watcher_heard,
            "no message reached the subscribers"
        );
        first.shutdown().await;
        // More head hints than the hub's log holds (2,048), none to the node
        // that stopped; the watcher hearing the last shows the hub logged them.
        for k in 0..2_200u32 {
            publisher
                .transport
                .publish(topic.clone(), broadcast(k.to_be_bytes().to_vec()))
                .await
                .unwrap();
        }
        publisher
            .transport
            .publish(topic.clone(), broadcast(b"last".to_vec()))
            .await
            .unwrap();
        // The watcher's event queue may drop part of the burst (Event::Lost), so
        // it waits for the last message or for the burst to go quiet.
        p2p::rt::time::timeout(std::time::Duration::from_secs(60), async {
            loop {
                let quiet = std::time::Duration::from_secs(2);
                match p2p::rt::time::timeout(quiet, watcher.events.recv()).await {
                    Ok(Some(TransportEvent::GossipMessage { message, .. }))
                        if message.block.as_ref() == b"last" =>
                    {
                        break;
                    }
                    Ok(Some(_)) => {}
                    Ok(None) | Err(_) => break,
                }
            }
        })
        .await
        .expect("the burst reached the watcher");
        let mut again = node_as(&hub, identity).await;
        assert!(again.transport.subscribe(topic.clone()).await.unwrap());
        let missed = p2p::rt::time::timeout(std::time::Duration::from_secs(60), async {
            loop {
                match again.events.recv().await {
                    Some(TransportEvent::TopicMissed { topic, .. }) => break Some(topic),
                    Some(_) => {}
                    None => break None,
                }
            }
        })
        .await
        .expect("a missed report within a minute");
        assert_eq!(missed, Some(name));
        again.shutdown().await;
        watcher.shutdown().await;
        bystander.shutdown().await;
        publisher.shutdown().await;
    });
}

/// Exceeding `max_topics` returns typed `p2p::Error::TopicsFull` and increments
/// `PublishStats::topics_full`.
#[test]
#[mantra_macros::req_test("defra.p2p.bounded_broadcast_topics")]
fn topics_full_is_classified_and_counted() {
    run(async {
        let hub = hub().await;
        let mut config = PincEndpointConfig::new(seeds(), loopback());
        config.max_connections = 8;
        config.max_topics = 4;
        config.hubs = vec![hub];
        let node = TestNode::with_config(config).await;

        for idx in 0..4 {
            let joined = node
                .transport
                .subscribe(DefraTopic::collection(format!("col-{idx}")))
                .await;
            assert!(joined.is_ok(), "topic {idx} should fit: {joined:?}");
        }
        let overflow = node
            .transport
            .publish(DefraTopic::document("doc-overflow"), broadcast(vec![99]))
            .await;
        assert!(
            matches!(overflow, Err(p2p::Error::TopicsFull(_))),
            "expected TopicsFull, got {overflow:?}"
        );
        assert_eq!(node.transport.publish_stats().topics_full, 1);
        node.shutdown().await;
    });
}

/// Hub fanout joins (`ep.join` for neighbor tracking on unsubscribed publishes)
/// are capped at `fanout_limit(max_topics) = max_topics / 4`. Publishing to 3
/// unsubscribed topics with `max_topics = 8` fanout-joins the first 2 (so the
/// publisher sees a connected subscriber join them), skips the hub fanout join
/// on the 3rd, and still leaves the remaining 5 topic slots for subscriptions.
#[test]
#[mantra_macros::req_test("defra.p2p.bounded_broadcast_topics")]
fn fanout_holds_leave_room_for_subscriptions_under_small_max_topics() {
    run(async {
        let hub = hub().await;
        let mut config = PincEndpointConfig::new(seeds(), loopback());
        config.max_connections = 8;
        config.max_topics = 8;
        config.hubs = vec![hub.clone()];
        let mut publisher = TestNode::with_config(config).await;
        let subscriber = node_on(&hub).await;
        connect(&publisher.transport, &subscriber.transport).await;

        let unsub_0 = DefraTopic::document("unsub-0");
        let unsub_1 = DefraTopic::document("unsub-1");
        let unsub_2 = DefraTopic::document("unsub-2");
        let fence = DefraTopic::collection("sub-0");

        // Publish to 3 distinct unsubscribed topics: the first 2 fill the
        // fanout_limit(8) = 2 join cap, and the 3rd skips `ep.join`.
        for (idx, topic) in [&unsub_0, &unsub_1, &unsub_2].into_iter().enumerate() {
            let published = publisher
                .transport
                .publish(topic.clone(), broadcast(vec![idx as u8]))
                .await;
            assert!(published.is_ok(), "unsub {idx} should fit: {published:?}");
        }

        // Subscriber joins all 3 unsubscribed topics plus a shared fence topic.
        assert!(subscriber
            .transport
            .subscribe(unsub_0.clone())
            .await
            .unwrap());
        assert!(subscriber
            .transport
            .subscribe(unsub_1.clone())
            .await
            .unwrap());
        assert!(subscriber
            .transport
            .subscribe(unsub_2.clone())
            .await
            .unwrap());
        assert!(publisher.transport.subscribe(fence.clone()).await.unwrap());
        assert!(subscriber.transport.subscribe(fence.clone()).await.unwrap());

        // Publisher sees subscriber join the 2 fanout-held topics and the fence.
        let mut seen = std::collections::BTreeSet::new();
        let expected = [unsub_0.to_string(), unsub_1.to_string(), fence.to_string()];
        while seen.len() < expected.len() {
            let topic = publisher
                .next(|event| match event {
                    TransportEvent::PeerSubscribed { peer_id, topic }
                        if peer_id == subscriber.id =>
                    {
                        Some(topic)
                    }
                    _ => None,
                })
                .await;
            assert_ne!(
                topic,
                unsub_2.to_string(),
                "3rd unsubscribed topic must skip hub fanout join past fanout_limit(8) = 2"
            );
            if expected.contains(&topic) {
                seen.insert(topic);
            }
        }
        // Subscriber unsubscribes from unsub_2 and the fence; publisher must
        // receive the fence leave without ever observing a join or leave on
        // unsub_2 (which skipped fanout hold past fanout_limit(8) = 2).
        assert!(subscriber
            .transport
            .unsubscribe(unsub_2.clone())
            .await
            .unwrap());
        assert!(subscriber
            .transport
            .unsubscribe(fence.clone())
            .await
            .unwrap());
        publisher
            .next(|event| match event {
                TransportEvent::PeerSubscribed { peer_id, topic }
                | TransportEvent::PeerUnsubscribed { peer_id, topic }
                    if peer_id == subscriber.id && topic == unsub_2.to_string() =>
                {
                    panic!("3rd unsubscribed topic must not emit fanout peer events past fanout_limit(8) = 2")
                }
                TransportEvent::PeerUnsubscribed { peer_id, topic }
                    if peer_id == subscriber.id && topic == fence.to_string() =>
                {
                    Some(())
                }
                _ => None,
            })
            .await;

        // The remaining 4 topic slots (3 unsub + 1 fence + 4 = 8) stay usable
        // for engine subscriptions.
        for idx in 1..5 {
            let joined = publisher
                .transport
                .subscribe(DefraTopic::collection(format!("sub-{idx}")))
                .await;
            assert!(
                joined.is_ok(),
                "subscription sub-{idx} must succeed inside max_topics: {joined:?}"
            );
        }
        subscriber.shutdown().await;
        publisher.shutdown().await;
    });
}

#[test]
#[mantra_macros::req_test("defra.p2p.bounded_broadcast_topics")]
fn subscribed_publishes_do_not_consume_the_fanout_budget() {
    run(async {
        let hub = hub().await;
        let mut config = PincEndpointConfig::new(seeds(), loopback());
        config.max_connections = 8;
        config.max_topics = 8; // fanout_limit(8) = 2
        config.hubs = vec![hub.clone()];
        let mut publisher = TestNode::with_config(config).await;
        let subscriber = node_on(&hub).await;
        connect(&publisher.transport, &subscriber.transport).await;
        for idx in 0..2 {
            let topic = DefraTopic::collection(format!("sub-{idx}"));
            publisher.transport.subscribe(topic.clone()).await.unwrap();
            publisher
                .transport
                .publish(topic, broadcast(vec![idx]))
                .await
                .unwrap();
        }
        let waiting = DefraTopic::document("unsub-wait-0");
        publisher
            .transport
            .publish(waiting.clone(), broadcast(vec![9]))
            .await
            .unwrap();
        assert!(subscriber
            .transport
            .subscribe(waiting.clone())
            .await
            .unwrap());
        assert_eq!(
            joined(&mut publisher, &waiting.to_string()).await,
            subscriber.id
        );
        subscriber.shutdown().await;
        publisher.shutdown().await;
    });
}

/// A topic published before it is subscribed releases its fanout hold, so
/// subscriptions do not consume the scaled fanout budget.
#[test]
#[mantra_macros::req_test("defra.p2p.bounded_broadcast_topics")]
fn publish_then_subscribe_does_not_consume_the_fanout_budget() {
    run(async {
        let hub = hub().await;
        let mut config = PincEndpointConfig::new(seeds(), loopback());
        config.max_connections = 8;
        config.max_topics = 8; // fanout_limit(8) = 2
        config.hubs = vec![hub.clone()];
        let mut publisher = TestNode::with_config(config).await;
        let subscriber = node_on(&hub).await;
        connect(&publisher.transport, &subscriber.transport).await;
        for idx in 0..2 {
            let topic = DefraTopic::collection(format!("sub-{idx}"));
            publisher
                .transport
                .publish(topic.clone(), broadcast(vec![idx]))
                .await
                .unwrap();
            publisher.transport.subscribe(topic).await.unwrap();
        }
        let waiting = DefraTopic::document("unsub-wait-0");
        publisher
            .transport
            .publish(waiting.clone(), broadcast(vec![9]))
            .await
            .unwrap();
        assert!(subscriber
            .transport
            .subscribe(waiting.clone())
            .await
            .unwrap());
        assert_eq!(
            joined(&mut publisher, &waiting.to_string()).await,
            subscriber.id
        );
        subscriber.shutdown().await;
        publisher.shutdown().await;
    });
}

/// Out-of-range `max_topics` is refused explicitly rather than silently clamped.
#[test]
#[mantra_macros::req_test("defra.p2p.bounded_broadcast_topics")]
fn invalid_max_topics_is_refused() {
    assert!(matches!(
        PincEndpointConfig::check_max_topics(0),
        Err(crate::Error::MaxTopics {
            max: 4096,
            count: 0
        })
    ));
    assert!(matches!(
        PincEndpointConfig::check_max_topics(PincEndpointConfig::MAX_TOPICS + 1),
        Err(crate::Error::MaxTopics {
            max: 4096,
            count: 4097
        })
    ));
    assert!(PincEndpointConfig::check_max_topics(1).is_ok());
    assert!(PincEndpointConfig::check_max_topics(PincEndpointConfig::MAX_TOPICS).is_ok());

    run(async {
        let mut config = PincEndpointConfig::new(seeds(), loopback());
        config.max_topics = 0;
        let err = crate::spawn_endpoint(config, edge::testing::edge())
            .await
            .err()
            .expect("zero max_topics must fail");
        assert!(
            matches!(
                err,
                crate::Error::MaxTopics {
                    max: 4096,
                    count: 0
                }
            ),
            "expected MaxTopics error, got {err:?}"
        );
    });
}

/// Publishing many distinct documents on their collection topic only stays well
/// under `max_topics`, delivers every document to a connected subscriber, and
/// leaves room for new collections afterwards.
#[test]
#[mantra_macros::req_test("defra.p2p.bounded_broadcast_topics")]
fn collection_only_publishes_well_past_topic_limit_deliver_every_document() {
    run(async {
        let hub = hub().await;
        let mut pub_cfg = PincEndpointConfig::new(seeds(), loopback());
        pub_cfg.max_connections = 8;
        pub_cfg.max_topics = 8;
        pub_cfg.hubs = vec![hub.clone()];
        let publisher = TestNode::with_config(pub_cfg).await;

        let mut sub_cfg = PincEndpointConfig::new(seeds(), loopback());
        sub_cfg.max_connections = 8;
        sub_cfg.max_topics = 8;
        sub_cfg.hubs = vec![hub];
        let mut subscriber = TestNode::with_config(sub_cfg).await;

        let collection = DefraTopic::collection("c-bounded");
        assert!(subscriber
            .transport
            .subscribe(collection.clone())
            .await
            .unwrap());
        assert!(publisher
            .transport
            .subscribe(collection.clone())
            .await
            .unwrap());
        connect(&publisher.transport, &subscriber.transport).await;
        joined(&mut subscriber, &collection.to_string()).await;

        const DOC_COUNT: usize = 32;
        for idx in 0..DOC_COUNT {
            let msg = PushLogBroadcast::new(
                format!("doc-{idx}"),
                Bytes::from(vec![1, 2, idx as u8]),
                "c-bounded".to_owned(),
                "creator1".to_owned(),
                Bytes::from(format!("payload-{idx}").into_bytes()),
            );
            publisher
                .transport
                .publish(collection.clone(), msg)
                .await
                .unwrap();
        }

        let mut received = std::collections::BTreeSet::new();
        p2p::rt::time::timeout(IO_TIMEOUT, async {
            while received.len() < DOC_COUNT {
                if let Some(TransportEvent::GossipMessage { message, .. }) =
                    subscriber.events.recv().await
                {
                    received.insert(message.doc_id);
                }
            }
        })
        .await
        .expect("subscriber received every document");
        assert_eq!(received.len(), DOC_COUNT);
        assert_eq!(publisher.transport.publish_stats().topics_full, 0);

        let later = DefraTopic::collection("c-later");
        assert!(subscriber.transport.subscribe(later.clone()).await.unwrap());
        let later_msg = PushLogBroadcast::new(
            "doc-later".to_owned(),
            Bytes::from(vec![9, 9, 9]),
            "c-later".to_owned(),
            "creator1".to_owned(),
            Bytes::from(b"later".to_vec()),
        );
        publisher
            .transport
            .publish(later.clone(), later_msg)
            .await
            .unwrap();
        let (_, topic, message) = head_hint(&mut subscriber).await;
        assert_eq!(topic, later.to_string());
        assert_eq!(message.doc_id, "doc-later");

        subscriber.shutdown().await;
        publisher.shutdown().await;
    });
}

/// A publish is sent to a hub whoever is on the topic, and without one only to
/// connected peers.
#[test]
fn a_publish_reaches_a_hub_or_a_connected_peer() {
    run(async {
        let hub = hub().await;
        let on_hub = node_on(&hub).await;
        assert!(on_hub.transport.publish_reaches().await.unwrap());

        let a = hubless_node(seeds()).await;
        let b = hubless_node(seeds()).await;
        assert!(!a.transport.publish_reaches().await.unwrap());
        connect(&a.transport, &b.transport).await;
        assert!(a.transport.publish_reaches().await.unwrap());
    });
}

#[test]
fn topic_health_tracks_idle_receiver_and_shutdown() {
    use crate::TopicWorkerStatus;

    run(async {
        let node = TestNode::with_config(PincEndpointConfig::new(seeds(), loopback())).await;
        let transport = node.transport.clone();
        p2p::rt::time::sleep(std::time::Duration::from_secs(11)).await;
        assert_eq!(transport.topic_worker_status(), TopicWorkerStatus::Running);
        node.shutdown().await;
        assert_eq!(transport.topic_worker_status(), TopicWorkerStatus::Stopped);
    });
}
