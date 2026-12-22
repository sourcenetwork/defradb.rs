//! Formats 5–7 rebuild ordered JSON indexes, replacing native keys with JSON
//! leaves and adding missing empty-array entries. Older stores rebuild all indexes.

use std::sync::Arc;

use db::definition::migration::format::{CURRENT_INDEX_FORMAT, INDEX_FORMAT_KEY};
use db::AutoCommitMutator;
use document::{Document, NormalValue};
use query::DocMutator;
use storage::corekv::{IterOptions, Iterator as _};
use storage::encoding::json::{JSON_EMPTY_ARRAY, JSON_EMPTY_ARRAY_DESC, JSON_PATH_END};
use storage::keys::IndexDataStoreKey;
use storage::RegolithStore;

const SDL: &str = r#"type Profiles {
    count: Int @index(name: "counts")
    custom: JSON @index(name: "customs")
    descending: JSON @index(name: "descending", direction: DESC)
}"#;

fn is_marker_entry(key: &[u8], marker: u8) -> bool {
    key.windows(3)
        .any(|window| window == [0x01, JSON_PATH_END, marker])
}

fn marker_count(keys: &[Vec<u8>], marker: u8) -> usize {
    keys.iter()
        .filter(|key| is_marker_entry(key, marker))
        .count()
}

async fn index_keys(db: &db::DB, prefix: &[u8]) -> Vec<Vec<u8>> {
    let txn = db.new_txn(true).await.unwrap();
    let data = txn.datastore().unwrap();
    let mut iter = data
        .iterator(IterOptions::new().with_prefix(prefix.to_vec()))
        .await
        .unwrap();
    let mut keys = Vec::new();
    while let Some(entry) = iter.next().await.unwrap() {
        keys.push(entry.key.to_vec());
    }
    iter.close().await.unwrap();
    keys
}

#[test]
#[mantra_macros::req_test("defra.index.json.matches-scan")]
fn opening_replaces_native_json_keys_even_among_leaf_keys() {
    use db::index::vector::index::LIVE_EPOCH;
    use storage::keys::datastore::{vector_epoch_prefix, IndexedField};

    workers::block_on(async {
        for stored in [6u32, 7] {
            let store = RegolithStore::in_memory().unwrap();
            let db = Arc::new(db::DB::open(store.clone()).await.unwrap());
            db.add_collection(
                &defra_core::RequestContext::ambient(),
                "type Profiles {
                    custom: JSON @index
                    embedding: JSON @index(vector: {dimensions: 3})
                }",
            )
            .await
            .unwrap();
            let collection = db.require_collection("Profiles").unwrap();
            let root = collection.resolved_root_id();
            let [first, second] = collection.get_indexes() else {
                panic!("expected one ordered and one vector index");
            };
            let (ordered, vector) = if first.is_ordered() {
                (first, second)
            } else {
                (second, first)
            };
            let prefix = IndexDataStoreKey::index_prefix(root, ordered.id);
            let mut marker = vector_epoch_prefix(root, vector.id, LIVE_EPOCH);
            marker.extend_from_slice(b"marker");

            let mut doc = Document::new(collection.schema_arc());
            doc.set("custom", NormalValue::Json(serde_json::json!(1.5)))
                .unwrap();
            let id = AutoCommitMutator::new(db.clone())
                .create("Profiles", doc)
                .await
                .unwrap()
                .doc_id;
            let leaves = index_keys(&db, &prefix).await;
            assert_eq!(leaves.len(), 1);
            let txn = db.new_txn(false).await.unwrap();
            let system = txn.systemstore().unwrap();
            let short_id = collection
                .resolve_doc_short_id(&system, &id)
                .await
                .unwrap()
                .unwrap();
            let native = IndexDataStoreKey::with_doc_short_id(
                root,
                ordered.id,
                vec![IndexedField::ascending(NormalValue::Float64(1.5))],
                short_id,
            )
            .try_bytes()
            .unwrap();
            assert_ne!(native, leaves[0]);
            let data = txn.datastore().unwrap();
            if stored == 6 {
                data.delete(&leaves[0]).await.unwrap();
            }
            data.set(&native, &[]).await.unwrap();
            data.set(&marker, b"kept").await.unwrap();
            system
                .set(INDEX_FORMAT_KEY, &stored.to_be_bytes())
                .await
                .unwrap();
            drop(data);
            drop(system);
            txn.commit().await.unwrap();
            drop(collection);
            drop(db);

            let db = Arc::new(db::DB::open(store).await.unwrap());
            assert_eq!(
                db.stored_index_format().await.unwrap(),
                Some(CURRENT_INDEX_FORMAT)
            );
            assert_eq!(index_keys(&db, &prefix).await, leaves);
            assert_eq!(index_keys(&db, &marker).await, [marker]);
            AutoCommitMutator::new(db.clone())
                .delete("Profiles", &id)
                .await
                .unwrap();
            assert!(index_keys(&db, &prefix).await.is_empty());
        }
    })
    .unwrap()
}

#[test]
fn a_format_5_store_rebuilds_only_its_json_indexes() {
    rebuilds_json_indexes_stamped(5, false);
}

#[test]
fn a_format_4_store_rebuilds_every_index() {
    rebuilds_json_indexes_stamped(4, true);
}

