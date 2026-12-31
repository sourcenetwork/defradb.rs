//! #4804: which writes wait for room among the pending announcements. A write
//! waits before it is saved; one that will announce nothing does not wait.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use blockstore::Blockstore as _;
use db::merge::merge_handler::DbMergeHandler;
use db::merge::{BroadcastMutator, SyncTxnBroadcaster};
use db::TxnBroadcaster;
use defra_core::merge::{BlockMetadata, MergeHandler};
use defra_core::RequestContext;
use document::{Document, NormalValue};
use futures::future::{select, Either};
use p2p::sync::{SyncConfig, SyncCoordinator};
use query::mutator::DocMutator;
use query::txn::TransactionHandle;
use query::{QueryExecutor, QueryRequest};
use serde_json::json;

use super::broadcast_mutator_broadcast::{Node, PATIENCE};
use super::chunk_definition;
use super::chunk_embedding_switch::{
    composite_head_cid, copy_composite_block, embedded_sdl_for, replicate_composite_block,
    start_embedder,
};
use super::connected_peer::ConnectedPeerTransport;

/// Longer than anything that does not wait for room takes, and shorter than
/// the node's wait for room.
const DEADLINE: Duration = Duration::from_secs(10);

/// `write` is held back: still pending after [`PATIENCE`]. It is abandoned
/// there.
async fn assert_held<F>(write: F, what: &str)
where
    F: Future,
{
    let patience = std::pin::pin!(workers::delay(PATIENCE).unwrap());
    assert!(
        matches!(
            select(std::pin::pin!(write), patience).await,
            Either::Right(_)
        ),
        "a full budget holds back {what}"
    );
}

/// What `write` returns, which must not take a wait for room.
async fn finishes<F>(write: F, what: &str) -> F::Output
where
    F: Future,
{
    let deadline = std::pin::pin!(workers::delay(DEADLINE).unwrap());
    match select(std::pin::pin!(write), deadline).await {
        Either::Left((output, _)) => output,
        Either::Right(_) => panic!("a full budget held back {what}"),
    }
}

fn document(node: &Node, collection: &str, field: &str, value: NormalValue) -> Document {
    let collection = node.db.get_collection(collection).unwrap().unwrap();
    let mut doc = Document::new(collection.schema_arc());
    doc.set(field, value).unwrap();
    doc
}

fn user(node: &Node, name: &str) -> Document {
    document(node, "User", "name", NormalValue::String(name.into()))
}

fn reading(node: &Node, value: i64) -> Document {
    document(node, "Reading", "value", NormalValue::Int(value))
}

fn field(name: &str) -> rapidhash::RapidHashSet<String> {
    std::iter::once(name.to_owned()).collect()
}

