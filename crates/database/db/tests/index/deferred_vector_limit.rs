//! `deferred: {pendingLimit: N}` on a deferred vector index: zero writes
//! inline, a negative limit defers without bound, and a positive limit is a
//! soft limit read from the stored pending set, so nothing is reserved that a
//! rollback, an abort or a restart could leave behind
//! (`proofs/tla/DeferredVectorPendingLimit.tla`).

use std::sync::Arc;

use db::index::vector::index::LIVE_EPOCH;
use db::index::vector::pending::{count_pending, PENDING_LIMIT};
use db::index::vector::store::{KvNodeStore, VectorNodeStore};
use db::DB;
use db::{AutoCommitMutator, DbCollectionProvider, DbTransactionRegistry, LensedAutoCommitFetcher};
use query::mutator::DocMutator;
use query::{QueryExecutor, QueryRequest, QueryResponse, QueryRunner, TransactionHandle};
use storage::corekv::Store;
use storage::RegolithStore;

const COLLECTION: &str = "User";

fn sdl(pending_limit: i64) -> String {
    format!(
        "type User {{ name: String vector: [Float32!] @index(vector: {{dimensions: 3, hnsw: {{metric: COSINE}}, maintenance: DEFERRED, deferred: {{pendingLimit: {pending_limit}}}}}) }}"
    )
}

fn refusal(limit: u64) -> String {
    format!("deferred vector index pending limit reached. Index: User_vector_ASC, Limit: {limit}")
}

type Runner =
    QueryRunner<LensedAutoCommitFetcher<RegolithStore>, DbTransactionRegistry<RegolithStore>>;

struct Node {
    db: Arc<DB<RegolithStore>>,
    runner: Runner,
}

impl Node {
    async fn new(pending_limit: i64) -> Self {
        Self::on(RegolithStore::in_memory().unwrap(), Some(pending_limit)).await
    }

    async fn on(store: RegolithStore, pending_limit: Option<i64>) -> Self {
        let db = Arc::new(DB::open(store).await.unwrap());
        if let Some(limit) = pending_limit {
            db.add_collection(&defra_core::RequestContext::ambient(), &sdl(limit))
                .await
                .unwrap();
        }
        let runner = QueryRunner::with_arc_registry_and_provider(
            LensedAutoCommitFetcher::new(Arc::clone(&db)),
            DbCollectionProvider::new_arc(Arc::clone(&db)),
            Arc::new(DbTransactionRegistry::new(Arc::clone(&db))),
        )
        .with_mutator(Arc::new(AutoCommitMutator::new(Arc::clone(&db))) as Arc<dyn DocMutator>);
        Self { db, runner }
    }

