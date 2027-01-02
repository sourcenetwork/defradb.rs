use std::sync::Arc;
use std::time::Duration;

use blockstore::DefraBlockstore;
use db::block::builder::BlockResult;
use db::merge::broadcast_mutator::broadcast::{broadcast_with_creator, spawn_gossip_or_report};
use defra_core::{Block, CompositeDeltaPayload, CrdtDelta};
use futures::future::{select, Either};
use p2p::sync::{SyncConfig, SyncCoordinator};
use query::mutator::BroadcastStatus;
use storage::RegolithStore;

use super::push_docs_replay::{ConnectedPeerTransport, PublishFails};

/// A document head block, as a committed write announces it.
fn head() -> BlockResult {
    let block = Block::new_with_options(
        CrdtDelta::Composite(CompositeDeltaPayload {
            collection_version_id: "schema".to_string(),
            priority: 1,
            status: 1,
        }),
        vec![],
        vec![],
        None,
        None,
    );
    let bytes = block.to_dag_cbor().unwrap();
    BlockResult {
        cid: defra_core::block::generate_cid_from_bytes(&bytes).unwrap(),
        block: bytes.into(),
        doc_id: "doc".to_string(),
        field_cids: vec![],
        encryption_cids: vec![],
        signature_cids: vec![],
    }
}

/// A write committed while the only peer is connected but not yet subscribed
/// is published once and reaches no one, as Go's `SendUpdate`. It is not
/// published again while the peer stays connected, which would hand it to the
/// peer once its subscription lands (#2841).
#[test]
fn a_write_that_finds_no_subscriber_is_not_published_again() {
    workers::block_on(async {
        let transport = ConnectedPeerTransport::new("local", "connected-not-subscribed");
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let (sync, _events) = SyncCoordinator::new(
            transport.clone(),
            Arc::new(DefraBlockstore::new(store, true)),
            p2p::network::Network::on(edge::testing::edge()),
            SyncConfig::default(),
        )
        .await
        .unwrap();
        let block_result = head();

        let announce = std::pin::pin!(broadcast_with_creator(
            &sync,
            None,
            &block_result,
            "collection",
            "Users",
            None,
        ));
        let deadline = std::pin::pin!(workers::delay(Duration::from_secs(5)).unwrap());
        let Either::Left((status, _)) = select(announce, deadline).await else {
            panic!(
                "still publishing after 5 s, {} publishes in",
                transport.publishes()
            );
        };

        assert!(matches!(&status, BroadcastStatus::Success), "{status:?}");
        assert_eq!(transport.publishes(), 2, "one publish to each topic");
    })
    .unwrap()
}

/// Announces `block_result` over a coordinator on `publish_fails` and returns
/// the reported status, the publishes and the coordinator's announced and
/// failed broadcast counts, panicking if the announce does not finish in time.
fn announce(publish_fails: PublishFails) -> (BroadcastStatus, usize, (u64, u64)) {
    workers::block_on(async {
        let transport = ConnectedPeerTransport::new("local", "connected-not-subscribed")
            .with_publish_fails(publish_fails);
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let (sync, _events) = SyncCoordinator::new(
            transport.clone(),
            Arc::new(DefraBlockstore::new(store, true)),
            p2p::network::Network::on(edge::testing::edge()),
            SyncConfig::default(),
        )
        .await
        .unwrap();
        let block_result = head();

        let announce = std::pin::pin!(broadcast_with_creator(
            &sync,
            None,
            &block_result,
            "collection",
            "Users",
            None,
        ));
        let deadline = std::pin::pin!(workers::delay(Duration::from_secs(5)).unwrap());
        let Either::Left((status, _)) = select(announce, deadline).await else {
            panic!(
                "still publishing after 5 s, {} publishes in",
                transport.publishes()
            );
        };
        let counted = sync.sync_status().await;
        (
            status,
            transport.publishes(),
            (
                counted.broadcast_announced_total,
                counted.broadcast_failed_total,
            ),
        )
    })
    .unwrap()
}

/// A document topic with no peer and a collection topic that has one is the
/// usual path until a peer subscribes to the document: the write is announced
/// on the collection topic and reported as a success, like the other
/// no-subscriber cases, not as a partial failure (#3388).
#[test]
fn a_write_whose_document_topic_alone_has_no_peer_is_a_success() {
    let (status, publishes, counted) = announce(PublishFails::DocumentTopic);

    assert!(matches!(&status, BroadcastStatus::Success), "{status:?}");
    assert_eq!(publishes, 2, "one publish to each topic");
    assert_eq!(counted, (1, 0), "counted as announced");
}

/// The inverse: the collection topic has no peer and the document topic does.
/// The write is announced on the document topic and is a success too.
#[test]
fn a_write_whose_collection_topic_alone_has_no_peer_is_a_success() {
    let (status, publishes, counted) = announce(PublishFails::CollectionTopic);

    assert!(matches!(&status, BroadcastStatus::Success), "{status:?}");
    assert_eq!(publishes, 2, "one publish to each topic");
    assert_eq!(counted, (1, 0), "counted as announced");
}

