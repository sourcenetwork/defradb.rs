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

/// Whether a cosine vector has a direction is judged on the values a document
/// holds, by the write and by this read alike. `[x, x, 0, 0]` with
/// `x = 7.071067811865476e-16` has a squared norm of 1.0000000000000003e-30 in
/// `f64`, past the threshold, and one of 9.999999321486576e-31 once narrowed to
/// `f32`, under it. The write indexes it, so the read may not call its node a
/// tombstone.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_codes_only")]
fn a_vector_at_the_edge_of_f32_is_read_as_the_write_indexed_it() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(DB::new(RegolithStore::open(dir.path()).unwrap()).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            &format!(
                r#"type Notes {{
                    embedding: [Float64!] @index(name: "by_embedding", vector: {{dimensions: {DIMENSIONS}, diskann: {{codesOnly: true}}}})
                }}"#
            ),
        )
        .await
        .unwrap();
        let collection = db.get_collection("Notes").unwrap().unwrap();
        let version = Arc::new(collection.schema().clone());
        let short_id = version.resolved_root_id();
        let desc = collection.schema().indexes[0].clone();

        let x = 7.071067811865476e-16_f64;
        let stored = vec![x, x, 0.0, 0.0];
        let mut txn = db.new_txn(false).await.unwrap();
        txn.make_explicit();
        let mutator = DbDocMutator::new(Arc::clone(&db), txn);
        let mut doc = Document::new(Arc::clone(&version));
        doc.set("embedding", NormalValue::Float64Array(stored.clone()))
            .unwrap();
        mutator.create("Notes", doc).await.unwrap();
        mutator
            .take_txn()
            .await
            .unwrap()
            .force_commit()
            .await
            .unwrap();

        let txn = db.new_txn(false).await.unwrap();
        let mut view = txn.datastore().unwrap();
        let mut writer = KvNodeStore::new(&mut view, short_id, desc.id, LIVE_EPOCH);
        let mut node = writer
            .get_node(NodeId(1))
            .await
            .unwrap()
            .expect("the write indexed the document");
        assert!(!node.vector.is_empty(), "the write kept its vector");
        node.vector = Vec::new();
        writer.put_node(node).await.unwrap();
        drop(writer);

        let expected = DistanceMetric::Cosine.engine_metric().prepare(&stored);
        let reader = VectorField::new(collection.collection_id(), collection.crdts(), &desc)
            .expect("a vector index over a field");
        let store = KvNodeStore::new(&mut view, short_id, desc.id, LIVE_EPOCH)
            .reading_documents(Some(reader));
        let read = store.get_node(NodeId(1)).await.unwrap().unwrap();
        assert!(!read.deleted, "the node the write stored read as deleted");
        assert_eq!(read.vector, expected);
        drop(store);
        drop(view);
        txn.discard().unwrap();
    })
    .unwrap();
}

/// A JSON field holds a numeric array as JSON, and a write indexes it as the
/// vector it holds, so a node with no vector of its own must read it back the
/// same way. `[3, 4.5, 0, 0]` mixes an integer with a float, so it is stored
/// as `Json` rather than as a float array. Read as no vector, the node would
/// be a tombstone and the document would drop out of every search.
#[test]
#[mantra_macros::req_test("defra.index.vector.json")]
fn a_node_over_a_json_field_is_read_from_the_numeric_array_its_document_holds() {
    use db::AutoCommitMutator;
    use schema::{
        DiskAnnParams, IndexKind, IndexedFieldDescription, VectorAlgorithm, VectorIndexDescription,
    };

    workers::block_on(async {
        let db = Arc::new(DB::open(RegolithStore::in_memory().unwrap()).await.unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type Notes { embedding: JSON }",
        )
        .await
        .unwrap();
        let desc = db
            .create_index(
                "Notes",
                Some("by_embedding"),
                vec![IndexedFieldDescription {
                    name: "embedding".into(),
                    descending: false,
                }],
                IndexKind::Vector(VectorIndexDescription {
                    algorithm: VectorAlgorithm::DiskAnn,
                    metric: DistanceMetric::Cosine,
                    dimensions: DIMENSIONS as u32,
                    hnsw: None,
                    ivfpq: None,
                    ivfflat: None,
                    ssg: None,
                    diskann: Some(DiskAnnParams {
                        m: 2,
                        codes_only: true,
                        ..Default::default()
                    }),
                    maintenance: Default::default(),
                    deferred: None,
                }),
            )
            .await
            .unwrap();
        let collection = db.require_collection("Notes").unwrap();

        let mutator = AutoCommitMutator::new(Arc::clone(&db));
        let mut doc = Document::new(collection.schema_arc());
        doc.set(
            "embedding",
            NormalValue::Json(serde_json::json!([3, 4.5, 0.0, 0.0])),
        )
        .unwrap();
        mutator.create("Notes", doc).await.unwrap();

        let txn = db.new_txn(false).await.unwrap();
        let mut view = txn.datastore().unwrap();
        let short_id = collection.resolved_root_id();
        let mut writer = KvNodeStore::new(&mut view, short_id, desc.id, LIVE_EPOCH);
        let mut ids = Vec::new();
        writer
            .iterate_nodes(&mut |node| {
                ids.push(node.id);
                Ok(())
            })
            .await
            .unwrap();
        let [id] = ids[..] else {
            panic!("the one document is the one node, got {ids:?}");
        };
        let mut node = writer
            .get_node(id)
            .await
            .unwrap()
            .expect("the document is indexed");
        assert!(!node.vector.is_empty(), "an untrained index keeps vectors");
        node.vector = Vec::new();
        writer.put_node(node).await.unwrap();
        drop(writer);

        let reader = VectorField::new(collection.collection_id(), collection.crdts(), &desc)
            .expect("a vector index over a field");
        let store = KvNodeStore::new(&mut view, short_id, desc.id, LIVE_EPOCH)
            .reading_documents(Some(reader));
        let read = store.get_node(id).await.unwrap().unwrap();
        assert_eq!(
            read.vector,
            DistanceMetric::Cosine
                .engine_metric()
                .prepare(&[3.0_f32, 4.5, 0.0, 0.0]),
            "filled in from the JSON array"
        );
        assert!(!read.deleted);
        drop(store);
        drop(view);
        txn.discard().unwrap();
    })
    .unwrap();
}