    fn add_request(docs: &[(&str, [f32; 3])]) -> QueryRequest {
        let inputs = docs
            .iter()
            .map(|(name, vector)| format!(r#"{{name: "{name}", vector: {vector:?}}}"#))
            .collect::<Vec<_>>()
            .join(", ");
        QueryRequest::new(format!(
            "mutation {{ add_User(input: [{inputs}]) {{ _docID }} }}"
        ))
    }

    async fn add(&self, docs: &[(&str, [f32; 3])]) -> QueryResponse {
        self.runner.execute(Self::add_request(docs)).await
    }

    async fn add_in(&self, txn: &TransactionHandle, docs: &[(&str, [f32; 3])]) -> QueryResponse {
        self.runner
            .execute_in_txn(Self::add_request(docs), txn)
            .await
    }

    async fn create(&self, name: &str, vector: [f32; 3]) -> String {
        let response = self.add(&[(name, vector)]).await;
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        response.data.unwrap()["add_User"][0]["_docID"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    async fn run(&self, request: &str) -> serde_json::Value {
        let response = self.runner.execute(QueryRequest::new(request)).await;
        assert!(
            response.errors.is_empty(),
            "{request}: {:?}",
            response.errors
        );
        response.data.unwrap()
    }

    async fn names(&self) -> Vec<String> {
        let data = self
            .run("query { User(order: {name: ASC}) { name } }")
            .await;
        data["User"]
            .as_array()
            .unwrap()
            .iter()
            .map(|doc| doc["name"].as_str().unwrap().to_owned())
            .collect()
    }

    /// The names nearest `[1, 0, 0]`, nearest first, through the index.
    async fn nearest(&self, limit: usize) -> Vec<String> {
        let data = self
            .run(&format!(
                "query {{ User(order: {{_alias: {{sim: DESC}}}}, limit: {limit}) {{ name sim: SIMILARITY(vector: {{vector: [1, 0, 0]}}) }} }}"
            ))
            .await;
        data["User"]
            .as_array()
            .unwrap()
            .iter()
            .map(|doc| doc["name"].as_str().unwrap().to_owned())
            .collect()
    }

    fn index(&self) -> (u32, u32) {
        let collection = self.db.require_collection(COLLECTION).unwrap();
        (
            collection.resolved_root_id(),
            collection.schema().indexes[0].id,
        )
    }

    /// Pending entries and live graph nodes, read on a snapshot.
    async fn stored(&self) -> (u64, usize) {
        let (short_id, index_id) = self.index();
        let txn = self.db.new_txn(true).await.unwrap();
        let mut view = txn.datastore().unwrap();
        let store = KvNodeStore::new(&mut view, short_id, index_id, LIVE_EPOCH);
        let pending = count_pending(&store).await.unwrap();
        let mut nodes = 0;
        store
            .iterate_nodes(|_| {
                nodes += 1;
                Ok(())
            })
            .await
            .unwrap();
        (pending, nodes)
    }

    /// The index listing's `Execution.Pending`.
    async fn listed_pending(&self) -> Option<u64> {
        let listings = self
            .db
            .list_indexes_as(&defra_core::RequestContext::ambient(), Some(COLLECTION))
            .await
            .unwrap();
        listings[0].indexes[0].1.pending
    }

    async fn drain(&self) {
        self.db.drain_deferred_indexes().await.unwrap();
    }
}

fn assert_refused(response: &QueryResponse, limit: u64) {
    assert_eq!(response.errors.len(), 1, "{:?}", response.errors);
    assert!(
        response.errors[0].message.contains(&refusal(limit)),
        "{}",
        response.errors[0].message
    );
}

#[test]
fn a_zero_pending_limit_updates_the_graph_inline() {
    workers::block_on(async {
        let node = Node::new(0).await;
        node.create("x", [1.0, 0.0, 0.0]).await;
        assert_eq!(node.stored().await, (0, 1), "nothing is left pending");
    })
    .unwrap();
}

#[test]
fn a_negative_pending_limit_defers_past_gos_fixed_limit() {
    workers::block_on(async {
        let node = Node::new(-1).await;
        let (short_id, index_id) = node.index();
        node.db
            .vector_backlogs()
            .get(short_id, index_id)
            .add(PENDING_LIMIT);
        node.create("x", [1.0, 0.0, 0.0]).await;
        assert_eq!(
            node.stored().await,
            (1, 0),
            "an index without a limit defers where Go's default would go inline"
        );
    })
    .unwrap();
}

#[test]
fn a_positive_pending_limit_refuses_a_new_document_until_the_drain_makes_room() {
    workers::block_on(async {
        let node = Node::new(1).await;
        node.create("first", [1.0, 0.0, 0.0]).await;
        assert_eq!(node.listed_pending().await, Some(1));

        let refused = node.add(&[("second", [0.0, 1.0, 0.0])]).await;
        assert_refused(&refused, 1);
        assert_eq!(node.stored().await, (1, 0), "the refusal wrote nothing");
        assert_eq!(node.names().await, ["first"], "nor the document");

        node.drain().await;
        assert_eq!(node.stored().await, (0, 1));
        assert_eq!(node.listed_pending().await, Some(0));
        node.create("second", [0.0, 1.0, 0.0]).await;
        assert_eq!(node.stored().await, (1, 1));
        assert_eq!(node.listed_pending().await, Some(1));
    })
    .unwrap();
}

#[test]
fn a_pending_document_is_replaced_at_the_limit() {
    workers::block_on(async {
        let node = Node::new(1).await;
        node.create("first", [0.0, 1.0, 0.0]).await;
        let second_refused = node.add(&[("second", [0.0, 0.0, 1.0])]).await;
        assert_refused(&second_refused, 1);

        let first = node.run(r#"query { User(filter: {name: {_eq: "first"}}) { _docID } }"#).await
            ["User"][0]["_docID"]
            .as_str()
            .unwrap()
            .to_owned();
        node.run(&format!(
            r#"mutation {{ update_User(docID: "{first}", input: {{vector: [1, 0, 0]}}) {{ _docID }} }}"#
        ))
        .await;
        assert_eq!(node.stored().await, (1, 0), "the update replaced its entry");
        assert_eq!(node.nearest(1).await, ["first"]);

        node.run(&format!(
            r#"mutation {{ delete_User(docID: ["{first}"]) {{ _docID }} }}"#
        ))
        .await;
        assert_eq!(node.stored().await, (1, 0), "so did the delete");
        assert!(node.names().await.is_empty());
    })
    .unwrap();
}

#[test]
fn a_batch_past_the_limit_is_refused_whole() {
    workers::block_on(async {
        let node = Node::new(1).await;
        let refused = node
            .add(&[("first", [1.0, 0.0, 0.0]), ("second", [0.0, 1.0, 0.0])])
            .await;
        assert_refused(&refused, 1);
        assert_eq!(node.stored().await, (0, 0));
        assert!(node.names().await.is_empty());
        node.create("third", [1.0, 0.0, 0.0]).await;
        assert_eq!(node.stored().await, (1, 0), "the refusal reserved nothing");
    })
    .unwrap();
}

/// A statement that fails in an explicit transaction rolls back to its
/// savepoint: its pending entries go with it, so the transaction's later
/// statements and other writers see the count it had before.
#[test]
fn a_rolled_back_statement_leaves_the_count_unchanged() {
    workers::block_on(async {
        let node = Node::new(1).await;
        let txn = node.runner.begin_txn(false).await.unwrap();
        let refused = node
            .add_in(
                &txn,
                &[("first", [1.0, 0.0, 0.0]), ("second", [0.0, 1.0, 0.0])],
            )
            .await;
        assert_refused(&refused, 1);

        let kept = node.add_in(&txn, &[("third", [1.0, 0.0, 0.0])]).await;
        assert!(kept.errors.is_empty(), "{:?}", kept.errors);
        let over = node.add_in(&txn, &[("fourth", [0.0, 1.0, 0.0])]).await;
        assert_refused(&over, 1);
        node.runner.commit_txn(&txn).await.unwrap();

        assert_eq!(node.stored().await, (1, 0));
        assert_eq!(node.names().await, ["third"]);
        assert_refused(&node.add(&[("fifth", [0.0, 0.0, 1.0])]).await, 1);
        node.drain().await;
        node.create("fifth", [0.0, 0.0, 1.0]).await;
    })
    .unwrap();
}

/// A discarded transaction leaves nothing pending, and a node that opens
/// again counts only what is stored.
#[test]
fn an_abort_and_a_reopen_leave_no_count() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        {
            let node = Node::on(RegolithStore::open(dir.path()).unwrap(), Some(1)).await;
            let txn = node.runner.begin_txn(false).await.unwrap();
            let added = node.add_in(&txn, &[("discarded", [1.0, 0.0, 0.0])]).await;
            assert!(added.errors.is_empty(), "{:?}", added.errors);
            node.runner.discard_txn(&txn).await.unwrap();
            assert_eq!(node.stored().await, (0, 0));
            node.db.close().await.unwrap();
        }
        let node = Node::on(RegolithStore::open(dir.path()).unwrap(), None).await;
        assert_eq!(node.stored().await, (0, 0));
        node.create("after", [1.0, 0.0, 0.0]).await;
        assert_eq!(node.stored().await, (1, 0));
        assert_eq!(node.listed_pending().await, Some(1));
    })
    .unwrap();
}

/// Writers that run at once do not see each other's entries: the limit is
/// soft, and the set may pass it by what they added. Once they commit, the
/// next new document is refused.
#[test]
fn concurrent_writers_overshoot_by_what_they_add_and_no_further() {
    workers::block_on(async {
        let node = Node::new(1).await;
        let one = node.runner.begin_txn(false).await.unwrap();
        let two = node.runner.begin_txn(false).await.unwrap();
        for (txn, name) in [(&one, "one"), (&two, "two")] {
            let added = node.add_in(txn, &[(name, [1.0, 0.0, 0.0])]).await;
            assert!(added.errors.is_empty(), "{:?}", added.errors);
        }
        node.runner.commit_txn(&one).await.unwrap();
        node.runner.commit_txn(&two).await.unwrap();
        assert_eq!(node.stored().await, (2, 0));
        assert_eq!(node.listed_pending().await, Some(2));
        assert_refused(&node.add(&[("three", [0.0, 1.0, 0.0])]).await, 1);
    })
    .unwrap();
}

/// Admission reads validate nothing, so writers under a positive limit
/// conflict no more than writers without one.
#[test]
fn admission_adds_no_conflict() {
    workers::block_on(async {
        let node = Node::new(100).await;
        let conflicts = |db: &DB<RegolithStore>| {
            db.store()
                .transaction_stats_handle()
                .expect("regolith reports its transaction statistics")
                .snapshot()
                .conflicts
        };
        let before = conflicts(&node.db);
        let writes = (0..8).map(|i| {
            let node = &node;
            async move {
                node.create(&format!("d{i}"), [1.0, i as f32 / 10.0, 0.0])
                    .await
            }
        });
        futures::future::join_all(writes).await;
        assert_eq!(conflicts(&node.db), before);
        assert_eq!(node.stored().await, (8, 0));
    })
    .unwrap();
}

/// A document without a vector is in neither the graph nor the pending set,
/// so deleting it writes nothing and takes no room.
#[test]
fn deleting_a_document_without_a_vector_takes_no_room() {
    workers::block_on(async {
        let node = Node::new(1).await;
        let id = node
            .run(r#"mutation { add_User(input: {name: "bare"}) { _docID } }"#)
            .await["add_User"][0]["_docID"]
            .as_str()
            .unwrap()
            .to_owned();
        node.run(&format!(
            r#"mutation {{ delete_User(docID: ["{id}"]) {{ _docID }} }}"#
        ))
        .await;
        assert_eq!(node.stored().await, (0, 0));
        node.create("x", [1.0, 0.0, 0.0]).await;
        assert_eq!(node.stored().await, (1, 0));
    })
    .unwrap();
}

/// A zero vector under cosine is a value `save` does not index, so the
/// document is in neither the graph nor the pending set, and deleting it at
/// the limit writes nothing and is not refused.
#[test]
fn deleting_a_document_whose_vector_is_not_indexed_takes_no_room() {
    workers::block_on(async {
        let node = Node::new(1).await;
        let zero = node.create("zero", [0.0, 0.0, 0.0]).await;
        assert_eq!(node.stored().await, (0, 0), "a zero vector is not indexed");
        node.create("x", [1.0, 0.0, 0.0]).await;
        node.run(&format!(
            r#"mutation {{ delete_User(docID: ["{zero}"]) {{ _docID }} }}"#
        ))
        .await;
        assert_eq!(node.stored().await, (1, 0));
        assert_eq!(node.names().await, ["x"]);
    })
    .unwrap();
}

/// A transaction whose snapshot still shows entries the drain has since
/// applied cannot bring them back as replacements: each replacement writes
/// inside the range its admission scanned, and the drain's newer delete
/// fails the commit, so the set stays within what writers running at once
/// could add.
#[test]
fn a_replacement_from_a_stale_snapshot_conflicts_with_the_drain() {
    workers::block_on(async {
        let node = Node::new(1).await;
        let one = node.runner.begin_txn(false).await.unwrap();
        let two = node.runner.begin_txn(false).await.unwrap();
        let mut ids = Vec::new();
        for (txn, name) in [(&one, "a"), (&two, "b")] {
            let added = node.add_in(txn, &[(name, [1.0, 0.0, 0.0])]).await;
            assert!(added.errors.is_empty(), "{:?}", added.errors);
            ids.push(
                added.data.unwrap()["add_User"][0]["_docID"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
            );
        }
        node.runner.commit_txn(&one).await.unwrap();
        node.runner.commit_txn(&two).await.unwrap();
        assert_eq!(node.stored().await, (2, 0));

        let stale = node.runner.begin_txn(false).await.unwrap();
        let seen = node
            .runner
            .execute_in_txn(QueryRequest::new("query { User { name } }"), &stale)
            .await;
        assert!(seen.errors.is_empty(), "{:?}", seen.errors);
        node.drain().await;
        node.create("c", [0.0, 1.0, 0.0]).await;
        assert_eq!(node.stored().await, (1, 2));

        for id in &ids {
            let replaced = node
                .runner
                .execute_in_txn(
                    QueryRequest::new(format!(
                        r#"mutation {{ update_User(docID: "{id}", input: {{vector: [0, 0, 1]}}) {{ _docID }} }}"#
                    )),
                    &stale,
                )
                .await;
            assert!(replaced.errors.is_empty(), "{:?}", replaced.errors);
        }
        let committed = node.runner.commit_txn(&stale).await;
        assert!(
            committed
                .as_ref()
                .is_err_and(|error| error.to_string().contains("lost to a newer delete")),
            "{committed:?}: the drain took the entries the replacements wrote over"
        );
        assert_eq!(node.stored().await, (1, 2), "nothing came back");
    })
    .unwrap();
}
