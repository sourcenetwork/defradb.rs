use std::sync::Arc;
use std::time::Duration;

use blockstore::DefraBlockstore;
use db::block::builder::BlockResult;
use db::merge::broadcast_mutator::broadcast::{broadcast_with_creator, spawn_gossip_or_report};
use db::merge::{BroadcastMutator, SyncTxnBroadcaster};
use db::{
    DbCollectionProvider, DbTransactionRegistry, LensedAutoCommitFetcher, TxnBroadcaster, DB,
};
use defra_core::{Block, CompositeDeltaPayload, CrdtDelta};
use futures::future::{select, Either};
use p2p::sync::{SyncConfig, SyncCoordinator};
use query::mutator::BroadcastStatus;
use query::{QueryExecutor, QueryRequest, QueryRunner};
use serde_json::json;
use storage::RegolithStore;

use super::connected_peer::{ConnectedPeerTransport, PublishFails};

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

/// A saved write whose gossip finds the pending-gossip budget full while
/// nothing is published is dropped, and each root it would have announced is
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

        sync.room_to_announce().await;
        spawn_gossip_or_report(&sync, None, "late", roots, async {
            panic!("dropped gossip must not run");
        });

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

/// How long a write that must wait for room is watched before its client
/// gives up on it.
pub(super) const PATIENCE: Duration = Duration::from_millis(200);

/// A P2P node serving GraphQL, whose pending gossip holds little.
pub(super) struct Node {
    pub(super) db: Arc<DB>,
    pub(super) sync: Arc<SyncCoordinator>,
    registry: Arc<DbTransactionRegistry>,
    pub(super) runner: QueryRunner,
}

impl Node {
    pub(super) async fn new(edge: &edge::Edge) -> Self {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        db.set_network(edge.clone());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type User { name: String }",
        )
        .await
        .unwrap();
        let (sync, _events) = SyncCoordinator::new(
            ConnectedPeerTransport::new("local", "connected-not-subscribed")
                .listing_replicators(Vec::new()),
            Arc::new(DefraBlockstore::new(store, true)),
            p2p::network::Network::on(edge.clone()),
            SyncConfig {
                broadcast_wait_deadline: Duration::from_secs(30),
                broadcast_pending_bytes: 1,
                ..SyncConfig::default()
            },
        )
        .await
        .unwrap();
        let sync = Arc::new(sync);
        let broadcaster: Arc<dyn TxnBroadcaster> =
            Arc::new(SyncTxnBroadcaster::new(sync.clone(), None));
        db.set_txn_broadcaster(&broadcaster);
        let registry = Arc::new(DbTransactionRegistry::with_broadcaster(
            db.clone(),
            broadcaster,
        ));
        let runner = QueryRunner::with_arc_registry_and_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
            registry.clone(),
        )
        .with_mutator(Arc::new(BroadcastMutator::new(db.clone(), sync.clone())));
        Self {
            db,
            sync,
            registry,
            runner,
        }
    }

    /// Fills the pending gossip until the returned sender is dropped.
    pub(super) fn fill(&self) -> regolith::sync::UnboundedSender<()> {
        let (hold, held) = regolith::sync::unbounded::<()>();
        self.sync
            .spawn_non_authoritative_broadcast_task("filler", 1, async move {
                let _ = held.recv_async().await;
            })
            .unwrap();
        hold
    }

    pub(super) async fn run(&self, query: &str) -> serde_json::Value {
        let response = self.runner.execute(QueryRequest::new(query)).await;
        assert!(!response.has_errors(), "{query}: {:?}", response.errors);
        response.data.unwrap()
    }

    pub(super) async fn names(&self) -> serde_json::Value {
        self.run("{ User(order: {name: ASC}) { name } }").await["User"].clone()
    }
}

/// #4804: a write was saved and then waited for room, so its client's timeout
/// reported a failure for a write that was on disk.
#[test]
#[mantra_macros::req_test("defra.p2p.announce_backlog")]
fn a_write_that_waits_for_room_is_not_saved_yet() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let node = Node::new(&edge).await;
        node.run(r#"mutation { add_User(input: {name: "Ada"}) { name } }"#)
            .await;
        for (write, after) in [
            (
                r#"mutation { add_User(input: {name: "Bob"}) { name } }"#,
                json!([{ "name": "Ada" }, { "name": "Bob" }]),
            ),
            (
                r#"mutation { add_User(input: [{name: "Cy"}, {name: "Dee"}]) { name } }"#,
                json!([{ "name": "Ada" }, { "name": "Bob" }, { "name": "Cy" }, { "name": "Dee" }]),
            ),
            (
                r#"mutation { update_User(filter: {name: {_eq: "Dee"}}, input: {name: "Eve"}) { name } }"#,
                json!([{ "name": "Ada" }, { "name": "Bob" }, { "name": "Cy" }, { "name": "Eve" }]),
            ),
            (
                r#"mutation { delete_User(filter: {name: {_eq: "Ada"}}) { name } }"#,
                json!([{ "name": "Bob" }, { "name": "Cy" }, { "name": "Eve" }]),
            ),
        ] {
            let before = node.names().await;
            // The writes before this one may still be announced.
            node.sync.room_to_announce().await;
            let hold = node.fill();
            let patience = std::pin::pin!(workers::delay(PATIENCE).unwrap());
            assert!(
                matches!(
                    select(Box::pin(node.run(write)), patience).await,
                    Either::Right(_)
                ),
                "a full budget holds back {write}"
            );
            assert_eq!(node.names().await, before, "abandoned: {write}");

            drop(hold);
            node.run(write).await;
            assert_eq!(node.names().await, after, "with room: {write}");
        }
    })
    .unwrap();
}