/// Opens a store stamped `stored` whose JSON index lacks its empty-array
/// entry and whose count index lost its entries; `every` says whether the
/// count index comes back too.
fn rebuilds_json_indexes_stamped(stored: u32, every: bool) {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = Arc::new(db::DB::open(store.clone()).await.unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), SDL)
            .await
            .unwrap();
        let collection = db.require_collection("Profiles").unwrap();
        let prefix_of = |name: &str| {
            let index = collection
                .schema()
                .indexes
                .iter()
                .find(|index| index.name == name)
                .unwrap();
            IndexDataStoreKey::index_prefix(collection.resolved_root_id(), index.id)
        };
        let (counts, customs, descending) = (
            prefix_of("counts"),
            prefix_of("customs"),
            prefix_of("descending"),
        );
        let mut doc = Document::new(collection.schema().clone());
        doc.set("count", NormalValue::Int(42)).unwrap();
        doc.set(
            "custom",
            NormalValue::Json(serde_json::json!({ "a": [], "b": 1 })),
        )
        .unwrap();
        doc.set(
            "descending",
            NormalValue::Json(serde_json::json!({ "a": [] })),
        )
        .unwrap();
        AutoCommitMutator::new(db.clone())
            .create("Profiles", doc)
            .await
            .unwrap();
        let written = index_keys(&db, &customs).await;
        let written_descending = index_keys(&db, &descending).await;
        assert_eq!(marker_count(&written, JSON_EMPTY_ARRAY), 1);
        assert_eq!(marker_count(&written_descending, JSON_EMPTY_ARRAY_DESC), 1);

        // Leave the store as format `stored` wrote it, without the marker, and drop
        // the count entry to see that its index is not rebuilt.
        let txn = db.new_txn(false).await.unwrap();
        let data = txn.datastore().unwrap();
        for key in written
            .iter()
            .filter(|key| is_marker_entry(key, JSON_EMPTY_ARRAY))
            .chain(
                written_descending
                    .iter()
                    .filter(|key| is_marker_entry(key, JSON_EMPTY_ARRAY_DESC)),
            )
        {
            data.delete(key).await.unwrap();
        }
        for key in index_keys(&db, &counts).await {
            data.delete(&key).await.unwrap();
        }
        txn.systemstore()
            .unwrap()
            .set(INDEX_FORMAT_KEY, &stored.to_be_bytes())
            .await
            .unwrap();
        drop(data);
        txn.commit().await.unwrap();
        drop(collection);
        drop(db);

        let db = db::DB::open(store.clone()).await.unwrap();
        assert_eq!(
            db.stored_index_format().await.unwrap(),
            Some(CURRENT_INDEX_FORMAT)
        );
        let rebuilt = index_keys(&db, &customs).await;
        let rebuilt_descending = index_keys(&db, &descending).await;
        assert_eq!(rebuilt.len(), written.len());
        assert_eq!(marker_count(&rebuilt, JSON_EMPTY_ARRAY), 1);
        assert_eq!(marker_count(&rebuilt_descending, JSON_EMPTY_ARRAY_DESC), 1);
        assert_eq!(index_keys(&db, &counts).await.is_empty(), !every);

        // A current-format store must not send JSON indexes through the rebuild
        // again: remove their markers and check the second open leaves them out.
        let collection = db.require_collection("Profiles").unwrap();
        let mut markers_to_delete = Vec::new();
        for (name, marker) in [
            ("customs", JSON_EMPTY_ARRAY),
            ("descending", JSON_EMPTY_ARRAY_DESC),
        ] {
            let index = collection
                .schema()
                .indexes
                .iter()
                .find(|index| index.name == name)
                .unwrap();
            let prefix = IndexDataStoreKey::index_prefix(collection.resolved_root_id(), index.id);
            markers_to_delete.extend(
                index_keys(&db, &prefix)
                    .await
                    .into_iter()
                    .filter(|key| is_marker_entry(key, marker)),
            );
        }
        let txn = db.new_txn(false).await.unwrap();
        let data = txn.datastore().unwrap();
        for key in markers_to_delete {
            data.delete(&key).await.unwrap();
        }
        drop(data);
        txn.commit().await.unwrap();
        for (name, marker) in [
            ("customs", JSON_EMPTY_ARRAY),
            ("descending", JSON_EMPTY_ARRAY_DESC),
        ] {
            let index = collection
                .schema()
                .indexes
                .iter()
                .find(|index| index.name == name)
                .unwrap();
            let prefix = IndexDataStoreKey::index_prefix(collection.resolved_root_id(), index.id);
            assert_eq!(marker_count(&index_keys(&db, &prefix).await, marker), 0);
        }
        drop(collection);
        drop(db);

        let db = db::DB::open(store).await.unwrap();
        assert_eq!(
            db.stored_index_format().await.unwrap(),
            Some(CURRENT_INDEX_FORMAT)
        );
        let collection = db.require_collection("Profiles").unwrap();
        for (name, marker) in [
            ("customs", JSON_EMPTY_ARRAY),
            ("descending", JSON_EMPTY_ARRAY_DESC),
        ] {
            let index = collection
                .schema()
                .indexes
                .iter()
                .find(|index| index.name == name)
                .unwrap();
            let prefix = IndexDataStoreKey::index_prefix(collection.resolved_root_id(), index.id);
            assert_eq!(marker_count(&index_keys(&db, &prefix).await, marker), 0);
        }
    })
    .unwrap()
}
