//! Pending-write limits on a deferred vector index.

use std::sync::Arc;

use db::index::vector::store::{KvNodeStore, VectorNodeStore};
use db::{AutoCommitMutator, LensedAutoCommitFetcher, DB};
use query::mutator::DocMutator;
use query::{QueryExecutor, QueryRequest, QueryRunner};
use storage::RegolithStore;

const COLLECTION: &str = "User";

fn sdl(pending_limit: i64) -> String {
    format!(
        "type User {{ name: String vector: [Float32!] @index(vector: {{dimensions: 3, hnsw: {{metric: COSINE}}, maintenance: DEFERRED, deferred: {{pendingLimit: {pending_limit}}}}}) }}"
    )
}

struct Node {
    db: Arc<DB<RegolithStore>>,
    queries: Arc<dyn QueryExecutor>,
}

impl Node {
    async fn new(pending_limit: i64) -> Self {
        let db = Arc::new(DB::open(RegolithStore::in_memory().unwrap()).await.unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), &sdl(pending_limit))
            .await
            .unwrap();
        let schema = db.require_collection(COLLECTION).unwrap().schema().clone();
        let queries: Arc<dyn QueryExecutor> = Arc::new(
            QueryRunner::new(LensedAutoCommitFetcher::new(Arc::clone(&db)), vec![schema])
                .with_mutator(
                    Arc::new(AutoCommitMutator::new(Arc::clone(&db))) as Arc<dyn DocMutator>
                ),
        );
        Self { db, queries }
    }

    async fn add(&self, name: &str, vector: [f32; 3]) -> query::QueryResponse {
        self.queries
            .execute(QueryRequest::new(format!(
                r#"mutation {{ add_User(input: {{name: "{name}", vector: {vector:?}}}) {{ _docID }} }}"#
            )))
            .await
    }

    async fn add_many(&self, docs: &[(&str, [f32; 3])]) -> query::QueryResponse {
        let inputs = docs
            .iter()
            .map(|(name, vector)| format!(r#"{{name: "{name}", vector: {vector:?}}}"#))
            .collect::<Vec<_>>()
            .join(", ");
        self.queries
            .execute(QueryRequest::new(format!(
                "mutation {{ add_User(input: [{inputs}]) {{ _docID }} }}"
            )))
            .await
    }

    async fn create(&self, name: &str, vector: [f32; 3]) -> String {
        let response = self.add(name, vector).await;
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        response.data.unwrap()["add_User"][0]["_docID"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    async fn update(&self, id: &str, vector: [f32; 3]) {
        let response = self
            .queries
            .execute(QueryRequest::new(format!(
                r#"mutation {{ update_User(docID: "{id}", input: {{vector: {vector:?}}}) {{ _docID }} }}"#
            )))
            .await;
        assert!(response.errors.is_empty(), "{:?}", response.errors);
    }

    fn index(&self) -> (u32, u32) {
        let collection = self.db.require_collection(COLLECTION).unwrap();
        (
            collection.resolved_root_id(),
            collection.schema().indexes[0].id,
        )
    }

    async fn stored(&self) -> (u64, usize) {
        let (short_id, index_id) = self.index();
        let txn = self.db.new_txn(true).await.unwrap();
        let mut view = txn.datastore().unwrap();
        let store = KvNodeStore::new(&mut view, short_id, index_id, 0);
        let mut pending = 0;
        store
            .iterate_aux(b'p', b"", |_, _| {
                pending += 1;
                Ok(())
            })
            .await
            .unwrap();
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

    async fn nearest(&self) -> Vec<String> {
        let response = self
            .queries
            .execute(QueryRequest::new(
                "query { User(order: {_alias: {sim: DESC}}, limit: 2) { name sim: SIMILARITY(vector: {vector: [1, 0, 0]}) } }",
            ))
            .await;
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        response.data.unwrap()["User"]
            .as_array()
            .unwrap()
            .iter()
            .map(|doc| doc["name"].as_str().unwrap().to_owned())
            .collect()
    }
}

#[test]
fn pending_limit_zero_updates_the_graph_inline() {
    workers::block_on(async {
        let node = Node::new(0).await;
        node.create("x", [1.0, 0.0, 0.0]).await;
        assert_eq!(node.stored().await, (0, 1));
    })
    .unwrap();
}

#[test]
fn a_negative_pending_limit_defers_without_bound() {
    workers::block_on(async {
        let node = Node::new(-1).await;
        node.create("x", [1.0, 0.0, 0.0]).await;
        node.create("y", [0.0, 1.0, 0.0]).await;
        assert_eq!(node.stored().await, (2, 0));
        assert_eq!(node.nearest().await, ["x", "y"]);

        let (short_id, index_id) = node.index();
        assert_eq!(
            node.db
                .deferred_drains()
                .backlogs()
                .get(short_id, index_id)
                .pending(),
            2
        );

        node.db.drain_deferred_indexes().await.unwrap();
        assert_eq!(node.stored().await, (0, 2));
        assert_eq!(
            node.db
                .deferred_drains()
                .backlogs()
                .get(short_id, index_id)
                .pending(),
            0
        );
    })
    .unwrap();
}

#[test]
fn a_positive_pending_limit_rejects_a_new_write_at_the_limit() {
    workers::block_on(async {
        let node = Node::new(1).await;
        let first = node.create("first", [1.0, 0.0, 0.0]).await;
        node.update(&first, [0.9, 0.1, 0.0]).await;
        assert_eq!(node.stored().await, (1, 0));

        let response = node.add("second", [0.0, 1.0, 0.0]).await;
        assert_eq!(response.errors.len(), 1);
        assert!(
            response.errors[0].message.contains(
                "deferred vector index pending limit reached. Index: User_vector_ASC, Pending: 1, Limit: 1"
            ),
            "{}",
            response.errors[0].message
        );
        assert_eq!(node.stored().await, (1, 0));

        node.db.drain_deferred_indexes().await.unwrap();
        assert_eq!(node.stored().await, (0, 1));
        node.create("second", [0.0, 1.0, 0.0]).await;
        assert_eq!(node.stored().await, (1, 1));
    })
    .unwrap();
}

#[test]
fn a_positive_pending_limit_rejects_a_batch_at_the_limit() {
    workers::block_on(async {
        let node = Node::new(1).await;
        let response = node
            .add_many(&[
                ("first", [1.0, 0.0, 0.0]),
                ("second", [0.0, 1.0, 0.0]),
            ])
            .await;
        assert_eq!(response.errors.len(), 1);
        assert!(
            response.errors[0].message.contains(
                "deferred vector index pending limit reached. Index: User_vector_ASC, Pending: 1, Limit: 1"
            ),
            "{}",
            response.errors[0].message
        );
        assert_eq!(node.stored().await, (0, 0));
        let (short_id, index_id) = node.index();
        assert_eq!(
            node.db
                .deferred_drains()
                .backlogs()
                .get(short_id, index_id)
                .pending(),
            0
        );
    })
    .unwrap();
}
