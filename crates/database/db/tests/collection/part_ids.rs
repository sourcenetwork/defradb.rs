//! An update reads what it needs once: its collection version's part-ID map is
//! decoded once and shared, and the document's head set is read by one point read
//! for both its value operands and its blocks, with no head prefix scanned.

use crate::common::schema::parsed;
use std::sync::Arc;

use db::{AutoCommitMutator, DbDocMutator, DB};
use document::{DocID, Document, NormalValue};
use query::mutator::DocMutator;
use rapidhash::RapidHashSet;
use schema::CollectionVersion;
use storage::corekv::Key;
use storage::keys::HeadstoreDocSetKey;
use storage::namespace::Namespace;
use storage::RegolithStore;

use crate::common::counting_store::CountingStore;

type CountingDb = Arc<DB>;
type TestStore = Arc<CountingStore<RegolithStore>>;

const COLLECTION_SDL: &str = "type Parted { left: Int right: Int }";

fn collection() -> CollectionVersion {
    parsed(COLLECTION_SDL)
}

async fn seeded() -> (CountingDb, TestStore, DocID) {
    let store = Arc::new(CountingStore::new(RegolithStore::in_memory().unwrap()));
    let db = Arc::new(DB::from_arc(Arc::clone(&store)).unwrap());
    db.add_collection(&defra_core::RequestContext::ambient(), COLLECTION_SDL)
        .await
        .unwrap();
    let created = AutoCommitMutator::new(Arc::clone(&db))
        .create(
            "Parted",
            Document::from_json_str(r#"{"left": 0, "right": 0}"#, collection()).unwrap(),
        )
        .await
        .unwrap();
    (db, store, created.doc_id)
}

async fn update_in_explicit_txn(db: &CountingDb, doc_id: &DocID, field: &str, value: i64) {
    let mutator = DbDocMutator::new(Arc::clone(db), db.new_txn(false).await.unwrap());
    let mut doc = mutator
        .get_for_update("Parted", doc_id)
        .await
        .unwrap()
        .unwrap();
    doc.set(field, NormalValue::Int(value)).unwrap();
    mutator
        .update("Parted", doc, RapidHashSet::from_iter([field.to_string()]))
        .await
        .unwrap();
    mutator.take_txn().await.unwrap().commit().await.unwrap();
}

#[test]
fn an_update_reads_its_part_id_map_at_most_once() {
    workers::block_on(async {
        let (db, store, doc_id) = seeded().await;
        let version = db
            .get_collection("Parted")
            .unwrap()
            .unwrap()
            .version_id()
            .to_string();
        let mut part_key = vec![Namespace::Systemstore.prefix()];
        part_key.extend_from_slice(format!("/parts/{version}").as_bytes());

        for (field, value) in [("left", 1), ("right", 2)] {
            store.take_point_keys();
            update_in_explicit_txn(&db, &doc_id, field, value).await;
            let reads = store
                .take_point_keys()
                .iter()
                .filter(|key| **key == part_key)
                .count();
            assert!(
                reads <= 1,
                "an update of {field} read the part-ID map {reads} times"
            );
        }
    })
    .unwrap()
}

#[test]
fn an_update_reads_the_document_heads_with_one_point_read() {
    workers::block_on(async {
        let (db, store, doc_id) = seeded().await;
        let collection = db.get_collection("Parted").unwrap().unwrap();
        let txn = db.new_txn(true).await.unwrap();
        let short_id = collection
            .resolve_doc_short_id(&txn.systemstore().unwrap(), &doc_id)
            .await
            .unwrap()
            .unwrap();
        txn.discard().unwrap();
        let mut set_key = vec![Namespace::Headstore.prefix()];
        set_key.extend_from_slice(&HeadstoreDocSetKey::new(short_id).bytes());
        let heads_prefix = [Namespace::Headstore.prefix(), b'/', b'd', b'/'];

        store.take_point_keys();
        store.take_scan_prefixes();
        update_in_explicit_txn(&db, &doc_id, "left", 1).await;
        let reads = store
            .take_point_keys()
            .iter()
            .filter(|key| **key == set_key)
            .count();
        assert_eq!(
            reads, 1,
            "an update read its document's head set {reads} times"
        );
        let scans = store
            .take_scan_prefixes()
            .iter()
            .filter(|prefix| prefix.starts_with(&heads_prefix))
            .count();
        assert_eq!(scans, 0, "an update scanned a head prefix {scans} times");
    })
    .unwrap()
}