#[test]
#[mantra_macros::req_test("defra.p2p.announce_backlog")]
fn each_direct_write_waits_for_room_before_it_is_saved() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let node = Node::new(&edge).await;
        let mutator = BroadcastMutator::new(node.db.clone(), node.sync.clone());
        let ambient = RequestContext::ambient();

        let hold = node.fill();
        assert_held(mutator.create("User", user(&node, "Ada")), "create").await;
        assert_eq!(node.names().await, json!([]), "abandoned create");
        drop(hold);
        let ada = mutator
            .create("User", user(&node, "Ada"))
            .await
            .unwrap()
            .doc_id;

        let pair = || vec![user(&node, "Bob"), user(&node, "Cy")];
        node.sync.room_to_announce().await;
        let hold = node.fill();
        assert_held(mutator.create_many("User", pair()), "create_many").await;
        assert_eq!(node.names().await, json!([{ "name": "Ada" }]));
        drop(hold);
        mutator.create_many("User", pair()).await.unwrap();

        let renamed = |name: &str| {
            let mut doc = user(&node, name);
            doc.set_id(ada.clone());
            doc
        };
        let before = json!([{ "name": "Ada" }, { "name": "Bob" }, { "name": "Cy" }]);
        node.sync.room_to_announce().await;
        let hold = node.fill();
        assert_held(
            mutator.update("User", renamed("Dee"), field("name")),
            "update",
        )
        .await;
        assert_eq!(node.names().await, before, "abandoned update");
        drop(hold);
        mutator
            .update("User", renamed("Dee"), field("name"))
            .await
            .unwrap();

        let expected = mutator.get_for_update("User", &ada).await.unwrap().unwrap();
        let update_if_unchanged = || {
            mutator.update_if_unchanged_as(
                &ambient,
                "User",
                expected.clone(),
                renamed("Eve"),
                field("name"),
            )
        };
        let before = json!([{ "name": "Bob" }, { "name": "Cy" }, { "name": "Dee" }]);
        node.sync.room_to_announce().await;
        let hold = node.fill();
        assert_held(update_if_unchanged(), "update_if_unchanged").await;
        assert_eq!(node.names().await, before, "abandoned update_if_unchanged");
        drop(hold);
        update_if_unchanged().await.unwrap();

        let before = json!([{ "name": "Bob" }, { "name": "Cy" }, { "name": "Eve" }]);
        node.sync.room_to_announce().await;
        let hold = node.fill();
        assert_held(mutator.delete("User", &ada), "delete").await;
        assert_eq!(node.names().await, before, "abandoned delete");
        drop(hold);
        mutator.delete("User", &ada).await.unwrap();
        assert_eq!(
            node.names().await,
            json!([{ "name": "Bob" }, { "name": "Cy" }])
        );
    })
    .unwrap();
}

/// A `@dagless` collection has no blocks to announce.
#[test]
#[mantra_macros::req_test("defra.p2p.announce_backlog")]
fn a_direct_write_to_a_dagless_collection_does_not_wait() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let node = Node::new(&edge).await;
        let ambient = RequestContext::ambient();
        node.db
            .add_collection(&ambient, "type Reading @dagless { value: Int }")
            .await
            .unwrap();
        let mutator = BroadcastMutator::new(node.db.clone(), node.sync.clone());
        let _hold = node.fill();

        let first = finishes(mutator.create("Reading", reading(&node, 1)), "create")
            .await
            .unwrap()
            .doc_id;
        finishes(
            mutator.create_many("Reading", vec![reading(&node, 2)]),
            "create_many",
        )
        .await
        .unwrap();
        let changed = |value: i64| {
            let mut doc = reading(&node, value);
            doc.set_id(first.clone());
            doc
        };
        finishes(
            mutator.update("Reading", changed(3), field("value")),
            "update",
        )
        .await
        .unwrap();
        let expected = mutator
            .get_for_update("Reading", &first)
            .await
            .unwrap()
            .unwrap();
        finishes(
            mutator.update_if_unchanged_as(
                &ambient,
                "Reading",
                expected,
                changed(4),
                field("value"),
            ),
            "update_if_unchanged",
        )
        .await
        .unwrap();
        finishes(mutator.delete("Reading", &first), "delete")
            .await
            .unwrap();
        assert_eq!(
            node.run("{ Reading { value } }").await["Reading"],
            json!([{ "value": 2 }])
        );
    })
    .unwrap();
}

