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
fn json_integer_arrays_keep_their_type_and_precision_after_create() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type J { meta: JSON }",
        )
        .await
        .unwrap();
        let collection = db.require_collection("J").unwrap();
        let mutator = AutoCommitMutator::new(db.clone());
        for numbers in [vec![1, 2], vec![9_007_199_254_740_993]] {
            let mut doc = Document::new(collection.schema_arc());
            let value = NormalValue::IntArray(numbers);
            doc.set("meta", value.clone()).unwrap();
            let created = mutator.create("J", doc).await.unwrap();
            let read = mutator
                .get_for_update("J", &created.doc_id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(read.get("meta"), Some(&value));
        }
    })
    .unwrap();
}

#[test]
fn an_unrelated_update_keeps_legacy_nullable_float_lists() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let sdl = "type Reading { x: [Float32] y: [Float64] ids: [Int] count: Int }";
        db.add_collection(&defra_core::RequestContext::ambient(), sdl)
            .await
            .unwrap();
        let collection = db.require_collection("Reading").unwrap();
        let id = AutoCommitMutator::new(db.clone())
            .create(
                "Reading",
                Document::from_json_str(r#"{"count":1}"#, collection.schema_arc()).unwrap(),
            )
            .await
            .unwrap()
            .doc_id;
        let txn = db.new_txn(false).await.unwrap();
        let short_id = collection
            .resolve_doc_short_id(&txn.systemstore().unwrap(), &id)
            .await
            .unwrap()
            .unwrap();
        let datastore = txn.datastore().unwrap();
        // Old whole documents stored these numbers as CBOR integers, not floats.
        let mut bytes = Vec::new();
        ciborium::into_writer(
            &serde_json::json!({
                "x": [null, 3], "y": [null, 3], "ids": [null, 9007199254740993_i64], "count": 1
            }),
            &mut bytes,
        )
        .unwrap();
        datastore
            .set(&collection.doc_key(short_id), &bytes)
            .await
            .unwrap();
        let mut doc = Document::from_cbor(&bytes, collection.schema_arc()).unwrap();
        doc.set_id(id.clone());
        let check = |doc: &Document| {
            assert_eq!(
                doc.get("x"),
                Some(&NormalValue::NillableFloat32ElementArray(vec![
                    None,
                    Some(3.0)
                ]))
            );
            assert_eq!(
                doc.get("y"),
                Some(&NormalValue::NillableFloat64ElementArray(vec![
                    None,
                    Some(3.0)
                ]))
            );
            assert_eq!(
                doc.get("ids"),
                Some(&NormalValue::NillableIntElementArray(vec![
                    None,
                    Some(9_007_199_254_740_993)
                ]))
            );
        };
        check(&doc);
        doc.set("count", NormalValue::Int(2)).unwrap();
        collection
            .update_with_datastore(&datastore, &doc, short_id)
            .await
            .unwrap();
        let saved = collection
            .get_with_datastore(&datastore, short_id, &id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(saved.get("count"), Some(&NormalValue::Int(2)));
        check(&saved);
    })
    .unwrap();
}

#[test]
fn whole_document_put_preserves_only_untouched_legacy_registers() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type Parted { numbers: [Int!] content: Blob score: Float32 xs: [Float32] ys: [Float32!] dates: [DateTime!] maybe: [DateTime] meta: JSON }",
        )
        .await
        .unwrap();
        let collection = db.get_collection("Parted").unwrap().unwrap();
        let mut doc = Document::new(collection.schema_arc());
        doc.set("numbers", NormalValue::IntArray(vec![1])).unwrap();
        doc.set("content", NormalValue::Bytes(vec![2])).unwrap();
        doc.set("score", NormalValue::Float32(1.5)).unwrap();
        for field in ["xs", "ys"] {
            doc.set(field, NormalValue::Float32Array(vec![1.0])).unwrap();
        }
        let utc = document::parse_rfc3339("2024-01-01T00:00:00Z").unwrap();
        doc.set("dates", NormalValue::TimeArray(vec![utc, utc]))
            .unwrap();
        doc.set(
            "maybe",
            NormalValue::NillableTimeElementArray(vec![None, Some(utc)]),
        )
        .unwrap();
        doc.set("meta", NormalValue::IntArray(vec![1])).unwrap();
        let id = AutoCommitMutator::new(Arc::clone(&db))
            .create("Parted", doc)
            .await
            .unwrap()
            .doc_id;
        let txn = db.new_txn(false).await.unwrap();
        let short_id = collection
            .resolve_doc_short_id(&txn.systemstore().unwrap(), &id)
            .await
            .unwrap()
            .unwrap();
        let datastore = txn.datastore().unwrap();
        let key = collection.doc_key(short_id);
        let bytes = datastore.get(&key).await.unwrap().unwrap();
        let mut stored = crdt::stored::StoredDocument::decode(&bytes).unwrap();
        let (&numbers, legacy) = stored
            .fields
            .iter_mut()
            .find(|(_, part)| part.name == "numbers")
            .unwrap();
        legacy.priority = 7;
        legacy.value = vec![0x82, 0xf6, 1]; // [null, 1] predates non-null element enforcement.
        for part in stored.fields.values_mut() {
            match part.name.as_str() {
                "score" | "dates" => part.priority = 7,
                "xs" | "ys" => part.priority = 9,
                "meta" => {
                    part.priority = 11;
                    part.value = vec![0x81, 0xf9, 0x7e, 0]; // Legacy JSON [NaN].
                }
                _ => {}
            }
        }
        datastore
            .set(&key, &stored.encode().unwrap())
            .await
            .unwrap();

        let mut doc = collection
            .get_with_datastore(&datastore, short_id, &id)
            .await
            .unwrap()
            .unwrap();
        doc.set("content", NormalValue::IntArray(vec![3, 4]))
            .unwrap();
        collection
            .save_with_datastore(&datastore, &doc, short_id)
            .await
            .unwrap();

        let bytes = datastore.get(&key).await.unwrap().unwrap();
        let saved = crdt::stored::StoredDocument::decode(&bytes).unwrap();
        assert_eq!(saved.fields[&numbers], stored.fields[&numbers]);
        for (id, part) in &stored.fields {
            if part.name != "content" {
                assert_eq!(&saved.fields[id], part, "{}", part.name);
            }
        }
        let saved_doc = saved
            .materialize(collection.schema_arc(), collection.crdts())
            .unwrap();
        assert_eq!(
            saved_doc.get("content"),
            Some(&NormalValue::Bytes(vec![3, 4]))
        );
        assert_eq!(saved_doc.get("numbers"), doc.get("numbers"));

        doc.set("numbers", NormalValue::IntArray(vec![5])).unwrap();
        let east = document::parse_rfc3339("2024-01-01T01:00:00+01:00").unwrap();
        doc.set("dates", NormalValue::TimeArray(vec![utc, east]))
            .unwrap();
        doc.set(
            "maybe",
            NormalValue::NillableTimeElementArray(vec![None, Some(east)]),
        )
        .unwrap();
        doc.clean();
        collection
            .save_with_datastore(&datastore, &doc, short_id)
            .await
            .unwrap();
        let saved = collection
            .get_with_datastore(&datastore, short_id, &id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(saved.get("numbers"), Some(&NormalValue::IntArray(vec![5])));
        for name in ["dates", "maybe"] {
            let read = document::encoding::normal_value_to_json(saved.get(name).unwrap()).unwrap();
            assert_eq!(read[1], "2024-01-01T01:00:00+01:00", "{name}");
        }
    })
    .unwrap()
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
