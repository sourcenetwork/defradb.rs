//! Through format 9 only the winning short ID survived, even when a merge left
//! two live documents holding the same unique value.

use std::path::Path;
use std::sync::Arc;

use db::definition::migration::format::{CURRENT_INDEX_FORMAT, INDEX_FORMAT_KEY};
use db::{AutoCommitMutator, Collection, IndexManager, DB};
use document::{DocID, Document, NormalValue};
use query::error::QueryError;
use query::DocMutator;
use storage::index::IndexIterator;
use storage::keys::{encode_doc_short_id, IndexDataStoreKey, IndexedField};
use storage::RegolithStore;

const SDL: &str = r#"type Tickets @index(name: "by_id", fields: ["_docID"]) {
    number: Int @index(name: "by_number", unique: true)
    owner: Int @index(name: "by_owner")
    extra: JSON @index(name: "by_json")
}"#;

async fn open(path: &Path) -> Arc<DB> {
    Arc::new(DB::open(RegolithStore::open(path).unwrap()).await.unwrap())
}

fn ticket(collection: &Collection, number: i64, owner: i64) -> Document {
    let mut doc = Document::new(collection.schema_arc());
    doc.set("number", NormalValue::Int(number)).unwrap();
    doc.set("owner", NormalValue::Int(owner)).unwrap();
    doc
}

fn slot(collection: &Collection, number: i64) -> Vec<u8> {
    IndexDataStoreKey::new(
        collection.resolved_root_id(),
        collection.get_index("by_number").unwrap().id,
        vec![IndexedField::ascending(NormalValue::Int(number))],
    )
    .try_bytes()
    .unwrap()
}

async fn assert_holder(db: &DB, number: i64, expected: &DocID) {
    let collection = db.require_collection("Tickets").unwrap();
    let manager = IndexManager::from_collection(
        collection.resolved_root_id(),
        collection.schema(),
        &crdt::Crdts::default(),
    )
    .unwrap();
    let txn = db.new_txn(true).await.unwrap();
    let mut entries = manager
        .get_index("by_number")
        .unwrap()
        .get(&txn.datastore().unwrap(), &[NormalValue::Int(number)])
        .await
        .unwrap();
    let holder = entries.next().await.unwrap().expect("missing unique entry");
    assert!(entries.next().await.unwrap().is_none());
    entries.close().await.unwrap();
    assert_eq!(
        db::docid::map::get_doc_id(&txn.systemstore().unwrap(), holder.doc_short_id)
            .await
            .unwrap(),
        Some(expected.to_string())
    );
}

struct Legacy {
    winner: DocID,
    survivor: DocID,
    other: DocID,
    markers: [(Vec<u8>, bool); 3],
}

async fn legacy_store(path: &Path, format: u32) -> Legacy {
    let db = open(path).await;
    db.add_collection(&defra_core::RequestContext::ambient(), SDL)
        .await
        .unwrap();
    let collection = db.require_collection("Tickets").unwrap();
    let mutator = AutoCommitMutator::new(db.clone());
    let create = |number, owner| mutator.create("Tickets", ticket(&collection, number, owner));
    let first = create(7, 1).await.unwrap().doc_id;
    let key = slot(&collection, 7);

    // Free just the slot for the second local create. Both bodies, mappings
    // and all other index entries are written by normal document mutations.
    let txn = db.new_txn(false).await.unwrap();
    txn.datastore().unwrap().delete(&key).await.unwrap();
    txn.commit().await.unwrap();
    let second = create(7, 2).await.unwrap().doc_id;
    let other = create(8, 3).await.unwrap().doc_id;
    let (winner, survivor) = if first.to_string() < second.to_string() {
        (first, second)
    } else {
        (second, first)
    };

    // A fresh rebuild clears the old prefix. Put a witness in each sibling
    // so an unconditional rebuild cannot pass by returning the same documents.
    let markers = [
        ("by_id", format < 9),
        ("by_json", format < 8),
        ("by_owner", false),
    ]
    .map(|(name, rebuild)| {
        let mut key = IndexDataStoreKey::index_prefix(
            collection.resolved_root_id(),
            collection.get_index(name).unwrap().id,
        );
        key.extend_from_slice(b"marker");
        (key, rebuild)
    });
    let txn = db.new_txn(false).await.unwrap();
    {
        let system = txn.systemstore().unwrap();
        let short_id = collection
            .resolve_doc_short_id(&system, &winner)
            .await
            .unwrap()
            .unwrap();
        let data = txn.datastore().unwrap();
        data.set(&key, &encode_doc_short_id(short_id))
            .await
            .unwrap();
        for (marker, _) in &markers {
            data.set(marker, b"old").await.unwrap();
        }
        system
            .set(INDEX_FORMAT_KEY, &format.to_be_bytes())
            .await
            .unwrap();
    }
    txn.commit().await.unwrap();
    db.close().await.unwrap();
    Legacy {
        winner,
        survivor,
        other,
        markers,
    }
}

#[test]
#[mantra_macros::req_test("defra.index.unique_survivor")]
fn an_upgrade_recovers_the_surviving_unique_holder() {
    workers::block_on(async {
        for format in 5..=9 {
            let dir = tempfile::tempdir().unwrap();
            let legacy = legacy_store(dir.path(), format).await;
            let other_key = {
                let db = open(dir.path()).await;
                assert_eq!(
                    db.stored_index_format().await.unwrap(),
                    Some(CURRENT_INDEX_FORMAT)
                );
                assert_holder(&db, 7, &legacy.winner).await;
                assert_holder(&db, 8, &legacy.other).await;

                // A second rebuild would put this unrelated singleton back,
                // masking a failure to persist the collision on the first open.
                let key = slot(&db.require_collection("Tickets").unwrap(), 8);
                let txn = db.new_txn(false).await.unwrap();
                let data = txn.datastore().unwrap();
                for (marker, rebuilt) in &legacy.markers {
                    assert_eq!(
                        !data.has(marker).await.unwrap(),
                        *rebuilt,
                        "format {format}, marker {marker:?}"
                    );
                }
                data.delete(&key).await.unwrap();
                drop(data);
                txn.commit().await.unwrap();
                db.close().await.unwrap();
                key
            };
            {
                let db = open(dir.path()).await;
                let txn = db.new_txn(true).await.unwrap();
                assert!(!txn.datastore().unwrap().has(&other_key).await.unwrap());
                txn.discard().unwrap();
                assert_holder(&db, 7, &legacy.winner).await;
                AutoCommitMutator::new(db.clone())
                    .delete("Tickets", &legacy.winner)
                    .await
                    .unwrap();
                assert_holder(&db, 7, &legacy.survivor).await;
                db.close().await.unwrap();
            }
            let db = open(dir.path()).await;
            assert_holder(&db, 7, &legacy.survivor).await;
            let collection = db.require_collection("Tickets").unwrap();
            let error = AutoCommitMutator::new(db.clone())
                .create("Tickets", ticket(&collection, 7, 4))
                .await
                .expect_err("the surviving holder still owns the unique value");
            assert!(matches!(error, QueryError::UniqueViolation(_)), "{error:?}");
            assert_holder(&db, 7, &legacy.survivor).await;
            db.close().await.unwrap();
        }
    })
    .unwrap()
}
