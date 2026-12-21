//! Native writes can supply integers that float registers round.

use std::sync::Arc;

use db::index::IndexManager;
use db::write::autocommit::batch::BatchMutator;
use db::{AutoCommitMutator, DbDocMutator, DB};
use document::{DocID, Document, NormalValue};
use query::mutator::{DocMutator, MutationBatchController};
use rapidhash::RapidHashSet;
use storage::index::IndexIterator;
use storage::RegolithStore;

async fn patch_and_repeat(mutator: &dyn DocMutator, id: &DocID, input: i64, expected: f32) {
    let wide = if input == 0 { 0 } else { (1_i64 << 53) + input };
    let expected_wide = wide as f64;
    for changes in [1, 0] {
        let mut doc = mutator.get_for_update("Sample", id).await.unwrap().unwrap();
        doc.set("score", NormalValue::Int(input)).unwrap();
        doc.set("wide", NormalValue::Int(wide)).unwrap();
        doc.set("xs", NormalValue::IntArray(vec![input])).unwrap();
        doc.set("ys", NormalValue::IntArray(vec![wide])).unwrap();
        let fields =
            RapidHashSet::from_iter(["score".into(), "wide".into(), "xs".into(), "ys".into()]);
        let result = mutator.update("Sample", doc, fields).await.unwrap();
        assert_eq!(result.fields_modified, 4 * changes);
        if changes == 0 {
            assert!(result.commit_cid.is_none());
        }
        let stored = mutator.get_for_update("Sample", id).await.unwrap().unwrap();
        for doc in [&result.document, &stored] {
            let Some(NormalValue::Float32(score)) = doc.get("score") else {
                panic!("expected a Float32 score, got {:?}", doc.get("score"));
            };
            assert_eq!(score.to_bits(), expected.to_bits());
            assert_eq!(doc.id(), Some(id));
            let Some(NormalValue::Float64(value)) = doc.get("wide") else {
                panic!("expected a Float64, got {:?}", doc.get("wide"));
            };
            assert_eq!(value.to_bits(), expected_wide.to_bits());
            assert_eq!(
                doc.get("xs"),
                Some(&NormalValue::NillableFloat32ElementArray(vec![Some(
                    expected
                )]))
            );
            assert_eq!(
                doc.get("ys"),
                Some(&NormalValue::Float64Array(vec![expected_wide]))
            );
        }
    }
}

#[test]
fn float_patch_returns_the_stored_vote_and_skips_repeats_in_each_transaction() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type Sample { score: Float32 wide: Float64 xs: [Float32] ys: [Float64!] }",
        )
        .await
        .unwrap();
        let auto = AutoCommitMutator::new(db.clone());
        let mut doc = Document::new(db.require_collection("Sample").unwrap().schema_arc());
        doc.set("score", NormalValue::Float32(-0.0)).unwrap();
        doc.set("wide", NormalValue::Float64(-0.0)).unwrap();
        doc.set("xs", NormalValue::Float32Array(vec![-0.0]))
            .unwrap();
        doc.set("ys", NormalValue::Float64Array(vec![-0.0]))
            .unwrap();
        let id = auto.create("Sample", doc).await.unwrap().doc_id;

        // Integer zero votes for +0.0, distinct from the stored -0.0.
        patch_and_repeat(&auto, &id, 0, 0.0).await;
        patch_and_repeat(&auto, &id, 16_777_217, 16_777_216.0).await;

        let txn = DbDocMutator::new(db.clone(), db.new_txn(false).await.unwrap());
        patch_and_repeat(&txn, &id, 16_777_219, 16_777_220.0).await;
        txn.take_txn().await.unwrap().commit().await.unwrap();

        let batch = BatchMutator::new(db.clone(), Arc::new(db.new_txn(false).await.unwrap())).await;
        patch_and_repeat(&batch, &id, 16_777_223, 16_777_224.0).await;
        batch.commit().await.unwrap();
    })
    .unwrap();
}

