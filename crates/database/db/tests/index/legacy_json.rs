//! Index maintenance on a stored JSON CRDT that can no longer be expanded.

use std::sync::Arc;

use crdt::stored::StoredDocument;
use db::index::{manager::IndexType, Error, IndexManager};
use db::{AutoCommitMutator, DB};
use defra_core::json_crdt::{Frontier, JsonEdit, JsonOp, MAX_JSON_PATH_DEPTH};
use document::{DocID, Document, JsonLeafValue, JsonPath, JsonScalarValue, NormalValue};
use query::DocMutator;
use serde_json::json;
use storage::index::{IndexEntry, IndexIterator};
use storage::RegolithStore;

mod replica;

const FOREIGN_KEY: &[u8] = b"/i/pk/legacy";

/// A pre-values position may name both another document's keys under
/// this prefix and a key outside the index entirely.
async fn install_whole_keys(db: &DB, index: &IndexType, doc: u64) {
    use storage::corekv::{IterOptions, Iterator as _};
    use storage::keys::{index_position_key, IndexDataStoreKey};

    let root = db.require_collection("Note").unwrap().resolved_root_id();
    let id = index.description().id;
    let txn = db.new_txn(false).await.unwrap();
    {
        let store = txn.datastore().unwrap();
        let prefix = IndexDataStoreKey::index_prefix(root, id);
        let mut scan = store
            .iterator(IterOptions::new().with_prefix(prefix).with_keys_only(true))
            .await
            .unwrap();
        let mut record = Vec::new();
        let mut append = |key: &[u8]| {
            record.extend_from_slice(&u32::try_from(key.len()).unwrap().to_be_bytes());
            record.extend_from_slice(key);
        };
        while let Some(entry) = scan.next().await.unwrap() {
            append(&entry.key);
        }
        scan.close().await.unwrap();
        append(FOREIGN_KEY);
        store.set(FOREIGN_KEY, b"preserve").await.unwrap();
        store
            .set(&index_position_key(root, id, doc), &record)
            .await
            .unwrap();
    }
    txn.commit().await.unwrap();
}

async fn entries(db: &DB, index: &IndexType) -> Vec<IndexEntry> {
    let txn = db.new_txn(true).await.unwrap();
    scan_entries(index.scan(&txn.datastore().unwrap(), false).await.unwrap()).await
}

async fn scan_entries(mut scan: impl IndexIterator) -> Vec<IndexEntry> {
    let mut rows = Vec::new();
    while let Some(entry) = scan.next().await.unwrap() {
        rows.push(entry);
    }
    scan.close().await.unwrap();
    rows
}

fn assert_entries(rows: &[IndexEntry], expected: &[IndexEntry]) {
    assert_eq!(rows.len(), expected.len());
    for row in expected {
        assert!(rows.contains(row), "missing {row:?} in {rows:?}");
    }
}

// Install a pre-limit edit and index its original value, including the
// deferred position record, without passing through today's admission.
async fn make_legacy(db: &Arc<DB>, manager: &IndexManager, id: &DocID) -> u64 {
    let collection = db.require_collection("Note").unwrap();
    let mut projection = AutoCommitMutator::new(db.clone())
        .get_for_update("Note", id)
        .await
        .unwrap()
        .unwrap();
    let txn = db.new_txn(false).await.unwrap();
    let short_id = db::docid::map::get_doc_short_id(
        &txn.systemstore().unwrap(),
        collection.resolved_root_id(),
        &id.to_string(),
    )
    .await
    .unwrap()
    .unwrap();
    {
        let store = txn.datastore().unwrap();
        let key = collection.doc_key(short_id);
        let bytes = store.get(&key).await.unwrap().unwrap();
        let mut stored = StoredDocument::decode(&bytes).unwrap();
        let meta = stored
            .fields
            .values_mut()
            .find(|f| f.name == "meta")
            .unwrap();
        let mut frontier = Frontier::decode(&meta.value).unwrap();
        let op = JsonOp {
            path: vec!["deep".to_owned(); MAX_JSON_PATH_DEPTH + 1],
            edit: JsonEdit::Set(json!(9)),
        };
        let delta = frontier.local_delta(std::slice::from_ref(&op), &[7; 32], 2);
        frontier.compose(delta);
        meta.priority = 2;
        meta.value = frontier.encode().unwrap();
        store.set(&key, &stored.encode().unwrap()).await.unwrap();

        let Some(NormalValue::Json(mut value)) = projection.get("meta").cloned() else {
            panic!("the original value is JSON");
        };
        let mut leaf = &mut value;
        for segment in op.path {
            leaf = &mut leaf[segment];
        }
        *leaf = json!(9);
        projection.load("meta".into(), NormalValue::Json(value));
        manager
            .on_document_create(&store, &projection, short_id, collection.schema())
            .await
            .unwrap();
    }
    txn.commit().await.unwrap();
    short_id
}