/// A commit waits only if its transaction has something to announce.
#[test]
#[mantra_macros::req_test("defra.p2p.announce_backlog")]
fn a_commit_that_can_announce_nothing_does_not_wait() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let node = Node::new(&edge).await;
        node.db
            .add_collection(
                &RequestContext::ambient(),
                "type Reading @dagless { value: Int }",
            )
            .await
            .unwrap();
        let in_txn = |query: &'static str, readonly: bool| {
            let runner = &node.runner;
            async move {
                let txn = runner.begin_txn(readonly).await.unwrap();
                let response = runner.execute_in_txn(QueryRequest::new(query), &txn).await;
                assert!(!response.has_errors(), "{query}: {:?}", response.errors);
                txn
            }
        };
        let read = "{ User { name } }";
        let readonly = in_txn(read, true).await;
        let wrote_nothing = in_txn(read, false).await;
        let dagless = in_txn(
            r#"mutation { add_Reading(input: {value: 1}) { value } }"#,
            false,
        )
        .await;
        let unknown = in_txn(read, false).await;
        node.runner.discard_txn(&unknown).await.unwrap();
        let writing = in_txn(
            r#"mutation { add_User(input: {name: "Ada"}) { name } }"#,
            false,
        )
        .await;

        let hold = node.fill();
        for (txn, what) in [
            (&readonly, "a read-only commit"),
            (&wrote_nothing, "a commit that wrote nothing"),
            (&dagless, "a commit that wrote only a @dagless collection"),
        ] {
            finishes(node.runner.commit_txn(txn), what).await.unwrap();
        }
        finishes(node.runner.commit_txn(&unknown), "an unknown transaction")
            .await
            .unwrap_err();
        assert_held(node.runner.commit_txn(&writing), "a commit after a write").await;
        drop(hold);
        node.runner.commit_txn(&writing).await.unwrap();
        assert_eq!(node.names().await, json!([{ "name": "Ada" }]));
    })
    .unwrap();
}

/// Runs one statement in `txn` that creates `name`, then fails on a second
/// create of the same document.
async fn add_then_fail(node: &Node, txn: &TransactionHandle, name: &str) {
    let statement = format!(
        r#"mutation {{
            first: add_User(input: {{name: "{name}"}}) {{ name }}
            second: add_User(input: {{name: "{name}"}}) {{ name }}
        }}"#
    );
    let response = node
        .runner
        .execute_in_txn(QueryRequest::new(statement), txn)
        .await;
    assert!(response.has_errors(), "the second create is refused");
}

/// A failed statement is rolled back with what it would have announced.
#[test]
#[mantra_macros::req_test("defra.p2p.announce_backlog")]
fn a_commit_after_a_failed_write_does_not_wait() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let node = Node::new(&edge).await;
        let txn = node.runner.begin_txn(false).await.unwrap();
        add_then_fail(&node, &txn, "Ada").await;

        let _hold = node.fill();
        finishes(
            node.runner.commit_txn(&txn),
            "a commit whose only write was rolled back",
        )
        .await
        .unwrap();
        assert_eq!(node.names().await, json!([]));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.p2p.announce_backlog")]
fn a_commit_still_waits_for_a_write_before_a_failed_one() {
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
        add_then_fail(&node, &txn, "Bob").await;

        let hold = node.fill();
        assert_held(
            node.runner.commit_txn(&txn),
            "a commit after a kept and a failed write",
        )
        .await;
        assert_eq!(node.names().await, json!([]));
        drop(hold);
        node.runner.commit_txn(&txn).await.unwrap();
        assert_eq!(node.names().await, json!([{ "name": "Ada" }]));
    })
    .unwrap();
}