/// The same for an explicit transaction: its commit waits before it commits.
#[test]
#[mantra_macros::req_test("defra.p2p.announce_backlog")]
fn a_commit_that_waits_for_room_has_not_committed() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let node = Node::new(&edge).await;
        let txn = node.runner.begin_txn(false).await.unwrap();
        let added = node
            .runner
            .execute_in_txn(
                QueryRequest::new(r#"mutation { add_User(input: {name: "Ada"}) { name } }"#),
                &txn,
            )
            .await;
        assert!(!added.has_errors(), "{:?}", added.errors);

        let hold = node.fill();
        let patience = std::pin::pin!(workers::delay(PATIENCE).unwrap());
        assert!(
            matches!(
                select(Box::pin(node.runner.commit_txn(&txn)), patience).await,
                Either::Right(_)
            ),
            "a full budget holds the commit back"
        );
        drop(hold);
        node.sync.room_to_announce().await;
        assert_eq!(node.names().await, json!([]), "an abandoned commit");

        node.runner.commit_txn(&txn).await.unwrap();
        assert_eq!(node.names().await, json!([{ "name": "Ada" }]));
    })
    .unwrap();
}

/// The idle sweep ended a transaction whose commit was still waiting. It
/// leaves it now, and takes it again once the caller stops waiting.
#[test]
#[mantra_macros::req_test("defra.p2p.announce_backlog")]
fn a_commit_that_waits_for_room_is_not_idle() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let node = Node::new(&edge).await;
        let sweep = || async {
            let swept = node.registry.cleanup_stale_transactions(Duration::ZERO);
            swept.await.unwrap().cleaned
        };
        let add = QueryRequest::new(r#"mutation { add_User(input: {name: "Ada"}) { name } }"#);

        let txn = node.runner.begin_txn(false).await.unwrap();
        let added = node.runner.execute_in_txn(add, &txn).await;
        assert!(!added.has_errors(), "{:?}", added.errors);
        let hold = node.fill();
        let commit = Box::pin(node.runner.commit_txn(&txn));
        // The commit is polled first, so it waits before the sweep runs.
        let Either::Right((swept, commit)) = select(commit, Box::pin(sweep())).await else {
            panic!("a full budget holds the commit back");
        };
        assert_eq!(swept, 0, "a waiting commit is not idle");
        drop(hold);
        commit.await.unwrap();
        assert_eq!(node.names().await, json!([{ "name": "Ada" }]));

        node.sync.room_to_announce().await;
        let abandoned = node.runner.begin_txn(false).await.unwrap();
        // Only a commit with something to announce waits.
        let add = QueryRequest::new(r#"mutation { add_User(input: {name: "Grace"}) { name } }"#);
        let added = node.runner.execute_in_txn(add, &abandoned).await;
        assert!(!added.has_errors(), "{:?}", added.errors);
        let hold = node.fill();
        let commit = Box::pin(node.runner.commit_txn(&abandoned));
        let Either::Right((swept, commit)) = select(commit, Box::pin(sweep())).await else {
            panic!("a full budget holds the commit back");
        };
        assert_eq!(swept, 0);
        drop(commit);
        assert_eq!(sweep().await, 1, "its caller stopped waiting");
        drop(hold);
    })
    .unwrap();
}

/// A schema change may rewrite chunks and announce them, so it waits too.
#[test]
#[mantra_macros::req_test("defra.p2p.announce_backlog")]
fn a_schema_change_that_waits_for_room_is_not_saved_yet() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let node = Node::new(&edge).await;
        let ambient = defra_core::RequestContext::ambient();
        let version = || {
            let users = node.db.get_collection("User").unwrap().unwrap();
            users.version_id().to_string()
        };
        let first = version();
        let patch =
            r#"[{"op": "add", "path": "/User/Fields/-", "value": {"Name": "age", "Kind": "Int"}}]"#;

        let hold = node.fill();
        let patience = std::pin::pin!(workers::delay(PATIENCE).unwrap());
        let patching = Box::pin(node.db.patch_collection(&ambient, patch, None));
        assert!(
            matches!(select(patching, patience).await, Either::Right(_)),
            "a full budget holds the patch back"
        );
        assert_eq!(version(), first, "an abandoned patch");
        drop(hold);
        node.db
            .patch_collection(&ambient, patch, None)
            .await
            .unwrap();
        let second = version();
        assert_ne!(second, first);

        node.sync.room_to_announce().await;
        let hold = node.fill();
        let patience = std::pin::pin!(workers::delay(PATIENCE).unwrap());
        let activating = Box::pin(node.db.set_active_collection_version(&first));
        assert!(
            matches!(select(activating, patience).await, Either::Right(_)),
            "a full budget holds the activation back"
        );
        assert_eq!(version(), second, "an abandoned activation");
        drop(hold);
        node.db.set_active_collection_version(&first).await.unwrap();
        assert_eq!(version(), first);
    })
    .unwrap();
}
