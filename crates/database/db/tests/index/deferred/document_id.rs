use db::definition::migration::format::{CURRENT_INDEX_FORMAT, INDEX_FORMAT_KEY};
use db::index::IndexManager;
use document::{DocID, Document};

use super::*;

const SDL: &str = r#"type Tallies @index(name: "by_id", fields: ["_docID"]) {
    name: String
    count: Int @crdt(type: "pcounter")
}"#;

#[test]
#[mantra_macros::req_test("defra.index.document_id")]
fn identity_is_required_only_for_the_identity_column() {
    let schema = crate::common::schema::parsed(SDL);
    let manager = IndexManager::new(1);
    let mut index = schema.indexes[0].clone();
    let mut doc = Document::new(schema.clone());
    assert_eq!(
        manager
            .extract_index_values(&doc, &index, &schema)
            .unwrap_err()
            .to_string(),
        "invalid document: document must have an ID"
    );
    index.fields.push(IndexedFieldDescription {
        name: "name".into(),
        descending: false,
    });
    for seed in ["a", "b"] {
        let id = DocID::new_v0_from_seed(seed);
        doc.set_id(id.clone());
        assert_eq!(
            manager.extract_index_values(&doc, &index, &schema).unwrap(),
            [vec![NormalValue::String(id.to_string()), NormalValue::Null]]
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.index.document_id")]
fn public_order_and_bounds_ignore_short_id_order() {
    use storage::index::{Bound, IndexIterator};

    workers::block_on(async {
        let schema = crate::common::schema::parsed(SDL);
        let manager = IndexManager::from_collection(1, &schema, &crdt::Crdts::default()).unwrap();
        let index = manager.get_index("by_id").unwrap();
        let high = DocID::new_v0_from_seed("a");
        let low = DocID::new_v0_from_seed("b");
        assert!(low.to_string() < high.to_string());
        let docs = [
            (1, Document::with_id(high, schema.clone())),
            (2, Document::with_id(low.clone(), schema.clone())),
        ];
        let db = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
        for bulk in [false, true] {
            let txn = db.new_txn(false).await.unwrap();
            let data = txn.datastore().unwrap();
            if bulk {
                manager
                    .bulk_index(&data, "by_id", &docs, &schema)
                    .await
                    .unwrap();
            } else {
                for (short, doc) in &docs {
                    manager
                        .on_document_create(&data, doc, *short, &schema)
                        .await
                        .unwrap();
                }
            }
            for (reverse, expected) in [(false, 2), (true, 1)] {
                let mut page = index.scan(&data, reverse).await.unwrap();
                assert_eq!(page.next().await.unwrap().unwrap().doc_short_id, expected);
                page.close().await.unwrap();
            }
            let lower = Bound::gt(NormalValue::String(low.to_string()));
            let mut rows = index
                .scan_range(&data, &[], lower, Bound::Unbounded, false)
                .await
                .unwrap();
            assert_eq!(rows.next().await.unwrap().unwrap().doc_short_id, 1);
            assert!(rows.next().await.unwrap().is_none());
            rows.close().await.unwrap();
        }
    })
    .unwrap();
}

async fn assert_entry(db: &DB, index: &str, id: &str, values: &[NormalValue]) {
    let collection = db.require_collection(COLLECTION).unwrap();
    let manager = IndexManager::from_collection(
        collection.resolved_root_id(),
        collection.schema(),
        collection.crdts(),
    )
    .unwrap();
    let txn = db.new_txn(true).await.unwrap();
    let data = txn.datastore().unwrap();
    let system = txn.systemstore().unwrap();
    let short = collection
        .resolve_doc_short_id(&system, &id.parse().unwrap())
        .await
        .unwrap()
        .unwrap();
    let read = manager
        .read_index(&data, &system, None, &collection, index)
        .await
        .unwrap()
        .unwrap();
    let mut rows = read.get_matching(&data, values).await.unwrap();
    assert_eq!(rows.next().await.unwrap().unwrap().doc_short_id, short);
    assert!(rows.next().await.unwrap().is_none());
    rows.close().await.unwrap();
}

#[test]
#[mantra_macros::req_test("defra.index.document_id")]
fn live_and_backfilled_keys_survive_upgrade_and_delete() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = Arc::new(DB::open(store.clone()).await.unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), SDL)
            .await
            .unwrap();
        let node = Node::on_db(db.clone()).await;
        let a = node.create("a", 1).await;
        let b = node.create("b", 2).await;
        let unique = db
            .create_index(
                COLLECTION,
                Some("unique_id"),
                vec![IndexedFieldDescription {
                    name: "_docID".into(),
                    descending: true,
                }],
                IndexKind::Ordered(OrderedIndexDescription { unique: true }),
            )
            .await
            .unwrap();
        let collection = db.require_collection(COLLECTION).unwrap();
        let root = collection.resolved_root_id();
        let indexes = [(node.index_id, "by_id"), (unique.id, "unique_id")];
        for (_, name) in indexes {
            for id in [&a, &b] {
                assert_entry(&db, name, id, &[NormalValue::String(id.clone())]).await;
            }
        }
        // The simple index has only the legacy entry for a. An interrupted
        // upgrade can also leave both versions, as in the unique index here.
        let txn = db.new_txn(false).await.unwrap();
        {
            let system = txn.systemstore().unwrap();
            let short = collection
                .resolve_doc_short_id(&system, &a.parse().unwrap())
                .await
                .unwrap()
                .unwrap();
            let current = IndexDataStoreKey::with_doc_short_id(
                root,
                node.index_id,
                vec![IndexedField::ascending(NormalValue::String(a.clone()))],
                short,
            )
            .try_bytes()
            .unwrap();
            txn.datastore().unwrap().delete(&current).await.unwrap();
            for (index, _) in indexes {
                let key = IndexDataStoreKey::with_doc_short_id(
                    root,
                    index,
                    vec![IndexedField::new(NormalValue::Null, index == unique.id)],
                    short,
                )
                .try_bytes()
                .unwrap();
                txn.datastore().unwrap().set(&key, &[]).await.unwrap();
            }
            system
                .set(INDEX_FORMAT_KEY, &8u32.to_be_bytes())
                .await
                .unwrap();
        }
        txn.commit().await.unwrap();
        drop(collection);
        drop(node);
        drop(db);
        let db = Arc::new(DB::open(store).await.unwrap());
        assert_eq!(
            db.stored_index_format().await.unwrap(),
            Some(CURRENT_INDEX_FORMAT)
        );
        for (index, name) in indexes {
            assert_eq!(
                count_keys(&db, IndexDataStoreKey::index_prefix(root, index)).await,
                2
            );
            assert_entry(&db, name, &a, &[NormalValue::String(a.clone())]).await;
        }
        AutoCommitMutator::new(db.clone())
            .delete(COLLECTION, &a.parse().unwrap())
            .await
            .unwrap();
        for (index, name) in indexes {
            assert_eq!(
                count_keys(&db, IndexDataStoreKey::index_prefix(root, index)).await,
                1
            );
            assert_entry(&db, name, &b, &[NormalValue::String(b.clone())]).await;
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.index.document_id")]
fn counter_moves_keep_the_public_id() {
    workers::block_on(async {
        let node = Node::open().await;
        let id = node.create("a", 1).await;
        node.db
            .create_index(
                COLLECTION,
                Some("counter_id"),
                ["count", "_docID"]
                    .map(|name| IndexedFieldDescription {
                        name: name.into(),
                        descending: false,
                    })
                    .into(),
                IndexKind::Ordered(OrderedIndexDescription { unique: false }),
            )
            .await
            .unwrap();
        node.increment(&id, 4).await;
        let values = [NormalValue::Int(5), NormalValue::String(id.clone())];
        assert_entry(&node.db, "counter_id", &id, &values).await;
        node.drain().await;
        assert_entry(&node.db, "counter_id", &id, &values).await;
    })
    .unwrap();
}