#[test]
#[mantra_macros::req_test("defra.mutation.json_depth")]
fn replacing_opaque_json_moves_only_its_unique_entries() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            r#"type Note { meta: JSON @crdt(type: "json") @index(unique: true) }"#,
        )
        .await
        .unwrap();
        let collection = db.require_collection("Note").unwrap();
        let schema = collection.schema();
        let root = collection.resolved_root_id();
        let manager = IndexManager::from_collection(root, schema, &crdt::Crdts::default()).unwrap();
        let desc = &schema.indexes[0];
        let index = manager.get_index(&desc.name).unwrap();
        let note = |meta| {
            let mut doc = Document::new(collection.schema_arc());
            doc.set("meta", NormalValue::Json(meta)).unwrap();
            doc
        };
        let writer = AutoCommitMutator::new(db.clone());
        let id = writer
            .create("Note", note(json!({"n": 1, "tags": []})))
            .await
            .unwrap()
            .doc_id;
        writer
            .create("Note", note(json!({"n": 2, "tags": []})))
            .await
            .unwrap();

        let short_id = make_legacy(&db, &manager, &id).await;

        let legacy = writer.get_for_update("Note", &id).await.unwrap().unwrap();
        assert!(matches!(
            manager.extract_index_values(&legacy, desc, schema),
            Err(Error::Document(document::Error::StoredJsonTooDeep))
        ));
        let replace = |n| {
            let mut doc = note(json!({"n": n}));
            doc.set_id(id.clone());
            writer.update("Note", doc, ["meta".to_owned()].into_iter().collect())
        };
        let mut expected = entries(&db, index).await;
        assert!(matches!(
            replace(2).await,
            Err(query::QueryError::UniqueViolation(_))
        ));
        assert_eq!(entries(&db, index).await, expected);

        replace(3).await.unwrap();
        expected.retain(|entry| entry.doc_short_id != short_id);
        let new_leaf = JsonLeafValue::new(
            JsonPath::new().append_property("n"),
            JsonScalarValue::Number(3.0),
        );
        expected.push(IndexEntry::single(
            short_id,
            NormalValue::JsonLeaf(new_leaf),
        ));
        let actual = entries(&db, index).await;
        assert_entries(&actual, &expected);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.mutation.json_depth")]