/// A publish that fails for another reason is still a failure.
#[test]
fn a_write_whose_publish_fails_is_reported_as_a_failure() {
    let (status, publishes, counted) = announce(PublishFails::Transport);

    assert!(matches!(&status, BroadcastStatus::Failed(_)), "{status:?}");
    assert_eq!(publishes, 2, "one publish to each topic");
    assert_eq!(counted, (0, 1), "counted as failed");
}

/// A committed write whose gossip finds the pending-gossip budget full past
/// its wait deadline is dropped, and each root it would have announced is
/// counted in `broadcast_failed_total`, as a failed publish is.
#[test]
#[mantra_macros::req_test("defra.p2p.peerless_broadcast")]
fn a_write_whose_gossip_is_not_admitted_is_counted_as_failed() {
    const ROOM: usize = 1_000;
    let edge = edge::testing::edge();
    edge.block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let (sync, _events) = SyncCoordinator::new(
            ConnectedPeerTransport::new("local", "connected-not-subscribed"),
            Arc::new(DefraBlockstore::new(store, true)),
            p2p::network::Network::on(edge.clone()),
            SyncConfig {
                broadcast_wait_deadline: Duration::from_millis(20),
                broadcast_pending_bytes: ROOM,
                ..SyncConfig::default()
            },
        )
        .await
        .unwrap();
        let (_hold, held) = regolith::sync::unbounded::<()>();
        sync.spawn_non_authoritative_broadcast_task("filler", ROOM, async move {
            let _ = held.recv_async().await;
        })
        .await
        .unwrap();
        let block_result = head();
        let roots = vec![
            (
                block_result.cid,
                block_result.doc_id.clone(),
                "collection".to_string(),
                block_result.block.len(),
            ),
            (
                block_result.cid,
                String::new(),
                "collection".to_string(),
                block_result.block.len(),
            ),
        ];

        spawn_gossip_or_report(&sync, None, "late", roots, async {
            panic!("gossip past its wait deadline must not run");
        })
        .await;

        let counted = sync.sync_status().await;
        assert_eq!(
            (
                counted.broadcast_announced_total,
                counted.broadcast_failed_total
            ),
            (0, 2),
            "both dropped roots are counted as failed"
        );
    })
    .unwrap();
}

/// With `publish_document_topics` disabled, a write publishes only to the
/// collection topic so per-document topics are never allocated in the
/// transport's bounded topic table.
#[test]
#[mantra_macros::req_test("defra.p2p.bounded_broadcast_topics")]
fn a_collection_only_broadcast_publishes_only_on_the_collection_topic() {
    workers::block_on(async {
        let transport = ConnectedPeerTransport::new("local", "connected-peer");
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let (sync, _events) = SyncCoordinator::new(
            transport.clone(),
            Arc::new(DefraBlockstore::new(store, true)),
            p2p::network::Network::on(edge::testing::edge()),
            SyncConfig {
                publish_document_topics: false,
                ..SyncConfig::default()
            },
        )
        .await
        .unwrap();
        let block_result = head();

        let status =
            broadcast_with_creator(&sync, None, &block_result, "collection", "Users", None).await;

        assert!(matches!(&status, BroadcastStatus::Success), "{status:?}");
        assert_eq!(
            transport.publishes(),
            1,
            "only the collection topic is published"
        );
    })
    .unwrap();
}

/// Any failed broadcast emits `p2p-broadcast-dropped` on the event bus so
/// catch-up sync observers see every unannounced head.
#[test]
#[mantra_macros::req_test("defra.p2p.broadcast_drop_reporting")]
fn a_failed_broadcast_emits_p2p_broadcast_dropped() {
    use events::{Bus, EventName, MessageData};

    workers::block_on(async {
        let transport = ConnectedPeerTransport::new("local", "connected-peer")
            .with_publish_fails(PublishFails::Transport);
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let (sync, _events) = SyncCoordinator::new(
            transport,
            Arc::new(DefraBlockstore::new(store, true)),
            p2p::network::Network::on(edge::testing::edge()),
            SyncConfig {
                publish_document_topics: false,
                ..SyncConfig::default()
            },
        )
        .await
        .unwrap();
        let bus: Arc<dyn Bus> = Arc::new(events::ChannelBus::new());
        let mut sub = bus.subscribe(&[EventName::P2PBroadcastDropped]);
        let block_result = head();

        let status = broadcast_with_creator(
            &sync,
            Some(&bus),
            &block_result,
            "collection",
            "Users",
            None,
        )
        .await;

        assert!(matches!(&status, BroadcastStatus::Failed(_)), "{status:?}");
        let recv = std::pin::pin!(sub.recv());
        let deadline = std::pin::pin!(workers::delay(Duration::from_secs(5)).unwrap());
        let Either::Left((Some(msg), _)) = select(recv, deadline).await else {
            panic!("timed out waiting for p2p-broadcast-dropped event");
        };
        assert!(matches!(
            msg.data,
            MessageData::P2PBroadcastDropped(data)
                if data.cid == block_result.cid
                    && data.doc_id == block_result.doc_id
                    && data.collection_id == "collection"
        ));
    })
    .unwrap();
}