async fn assert_indexed(db: &DB, manager: &IndexManager, id: &DocID, expected: f32) -> Document {
    let collection = db.require_collection("Sample").unwrap();
    let txn = db.new_txn(true).await.unwrap();
    let datastore = txn.datastore().unwrap();
    let short_id = collection
        .resolve_doc_short_id(&txn.systemstore().unwrap(), id)
        .await
        .unwrap()
        .unwrap();
    let doc = collection
        .get_with_datastore(&datastore, short_id, id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(doc.get("score"), Some(&NormalValue::Float32(expected)));

    let index = manager.get_index("by_score").unwrap();
    let key = [NormalValue::Int(7), NormalValue::Float32(expected)];
    let mut exact = index.get(&datastore, &key).await.unwrap();
    let entries = exact.collect_all().await.unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].doc_short_id, short_id);
    let mut scan = index.scan(&datastore, false).await.unwrap();
    assert_eq!(scan.collect_all().await.unwrap().len(), 1, "stale key");
    doc
}

#[test]
fn composite_key_tracks_the_stored_float_on_create_patch_replace_and_delete() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            r#"type Sample @index(name: "by_score", includes: [{field: "group"}, {field: "score"}]) {
                group: Int
                score: Float32
                note: String
            }"#,
        )
        .await
        .unwrap();
        let collection = db.require_collection("Sample").unwrap();
        let manager = IndexManager::from_collection(
            collection.resolved_root_id(),
            collection.schema(),
            &crdt::Crdts::default(),
        )
        .unwrap();
        let mut doc = Document::new(collection.schema_arc());
        doc.set("group", NormalValue::Int(7)).unwrap();
        doc.set("score", NormalValue::Int(16_777_217)).unwrap();
        let id = AutoCommitMutator::new(db.clone())
            .create("Sample", doc)
            .await
            .unwrap()
            .doc_id;
        let mut patch = assert_indexed(&db, &manager, &id, 16_777_216.0).await;

        // The caller's other component is stale and not part of the patch.
        patch.set("group", NormalValue::Int(9)).unwrap();
        patch.set("score", NormalValue::Int(16_777_219)).unwrap();
        let note = NormalValue::String("outside the index".into());
        patch.set("note", note.clone()).unwrap();
        let mutator = DbDocMutator::new(db.clone(), db.new_txn(false).await.unwrap());
        let result = mutator
            .update(
                "Sample",
                patch,
                RapidHashSet::from_iter(["score".into(), "note".into()]),
            )
            .await
            .unwrap();
        assert_eq!(result.document.get("note"), Some(&note));
        assert_eq!(
            result.document.get("score"),
            Some(&NormalValue::Float32(16_777_220.0))
        );
        mutator.take_txn().await.unwrap().commit().await.unwrap();
        let mut replacement = assert_indexed(&db, &manager, &id, 16_777_220.0).await;

        replacement
            .set("score", NormalValue::Int(16_777_223))
            .unwrap();
        let txn = db.new_txn(false).await.unwrap();
        let short_id = collection
            .resolve_doc_short_id(&txn.systemstore().unwrap(), &id)
            .await
            .unwrap()
            .unwrap();
        collection
            .update_with_indexes(&txn.datastore().unwrap(), &replacement, short_id, &manager)
            .await
            .unwrap();
        txn.commit().await.unwrap();
        assert_indexed(&db, &manager, &id, 16_777_224.0).await;

        let txn = db.new_txn(false).await.unwrap();
        let datastore = txn.datastore().unwrap();
        assert!(collection
            .delete_with_indexes(&datastore, &id, short_id, &manager)
            .await
            .unwrap());
        let index = manager.get_index("by_score").unwrap();
        let mut scan = index.scan(&datastore, false).await.unwrap();
        assert!(scan.collect_all().await.unwrap().is_empty());
    })
    .unwrap();
}