fn an_unrelated_update_carries_opaque_index_leaves_until_delete() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            r#"type Note
               @index(name: "by_pair", unique: true, includes: [{field: "name"}, {field: "meta"}])
               @index(name: "by_leaf", includes: [{field: "meta"}, {field: "name"}]) {
                name: String
                meta: JSON @crdt(type: "json") @index(name: "by_meta", unique: true)
            }"#,
        )
        .await
        .unwrap();
        let collection = db.require_collection("Note").unwrap();
        let schema = collection.schema();
        let manager = IndexManager::from_collection(
            collection.resolved_root_id(),
            schema,
            &crdt::Crdts::default(),
        )
        .unwrap();
        let writer = AutoCommitMutator::new(db.clone());
        let mut ids = Vec::new();
        for n in [1, 2] {
            let doc = Document::from_json_str(
                &json!({"name":"old","meta":{"n":n,"tags":[]}}).to_string(),
                collection.schema_arc(),
            )
            .unwrap();
            ids.push(writer.create("Note", doc).await.unwrap().doc_id);
        }
        let id = &ids[0];
        let short_id = make_legacy(&db, &manager, id).await;
        let old = writer.get_for_update("Note", id).await.unwrap().unwrap();
        assert!(matches!(
            old.get("meta"),
            Some(NormalValue::UnrenderableJson(_))
        ));
        let meta = manager.get_index("by_meta").unwrap();
        let pair = manager.get_index("by_pair").unwrap();
        let deferred = manager.get_index("by_leaf").unwrap();
        install_whole_keys(&db, deferred, short_id).await;
        let original = entries(&db, meta).await;
        let mut moved = entries(&db, pair).await;
        assert_eq!(
            moved
                .iter()
                .filter(|row| row.doc_short_id == short_id)
                .count(),
            3
        );
        for row in &mut moved {
            if row.doc_short_id == short_id {
                // A schema-blind range scan decodes strings as bytes.
                row.values[0] = NormalValue::Bytes(b"new".to_vec());
            }
        }
        let mut new = old.clone();
        new.set("name", NormalValue::String("new".into())).unwrap();

        // The old keys are not a projection of a different frontier.
        {
            let txn = db.new_txn(false).await.unwrap();
            let mut changed = new.clone();
            changed.load(
                "meta".into(),
                NormalValue::UnrenderableJson(Arc::from([1u8])),
            );
            assert!(matches!(
                manager
                    .on_document_update(&txn.datastore().unwrap(), &old, &changed, short_id, schema)
                    .await,
                Err(Error::Document(document::Error::StoredJsonTooDeep))
            ));
            txn.discard().unwrap();
        }

        // Full-document writers, including replication, see the opaque
        // bytes on both sides. Inspect each attempt before rolling it back.
        for merge in [false, true] {
            let txn = db.new_txn(false).await.unwrap();
            {
                let store = txn.datastore().unwrap();
                if merge {
                    assert!(manager
                        .on_document_update_merge(
                            &store,
                            &txn.systemstore().unwrap(),
                            &old,
                            &new,
                            short_id,
                            schema
                        )
                        .await
                        .unwrap()
                        .is_empty());
                } else {
                    manager
                        .on_document_update(&store, &old, &new, short_id, schema)
                        .await
                        .unwrap();
                }
                for (index, expected) in [(meta, &original), (pair, &moved)] {
                    let rows = scan_entries(index.scan(&store, false).await.unwrap()).await;
                    assert_entries(&rows, expected);
                }
            }
            txn.discard().unwrap();
        }

        writer
            .update("Note", new, ["name".to_owned()].into_iter().collect())
            .await
            .unwrap();
        let updated = writer.get_for_update("Note", id).await.unwrap().unwrap();
        assert_eq!(updated.get("meta"), old.get("meta"));
        assert_eq!(entries(&db, meta).await, original);
        assert_entries(&entries(&db, pair).await, &moved);

        // The deferred index has the opposite column order. The read
        // overlay and the eventual stored entries must agree.
        for row in &mut moved {
            row.values.swap(0, 1);
        }
        {
            let txn = db.new_txn(true).await.unwrap();
            let store = txn.datastore().unwrap();
            let read = manager
                .read_index(
                    &store,
                    &txn.systemstore().unwrap(),
                    None,
                    &collection,
                    "by_leaf",
                )
                .await
                .unwrap()
                .unwrap();
            let rows = scan_entries(read.scan(&store, false).await.unwrap()).await;
            assert_entries(&rows, &moved);
        }
        db.drain_deferred_indexes().await.unwrap();
        assert_entries(&entries(&db, deferred).await, &moved);
        {
            let txn = db.new_txn(true).await.unwrap();
            let store = txn.datastore().unwrap();
            assert_eq!(
                store.get(FOREIGN_KEY).await.unwrap().unwrap().as_ref(),
                b"preserve"
            );
        }

        writer.delete("Note", id).await.unwrap();
        db.drain_deferred_indexes().await.unwrap();
        for index in [meta, pair, deferred] {
            let rows = entries(&db, index).await;
            assert_eq!(rows.len(), 2);
            assert!(rows.iter().all(|row| row.doc_short_id != short_id));
        }
    })
    .unwrap();
}
