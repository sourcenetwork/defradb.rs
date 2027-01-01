//! The one-time move of counter accumulators into their document values: an
//! increment-only counter keeps the larger of its accumulator and its document
//! value (the P-counter max reconcile, applied once); a counter that allows
//! decrements trusts its accumulator; nothing else under `/data/` moves.

use crate::common::schema::parsed;
use db::{AutoCommitMutator, LensedAutoCommitFetcher, DB};
use document::{DocID, Document, NormalValue};
use query::mutator::DocMutator;
use query::runner::DocFetcher;
use rapidhash::{RapidHashMap, RapidHashSet};
use schema::CollectionVersion;
use std::sync::Arc;
use storage::corekv::{IterOptions, Key, Store};
use storage::keys::CRDTValueKey;
use storage::merge::{counter_f64, counter_i64};
use storage::RegolithStore;

const MARKER: &[u8] = b"s/migration/counter-values/v1";

const TALLY_SDL: &str = r#"type Tally { up: Int @crdt(type: "pcounter") net: Int @crdt(type: "pncounter") ratio: Float @crdt(type: "pncounter") name: String }"#;

fn tally() -> CollectionVersion {
    parsed(TALLY_SDL)
}

async fn create(db: &Arc<DB>, json: &str) -> DocID {
    AutoCommitMutator::new(db.clone())
        .create("Tally", Document::from_json_str(json, tally()).unwrap())
        .await
        .unwrap()
        .doc_id
}

/// An accumulator as the previous release left it: a stored value with one
/// operand folded on top at read.
enum Legacy {
    Int(i64, i64),
    Float(f64, f64),
}

async fn write_accumulators(store: &RegolithStore, values: &[(&str, &str, Legacy)]) {
    let mut txn = store.new_txn(false).await.unwrap();
    for (doc_id, field, value) in values {
        let key = [
            b"d".as_slice(),
            &CRDTValueKey::new(&tally().version_id, doc_id.as_bytes(), *field).bytes(),
        ]
        .concat();
        match value {
            Legacy::Int(base, operand) => {
                txn.set(&key, &base.to_be_bytes()).await.unwrap();
                txn.merge(&key, &counter_i64(*operand)).await.unwrap();
            }
            Legacy::Float(base, operand) => {
                txn.set(&key, &base.to_be_bytes()).await.unwrap();
                txn.merge(&key, &counter_f64(*operand)).await.unwrap();
            }
        }
    }
    txn.commit().await.unwrap();
}

async fn keys_under(store: &RegolithStore, prefix: &[u8]) -> Vec<Vec<u8>> {
    let txn = store.new_txn(true).await.unwrap();
    let mut iter = txn
        .iterator(
            IterOptions::new()
                .with_prefix(prefix.to_vec())
                .with_keys_only(true),
        )
        .await
        .unwrap();
    let mut keys = Vec::new();
    while let Some(pair) = iter.next().await.unwrap() {
        keys.push(pair.key);
    }
    keys
}

async fn values(db: &Arc<DB>) -> RapidHashMap<String, Document> {
    LensedAutoCommitFetcher::new(db.clone())
        .get_all("Tally")
        .await
        .unwrap()
        .into_iter()
        .map(|doc| (doc.id().unwrap().to_string(), doc))
        .collect()
}