/// A late chunk replacement ends its first attempt to fetch an embedding, then
/// waits for room before the next one. The budget fills while the provider is
/// answering, so only that second wait can hold the merge back.
#[test]
#[mantra_macros::req_test("defra.p2p.announce_backlog")]
fn a_merge_run_again_for_an_input_waits_for_room() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let armed = Arc::new(AtomicBool::new(false));
        let coordinator: Arc<regolith::sync::OnceCell<Arc<SyncCoordinator>>> = Arc::default();
        let (filled, holds) = regolith::sync::unbounded::<regolith::sync::UnboundedSender<()>>();
        let server = {
            let armed = Arc::clone(&armed);
            let coordinator = Arc::clone(&coordinator);
            start_embedder(move || {
                if armed.swap(false, Ordering::SeqCst) {
                    let (hold, held) = regolith::sync::unbounded::<()>();
                    coordinator
                        .get()
                        .unwrap()
                        .spawn_non_authoritative_broadcast_task("filler", 1, async move {
                            let _ = held.recv_async().await;
                        })
                        .unwrap();
                    assert!(filled.try_send(hold).is_ok());
                }
            })
        };
        let sdl = embedded_sdl_for(&server.url());
        let ambient = RequestContext::ambient();
        let author = chunk_definition::node();
        let created = author.db.add_collection(&ambient, &sdl).await.unwrap();
        let peer = chunk_definition::node();
        peer.db.set_network(edge.clone());
        peer.db.add_collection(&ambient, &sdl).await.unwrap();

        let (sync, _events) = SyncCoordinator::new(
            ConnectedPeerTransport::new("local", "connected-not-subscribed")
                .listing_replicators(Vec::new()),
            peer.blockstore.clone(),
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
        assert!(coordinator.set(Arc::clone(&sync)).is_ok());
        let broadcaster: Arc<dyn TxnBroadcaster> =
            Arc::new(SyncTxnBroadcaster::new(sync.clone(), None));
        peer.db.set_txn_broadcaster(&broadcaster);

        // The peer moves to another embedding model, so a chunk the author
        // made under the first one is embedded again when it arrives.
        let patch = format!(
            r#"[
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Provider","value":"ollama"}},
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Model","value":"m2"}},
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/URL","value":"{}"}},
                {{"op":"replace","path":"/Article__body_chunk/Indexes/1/KindDescription/Dimensions","value":2}}
            ]"#,
            server.url()
        );
        peer.db
            .patch_collection(&ambient, &patch, None)
            .await
            .unwrap();

        let collection_id = |name: &str| {
            let found = created.iter().find(|c| c.name == name).unwrap();
            found.collection_id.clone()
        };
        let articles = author.db.get_collection("Article").unwrap().unwrap();
        let mut parent = Document::new(articles.schema_arc());
        parent
            .set("body", NormalValue::String("A late paragraph.".into()))
            .unwrap();
        let parent_id = db::AutoCommitMutator::new(author.db.clone())
            .create("Article", parent)
            .await
            .unwrap()
            .doc_id
            .to_string();
        let parent_cid = composite_head_cid(&author, &parent_id).await;
        let chunk_ids = |node: &chunk_definition::Node| {
            let db = node.db.clone();
            async move {
                let txn = db.new_txn(true).await.unwrap();
                let chunks = db.get_collection("Article__body_chunk").unwrap().unwrap();
                chunks
                    .get_all_with_datastore(
                        &txn.datastore().unwrap(),
                        &txn.systemstore().unwrap(),
                    )
                    .await
                    .unwrap()
                    .iter()
                    .map(|chunk| chunk.id().unwrap().to_string())
                    .collect::<Vec<_>>()
            }
        };
        let chunk_cid = composite_head_cid(&author, &chunk_ids(&author).await[0]).await;
        assert!(
            replicate_composite_block(&author, &peer, &parent_cid, &collection_id("Article"))
                .await
                .is_merged()
        );

        let bytes = copy_composite_block(&author, &peer, &chunk_cid).await;
        assert!(peer.blockstore.get(&chunk_cid).await.unwrap().is_some());
        let chunk_collection = collection_id("Article__body_chunk");
        let handler = DbMergeHandler::new(peer.db.clone(), peer.blockstore.clone());
        sync.room_to_announce().await;
        armed.store(true, Ordering::SeqCst);
        let merge = Box::pin(handler.handle_block(
            &chunk_cid,
            &bytes,
            BlockMetadata::normal("", &chunk_collection, "peer-did", Some("peer"), false),
        ));
        // The provider was asked, and the merge then queued for room.
        let waiting = Box::pin(async {
            let hold = holds.recv_async().await.unwrap();
            while sync.sync_status().await.non_authoritative_broadcast_waiting == 0 {
                workers::yield_now().await;
            }
            hold
        });
        let Either::Right((hold, merge)) =
            finishes(select(merge, waiting), "the provider or the merge's wait").await
        else {
            panic!("a full budget holds back the merge's next attempt");
        };
        assert_eq!(chunk_ids(&peer).await, Vec::<String>::new());
        drop(hold);
        assert!(finishes(merge, "the merge").await.unwrap().is_merged());
        assert_eq!(chunk_ids(&peer).await.len(), 1);
    })
    .unwrap();
}
