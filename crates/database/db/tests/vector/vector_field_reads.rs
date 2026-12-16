//! A node whose stored value holds no vector is read from its document, and
//! what a store may write is a separate question from what it may read.
//!
//! A reader has to fill such a node in whatever the collection handle it was
//! given says about its history: dropping the node instead would answer a
//! search with fewer candidates than the index holds. Only the writer's
//! permission to leave a vector out depends on the collection's history.

use std::sync::Arc;

use db::index::vector::documents::VectorField;
use db::index::vector::index::LIVE_EPOCH;
use db::index::vector::store::{KvNodeStore, NodeId, VectorNodeStore};
use db::{DbDocMutator, DB};
use document::{Document, NormalValue};
use query::mutator::DocMutator;
use schema::DistanceMetric;
use storage::RegolithStore;

const DIMENSIONS: usize = 4;

#[test]
fn a_node_with_no_vector_is_read_from_its_document_whatever_the_store_may_write() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(DB::new(RegolithStore::open(dir.path()).unwrap()).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            &format!(
                r#"type Notes {{
                    embedding: [Float32!] @index(name: "by_embedding", vector: {{dimensions: {DIMENSIONS}, diskann: {{codesOnly: true}}}})
                }}"#
            ),
        )
        .await
        .unwrap();
        let collection = db.get_collection("Notes").unwrap().unwrap();
        let version = Arc::new(collection.schema().clone());
        let short_id = version.resolved_root_id();
        let desc = collection.schema().indexes[0].clone();

        let stored = vec![3.0_f32, 4.0, 0.0, 0.0];
        let mut txn = db.new_txn(false).await.unwrap();
        txn.make_explicit();
        let mutator = DbDocMutator::new(Arc::clone(&db), txn);
        let mut doc = Document::new(Arc::clone(&version));
        doc.set("embedding", NormalValue::Float32Array(stored.clone()))
            .unwrap();
        mutator.create("Notes", doc).await.unwrap();
        mutator
            .take_txn()
            .await
            .unwrap()
            .force_commit()
            .await
            .unwrap();

        // The index's node for the one document, with the vector left out.
        let txn = db.new_txn(false).await.unwrap();
        let mut view = txn.datastore().unwrap();
        let mut writer = KvNodeStore::new(&mut view, short_id, desc.id, LIVE_EPOCH);
        let mut node = writer
            .get_node(NodeId(1))
            .await
            .unwrap()
            .expect("the document is indexed");
        assert!(!node.vector.is_empty(), "an untrained index keeps vectors");
        node.vector = Vec::new();
        writer.put_node(node).await.unwrap();
        drop(writer);

        let expected = DistanceMetric::Cosine.engine_metric().prepare(&stored);

        // A field built from the pieces: it reads, and it may not write.
        let reader = VectorField::new(collection.collection_id(), collection.crdts(), &desc)
            .expect("a vector index over a field");
        assert!(!reader.drops_vectors());
        let store = KvNodeStore::new(&mut view, short_id, desc.id, LIVE_EPOCH)
            .reading_documents(Some(reader));
        assert!(!store.leaves_vectors_out());
        let read = store.get_node(NodeId(1)).await.unwrap().unwrap();
        assert_eq!(read.vector, expected, "filled in from the document");
        assert!(!read.deleted);
        drop(store);

        // The collection's own field: a root version holds its documents as
        // indexed, so the same store may also write without a vector.
        let writer_field = VectorField::on(&collection, &desc).unwrap();
        assert!(writer_field.drops_vectors());
        let store = KvNodeStore::new(&mut view, short_id, desc.id, LIVE_EPOCH)
            .reading_documents(Some(writer_field));
        assert!(store.leaves_vectors_out());
        assert_eq!(
            store.get_node(NodeId(1)).await.unwrap().unwrap().vector,
            expected
        );
        drop(store);

        // No field at all: nothing to read it from, so the node has no vector.
        let store = KvNodeStore::new(&mut view, short_id, desc.id, LIVE_EPOCH);
        assert!(store
            .get_node(NodeId(1))
            .await
            .unwrap()
            .unwrap()
            .vector
            .is_empty());
        drop(store);
        drop(view);
        txn.discard().unwrap();
    })
    .unwrap();
}