#[test]
#[mantra_macros::req_test("defra.storage.counter_upgrade")]
fn accumulators_move_into_their_documents_once() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), TALLY_SDL)
            .await
            .unwrap();
        let behind = create(&db, r#"{"up": 5, "name": "behind"}"#)
            .await
            .to_string();
        let ahead = create(&db, r#"{"up": 5, "name": "ahead"}"#)
            .await
            .to_string();
        let signed = create(&db, r#"{"net": 5, "ratio": 1.5, "name": "signed"}"#)
            .await
            .to_string();
        // A field the document value never stored is set from its accumulator.
        let unset = create(&db, r#"{"name": "unset"}"#).await.to_string();

        let lww = [
            b"d".as_slice(),
            &CRDTValueKey::new(&tally().version_id, behind.as_bytes(), "name").bytes(),
        ]
        .concat();
        let lww_priority = [lww.as_slice(), b"/priority"].concat();
        {
            let mut txn = store.new_txn(false).await.unwrap();
            txn.set(&lww, b"lww value").await.unwrap();
            txn.set(&lww_priority, &[1]).await.unwrap();
            txn.commit().await.unwrap();
        }
        let orphans: Vec<String> = (0..600).map(|n| format!("bae-orphan-{n:04}")).collect();
        let mut legacy: Vec<(&str, &str, Legacy)> = vec![
            // The document value is ahead (increments before #1021 reached only
            // the mirror): an increment-only counter keeps 5.
            (behind.as_str(), "up", Legacy::Int(1, 2)),
            // The accumulator is ahead (a replicated increment reached it first).
            (ahead.as_str(), "up", Legacy::Int(4, 5)),
            // A counter that allows decrements trusts its accumulator.
            (signed.as_str(), "net", Legacy::Int(-1, -2)),
            (signed.as_str(), "ratio", Legacy::Float(2.0, 0.25)),
            (unset.as_str(), "up", Legacy::Int(7, 0)),
        ];
        // More accumulators than one batch visits, for documents that are gone.
        legacy.extend(
            orphans
                .iter()
                .map(|doc| (doc.as_str(), "up", Legacy::Int(1, 1))),
        );
        write_accumulators(&store, &legacy).await;

        let reopened = Arc::new(DB::open_from_arc(store.clone()).await.unwrap());
        let docs = values(&reopened).await;
        assert_eq!(docs[&behind].get("up"), Some(&NormalValue::Int(5)));
        assert_eq!(docs[&ahead].get("up"), Some(&NormalValue::Int(9)));
        assert_eq!(docs[&signed].get("net"), Some(&NormalValue::Int(-3)));
        assert_eq!(
            docs[&signed].get("ratio"),
            Some(&NormalValue::Float64(2.25))
        );
        assert_eq!(docs[&unset].get("up"), Some(&NormalValue::Int(7)));

        // Every counter accumulator is gone; the LWW value and its metadata stay.
        assert_eq!(
            keys_under(&store, b"d/data/").await,
            vec![lww.clone(), lww_priority]
        );
        assert_eq!(keys_under(&store, MARKER).await.len(), 1);

        // The documents now hold the counters: an increment lands once.
        let mut increment = Document::new(tally());
        increment.set_id(DocID::from_string(&ahead).unwrap());
        increment
            .edit(
                "up".to_string(),
                document::FieldOp::Increment(NormalValue::Int(1)),
            )
            .unwrap();
        AutoCommitMutator::new(reopened.clone())
            .update(
                "Tally",
                increment,
                RapidHashSet::from_iter(["up".to_string()]),
            )
            .await
            .unwrap();

        // Running it again, even with its completion record gone, changes nothing.
        {
            let mut txn = store.new_txn(false).await.unwrap();
            txn.delete(MARKER).await.unwrap();
            txn.commit().await.unwrap();
        }
        let again = Arc::new(DB::open_from_arc(store.clone()).await.unwrap());
        let docs = values(&again).await;
        assert_eq!(docs[&behind].get("up"), Some(&NormalValue::Int(5)));
        assert_eq!(docs[&ahead].get("up"), Some(&NormalValue::Int(10)));
        assert_eq!(docs[&signed].get("net"), Some(&NormalValue::Int(-3)));
        assert_eq!(docs[&unset].get("up"), Some(&NormalValue::Int(7)));
        assert_eq!(keys_under(&store, MARKER).await.len(), 1);
    })
    .unwrap()
}

// Keep real genesis history, but install only the old public-ID layout in
// the store under test. Open must allocate the identity and move the key.
async fn legacy_tally(next_id: u64, up: Legacy) -> (Arc<RegolithStore>, String, String) {
    let ctx = defra_core::RequestContext::ambient();
    let donor = Arc::new(DB::from_arc(Arc::new(RegolithStore::in_memory().unwrap())).unwrap());
    donor.add_collection(&ctx, TALLY_SDL).await.unwrap();
    let signed = AutoCommitMutator::new(donor.clone())
        .create(
            "Tally",
            Document::from_json_str(r#"{"net":5,"up":7,"name":"owner"}"#, tally()).unwrap(),
        )
        .await
        .unwrap();
    let old = DocID::new_v0_from_seed("legacy tally").to_string();
    let cid = signed.commit_cid.unwrap();
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let db = Arc::new(DB::from_arc(store.clone()).unwrap());
    db.add_collection(&ctx, TALLY_SDL).await.unwrap();
    let schema = db.get_collection("Tally").unwrap().unwrap();
    let txn = db.new_txn(false).await.unwrap();
    {
        let read = donor.new_txn(true).await.unwrap();
        let source = read.blockstore().unwrap();
        let blocks = txn.blockstore().unwrap();
        let mut iter = source.iterator(IterOptions::new()).await.unwrap();
        while let Some(pair) = iter.next().await.unwrap() {
            blocks.set(&pair.key, &pair.value).await.unwrap();
        }
        iter.close().await.unwrap();
        let data = txn.datastore().unwrap();
        let key = format!("/d/{}/{old}", schema.collection_id());
        data.set(key.as_bytes(), &signed.document.to_cbor().unwrap())
            .await
            .unwrap();
        data.set(
            format!("{key}/v").as_bytes(),
            schema.version_id().as_bytes(),
        )
        .await
        .unwrap();
        txn.headstore()
            .unwrap()
            .set(format!("/d/{old}/C/{cid}").as_bytes(), &[1])
            .await
            .unwrap();
        if next_id > 1 {
            txn.systemstore()
                .unwrap()
                .set(b"/seq/doc", &(next_id - 1).to_be_bytes())
                .await
                .unwrap();
        }
        let meta = CRDTValueKey::new(schema.version_id(), old.as_bytes(), "net").priority_key();
        data.set(&meta.bytes(), &[1]).await.unwrap();
    }
    txn.commit().await.unwrap();
    write_accumulators(
        &store,
        &[(&old, "net", Legacy::Int(-1, -2)), (&old, "up", up)],
    )
    .await;
    (store, old, signed.doc_id.to_string())
}

#[test]
#[mantra_macros::req_test("defra.storage.counter_upgrade")]
fn a_legacy_counter_follows_its_document_through_both_upgrades() {
    workers::block_on(async {
        // 47 is '/', 128 is not UTF-8, 287 ends with '/' and 0x2f2f with '//'.
        // The document has seven increments. Check both sides of the max rule.
        for (id, up, expected) in [
            (1, Legacy::Int(1, 2), 7),
            (47, Legacy::Int(4, 5), 9),
            (128, Legacy::Int(1, 2), 7),
            (287, Legacy::Int(1, 2), 7),
            (0x2f2f, Legacy::Int(4, 5), 9),
        ] {
            let (store, old, canonical) = legacy_tally(id, up).await;
            let meta = CRDTValueKey::new(
                tally().version_id,
                storage::keys::doc_id_index::encode_doc_short_id(id),
                "net",
            )
            .priority_key();
            let remaining = [b"d".as_slice(), &meta.bytes()].concat();
            for _ in 0..2 {
                let db = Arc::new(DB::open_from_arc(store.clone()).await.unwrap());
                let docs = values(&db).await;
                assert_eq!(
                    docs[&canonical].get("net"),
                    Some(&NormalValue::Int(-3)),
                    "short ID {id}"
                );
                assert_eq!(
                    docs[&canonical].get("up"),
                    Some(&NormalValue::Int(expected))
                );
                let txn = db.new_txn(true).await.unwrap();
                let system = txn.systemstore().unwrap();
                for name in [&old, &canonical] {
                    assert_eq!(
                        db::docid::map::get_doc_ref(&system, name)
                            .await
                            .unwrap()
                            .unwrap()
                            .doc_short_id,
                        id
                    );
                }
                assert_eq!(
                    keys_under(&store, b"d/data/").await,
                    std::slice::from_ref(&remaining)
                );
            }
        }
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.storage.counter_upgrade")]
fn a_local_counter_must_match_both_collection_and_version() {
    use db::docid::map;
    use storage::keys::doc_id_index::encode_doc_short_id;

    workers::block_on(async {
        let ctx = defra_core::RequestContext::ambient();
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        db.add_collection(&ctx, TALLY_SDL).await.unwrap();
        let old = db.get_collection("Tally").unwrap().unwrap();
        let patch =
            r#"[{"op":"add","path":"/Tally/Fields/-","value":{"Name":"note","Kind":"String"}}]"#;
        db.patch_collection(&ctx, patch, None).await.unwrap();
        let current = db.get_collection("Tally").unwrap().unwrap();
        db.add_collection(&ctx, "type Other { name: String }")
            .await
            .unwrap();
        let other = db.get_collection("Other").unwrap().unwrap();
        assert_eq!(old.resolved_root_id(), current.resolved_root_id());
        assert_ne!(old.version_id(), current.version_id());
        assert_ne!(other.resolved_root_id(), current.resolved_root_id());

        // Keep a real document and version at each local number. In the first
        // case only the mapped collection differs; in the second only the
        // accumulator version differs, and its old schema is still loadable.
        let mut untouched = Vec::new();
        for (name, version, owner) in [
            ("wrong collection", current.version_id(), &other),
            ("stale version", old.version_id(), &current),
        ] {
            let json = format!(r#"{{"net":5,"name":"{name}"}}"#);
            let doc = Document::from_json_str(&json, current.schema_arc()).unwrap();
            let id = AutoCommitMutator::new(db.clone())
                .create("Tally", doc)
                .await
                .unwrap()
                .doc_id
                .to_string();
            let txn = db.new_txn(false).await.unwrap();
            {
                let system = txn.systemstore().unwrap();
                let data = txn.datastore().unwrap();
                let local = map::get_doc_ref(&system, &id)
                    .await
                    .unwrap()
                    .unwrap()
                    .doc_short_id;
                map::set_doc_id_mapping(&system, owner.resolved_root_id(), local, &id)
                    .await
                    .unwrap();
                let key = current.doc_key(local);
                let before = data.get(&key).await.unwrap().unwrap();
                let pending = CRDTValueKey::new(version, encode_doc_short_id(local), "net").bytes();
                data.set(&pending, &(-3_i64).to_be_bytes()).await.unwrap();
                untouched.push((name, key, before, pending));
            }
            txn.commit().await.unwrap();
        }

        let reopened = DB::open_from_arc(store).await.unwrap();
        let txn = reopened.new_txn(true).await.unwrap();
        let data = txn.datastore().unwrap();
        for (name, key, before, pending) in untouched {
            assert!(!data.has(&pending).await.unwrap(), "{name}");
            assert_eq!(data.get(&key).await.unwrap().unwrap(), before, "{name}");
        }
    })
    .unwrap()
}

/// A store with no accumulators records completion and moves nothing.
#[test]
fn a_store_without_accumulators_only_records_completion() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), TALLY_SDL)
            .await
            .unwrap();
        let doc = create(&db, r#"{"up": 3}"#).await.to_string();
        let reopened = Arc::new(DB::open_from_arc(store.clone()).await.unwrap());
        assert_eq!(
            values(&reopened).await[&doc].get("up"),
            Some(&NormalValue::Int(3))
        );
        assert_eq!(keys_under(&store, MARKER).await.len(), 1);
    })
    .unwrap()
}
