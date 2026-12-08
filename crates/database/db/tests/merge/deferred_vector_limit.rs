//! A deferred vector index's positive `pendingLimit` bounds this node's own
//! writers only: a peer's create, update or delete merges at the limit and
//! leaves its pending entry, so replication never stalls on the limit
//! (`proofs/tla/DeferredVectorPendingLimit.tla`).

use std::sync::Arc;

use blockstore::{Blockstore as _, DefraBlockstore};
use db::database::DB;
use db::index::vector::index::LIVE_EPOCH;
use db::index::vector::pending::count_pending;
use db::index::vector::store::KvNodeStore;
use db::merge::merge_handler::DbMergeHandler;
use db::AutoCommitMutator;
use defra_core::block::Block;
use defra_core::merge::{BlockMetadata, MergeHandler};
use document::{DocID, Document, NormalValue};
use query::mutator::DocMutator;
use rapidhash::{HashSetExt, RapidHashSet};
use storage::RegolithStore;

const SDL: &str = "type User { name: String vector: [Float32!] @index(vector: {dimensions: 3, hnsw: {metric: COSINE}, maintenance: DEFERRED, deferred: {pendingLimit: 1}}) }";

struct Node {
    db: Arc<DB<RegolithStore>>,
    blockstore: Arc<DefraBlockstore<RegolithStore>>,
    handler: DbMergeHandler<RegolithStore, DefraBlockstore<RegolithStore>>,
    mutator: AutoCommitMutator<RegolithStore>,
}

impl Node {
    async fn new() -> Self {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), SDL)
            .await
            .unwrap();
        let blockstore = Arc::new(DefraBlockstore::new(store, false));
        Self {
            handler: DbMergeHandler::new(db.clone(), blockstore.clone()),
            mutator: AutoCommitMutator::new(Arc::clone(&db)),
            db,
            blockstore,
        }
    }

    fn user(&self, name: &str, vector: [f32; 3]) -> Document {
        let users = self.db.get_collection("User").unwrap().unwrap();
        let mut doc = Document::new(users.schema_arc());
        doc.set("name", NormalValue::String(name.into())).unwrap();
        doc.set("vector", NormalValue::Float32Array(vector.to_vec()))
            .unwrap();
        doc
    }

    /// A local create, which the limit governs.
    async fn create(&self, name: &str, vector: [f32; 3]) -> query::Result<(DocID, cid::Cid)> {
        let created = self.mutator.create("User", self.user(name, vector)).await?;
        Ok((created.doc_id, created.commit_cid.unwrap()))
    }

    async fn update(&self, id: &DocID, name: &str, vector: [f32; 3]) -> cid::Cid {
        let mut doc = self.user(name, vector);
        doc.set_id(id.clone());
        let mut fields = RapidHashSet::new();
        fields.insert("vector".to_owned());
        self.mutator
            .update("User", doc, fields)
            .await
            .unwrap()
            .commit_cid
            .unwrap()
    }

    /// Hands this node the block `cid` of `from` as a peer's write.
    async fn merge_from(&self, from: &Node, cid: &cid::Cid, doc_id: &DocID) {
        let bytes = from.blockstore.get(cid).await.unwrap().unwrap();
        for link in Block::from_dag_cbor(&bytes).unwrap().links.iter().flatten() {
            let data = from.blockstore.get(&link.link).await.unwrap().unwrap();
            self.blockstore.put(&link.link, &data).await.unwrap();
        }
        self.blockstore.put(cid, &bytes).await.unwrap();
        let users = self.db.get_collection("User").unwrap().unwrap();
        let outcome = self
            .handler
            .handle_block(
                cid,
                &bytes,
                BlockMetadata::normal(
                    &doc_id.to_string(),
                    users.collection_id(),
                    "did:key:z6MkReplicatedVectorWriter",
                    Some("peer"),
                    false,
                ),
            )
            .await
            .expect("a replicated write is not refused at the limit");
        assert!(outcome.is_merged(), "{outcome:?}");
    }

    async fn pending(&self) -> u64 {
        let users = self.db.get_collection("User").unwrap().unwrap();
        let index_id = users.schema().indexes[0].id;
        let txn = self.db.new_txn(true).await.unwrap();
        let mut view = txn.datastore().unwrap();
        let store = KvNodeStore::new(&mut view, users.resolved_root_id(), index_id, LIVE_EPOCH);
        count_pending(&store).await.unwrap()
    }

    async fn vector_of(&self, id: &DocID) -> Option<NormalValue> {
        let users = self.db.get_collection("User").unwrap().unwrap();
        let txn = self.db.new_txn(true).await.unwrap();
        let doc = users
            .get_by_doc_id(&txn.datastore().unwrap(), &txn.systemstore().unwrap(), id)
            .await
            .unwrap();
        txn.force_discard().unwrap();
        doc.and_then(|doc| doc.get("vector").cloned())
    }
}

#[test]
fn a_replicated_create_and_update_land_at_the_limit() {
    workers::block_on(async {
        let author = Node::new().await;
        let receiver = Node::new().await;

        receiver.create("local", [0.0, 1.0, 0.0]).await.unwrap();
        assert_eq!(receiver.pending().await, 1, "the receiver is at its limit");
        assert!(
            receiver.create("refused", [0.0, 0.0, 1.0]).await.is_err(),
            "a local create at the limit is refused"
        );

        let (remote, created) = author.create("remote", [1.0, 0.0, 0.0]).await.unwrap();
        receiver.merge_from(&author, &created, &remote).await;
        assert_eq!(
            receiver.vector_of(&remote).await,
            Some(NormalValue::Float32Array(vec![1.0, 0.0, 0.0]))
        );
        assert_eq!(receiver.pending().await, 2, "the merge left its entry");

        receiver.db.drain_deferred_indexes().await.unwrap();
        receiver.create("again", [0.0, 1.0, 0.0]).await.unwrap();
        assert_eq!(receiver.pending().await, 1, "at the limit again");

        let updated = author.update(&remote, "remote", [0.0, 0.0, 1.0]).await;
        receiver.merge_from(&author, &updated, &remote).await;
        assert_eq!(
            receiver.vector_of(&remote).await,
            Some(NormalValue::Float32Array(vec![0.0, 0.0, 1.0]))
        );
        assert_eq!(receiver.pending().await, 2, "the update left its entry");
    })
    .unwrap();
}
