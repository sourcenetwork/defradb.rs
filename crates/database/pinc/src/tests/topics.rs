//! Topic pubsub through a pinc hub: JOINED and LEFT, head hints, raw topics,
//! the message size limit, and a node on no mesh.

use bytes::Bytes;

use super::{connect, hub_with, loopback, run, seed, TestNode, IO_TIMEOUT};
use crate::PincEndpointConfig;
use p2p::message::PushLogBroadcast;
use p2p::topics::DefraTopic;
use p2p::transport::{P2PTransport, PeerId, TransportEvent};

async fn hub() -> String {
    hub_with(false).await
}

async fn node_on(hub: &str) -> TestNode {
    node_as(hub, seed()).await
}

async fn node_as(hub: &str, identity: zeroize::Zeroizing<[u8; 32]>) -> TestNode {
    let mut config = PincEndpointConfig::new(identity, loopback());
    config.max_connections = 8;
    config.hubs = vec![hub.to_owned()];
    TestNode::with_config(config).await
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
        let limit = crate::hub::MAX_TOPIC_MESSAGE;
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
        let limit = crate::hub::MAX_TOPIC_MESSAGE;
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
        let identity = seed();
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
fn topics_full_is_classified_and_counted() {
    run(async {
        let hub = hub().await;
        let mut config = PincEndpointConfig::new(seed(), loopback());
        config.max_connections = 8;
        config.max_topics = 4;
        config.hubs = vec![hub];
        let node = TestNode::with_config(config).await;

        for idx in 0..4 {
            let result = node
                .transport
                .publish(
                    DefraTopic::document(format!("doc-{idx}")),
                    broadcast(vec![idx as u8]),
                )
                .await;
            assert!(result.is_ok(), "topic {idx} should fit: {result:?}");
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

/// Publishing many distinct documents on their collection topic only stays well
/// under `max_topics`, delivers every document to a connected subscriber, and
/// leaves room for new collections afterwards.
#[test]
fn collection_only_publishes_well_past_topic_limit_deliver_every_document() {
    run(async {
        let hub = hub().await;
        let mut pub_cfg = PincEndpointConfig::new(seed(), loopback());
        pub_cfg.max_connections = 8;
        pub_cfg.max_topics = 8;
        pub_cfg.hubs = vec![hub.clone()];
        let publisher = TestNode::with_config(pub_cfg).await;

        let mut sub_cfg = PincEndpointConfig::new(seed(), loopback());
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
