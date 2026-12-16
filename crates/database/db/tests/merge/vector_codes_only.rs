//! A peer's writes into a trained DiskANN index land as codes-only nodes, as a
//! local write does (`defra.index.vector.diskann_codes_only`).

use std::sync::Arc;

use blockstore::{Blockstore as _, DefraBlockstore};
use db::database::DB;
use db::index::vector::codec::decode_node;
use db::index::vector::engine::diskann::TRAIN_THRESHOLD;
use db::index::vector::index::LIVE_EPOCH;
use db::merge::merge_handler::DbMergeHandler;
use db::AutoCommitMutator;
use defra_core::block::Block;
use defra_core::merge::{BlockMetadata, MergeHandler};
use document::{DocID, Document, NormalValue};
use query::mutator::DocMutator;
use rapidhash::{HashSetExt, RapidHashSet};
use storage::corekv::{IterOptions, Key};
use storage::keys::datastore::VectorIndexKey;
use storage::RegolithStore;

const SDL: &str =
    "type Note { embedding: [Float32!] @index(vector: {dimensions: 64, diskann: {m: 2, codesOnly: true}}) }";

struct Node {
    db: Arc<DB>,
    blockstore: Arc<DefraBlockstore>,
    handler: DbMergeHandler<DefraBlockstore>,
    mutator: AutoCommitMutator,
}

/// A vector whose direction depends on `i`, so no two documents tie.
fn vector(i: usize) -> Vec<f32> {
    (0..64)
        .map(|j| ((i * 31 + j * 17) as f32 * 0.37).sin() + (i % 7) as f32 * 0.01)
        .collect()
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

    fn note(&self, vector: Vec<f32>) -> Document {
        let notes = self.db.get_collection("Note").unwrap().unwrap();
        let mut doc = Document::new(notes.schema_arc());
        doc.set("embedding", NormalValue::Float32Array(vector))
            .unwrap();
        doc
    }

    async fn create(&self, vector: Vec<f32>) -> (DocID, cid::Cid) {
        let created = self
            .mutator
            .create("Note", self.note(vector))
            .await
            .unwrap();
        (created.doc_id, created.commit_cid.unwrap())
    }

    async fn update(&self, id: &DocID, vector: Vec<f32>) -> cid::Cid {
        let mut doc = self.note(vector);
        doc.set_id(id.clone());
        let mut fields = RapidHashSet::new();
        fields.insert("embedding".to_owned());
        self.mutator
            .update("Note", doc, fields)
            .await
            .unwrap()
            .commit_cid
            .unwrap()
    }

    async fn delete(&self, id: &DocID) -> cid::Cid {
        self.mutator
            .delete("Note", id)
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
        let notes = self.db.get_collection("Note").unwrap().unwrap();
        let outcome = self
            .handler
            .handle_block(
                cid,
                &bytes,
                BlockMetadata::normal(
                    &doc_id.to_string(),
                    notes.collection_id(),
                    "did:key:z6MkReplicatedVectorWriter",
                    Some("peer"),
                    false,
                ),
            )
            .await
            .unwrap();
        assert!(outcome.is_merged(), "{outcome:?}");
    }

    /// `(nodes, nodes holding a vector)` of the note index.
    async fn nodes(&self) -> (usize, usize) {
        let notes = self.db.get_collection("Note").unwrap().unwrap();
        let index_id = notes.schema().indexes[0].id;
        let txn = self.db.new_txn(true).await.unwrap();
        let data = txn.datastore().unwrap();
        let prefix =
            VectorIndexKey::node_prefix(notes.resolved_root_id(), index_id, LIVE_EPOCH).bytes();
        let mut iter = data
            .iterator(IterOptions::new().with_prefix(prefix))
            .await
            .unwrap();
        let (mut nodes, mut with_vector) = (0, 0);
        while let Some(pair) = iter.next().await.unwrap() {
            nodes += 1;
            with_vector += usize::from(!decode_node(&pair.value).unwrap().vector.is_empty());
        }
        iter.close().await.unwrap();
        drop(data);
        txn.force_discard().unwrap();
        (nodes, with_vector)
    }
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_codes_only")]
fn a_peers_create_update_and_delete_leave_no_vector_in_a_trained_index() {
    workers::block_on(async {
        let author = Node::new().await;
        let receiver = Node::new().await;
        for i in 0..TRAIN_THRESHOLD as usize + 20 {
            receiver.create(vector(i)).await;
        }
        let (nodes, with_vector) = receiver.nodes().await;
        assert!(nodes > 0);
        assert_eq!(
            with_vector, 0,
            "the receiver's own writes trained it codes-only"
        );

        let mut landed = Vec::new();
        for i in 0..5 {
            let (id, created) = author.create(vector(5_000 + i)).await;
            receiver.merge_from(&author, &created, &id).await;
            landed.push(id);
        }
        let updated = author.update(&landed[1], vector(6_000)).await;
        receiver.merge_from(&author, &updated, &landed[1]).await;
        let deleted = author.delete(&landed[2]).await;
        receiver.merge_from(&author, &deleted, &landed[2]).await;

        let (after, with_vector) = receiver.nodes().await;
        assert!(after >= nodes + 5, "the peer's documents reached the index");
        assert_eq!(
            with_vector, 0,
            "peer writes left vectors in {with_vector} of {after} nodes"
        );
    })
    .unwrap();
}
