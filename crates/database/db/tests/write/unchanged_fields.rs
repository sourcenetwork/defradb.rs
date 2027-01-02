//! Ordinary updates skip unchanged fields (#1986). Downsample sources keep
//! repeated measurements even when both sample fields are unchanged.

mod downsample;

use crate::common::schema::parsed;
use db::AutoCommitMutator;
use db::DbDocMutator;
use db::DB;
use document::Document;
use document::NormalValue;
use query::mutator::DocMutator;
use rapidhash::RapidHashSet;
use schema::CollectionVersion;
use std::sync::Arc;
use storage::corekv::IterOptions;
use storage::RegolithStore;

const STATUS_SDL: &str = "type Status { state: String detail: String }";
const TAGGED_SDL: &str = "type Tagged { name: String tags: [String!] @crdt(type: set) }";

fn status_collection() -> CollectionVersion {
    parsed(STATUS_SDL)
}

fn tagged_collection() -> CollectionVersion {
    parsed(TAGGED_SDL)
}

fn fields(names: &[&str]) -> RapidHashSet<String> {
    names.iter().map(|name| name.to_string()).collect()
}

async fn block_count(db: &DB) -> usize {
    let txn = db.new_txn(true).await.unwrap();
    let blockstore = txn.blockstore().unwrap();
    let mut iter = blockstore.iterator(IterOptions::new()).await.unwrap();
    let mut count = 0;
    while iter.next().await.unwrap().is_some() {
        count += 1;
    }
    iter.close().await.unwrap();
    count
}

async fn setup() -> (Arc<DB>, document::DocID) {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    db.add_collection(&defra_core::RequestContext::ambient(), STATUS_SDL)
        .await
        .unwrap();
    let created = AutoCommitMutator::new(Arc::clone(&db))
        .create(
            "Status",
            Document::from_json_str(
                r#"{"state": "idle", "detail": "boot"}"#,
                status_collection(),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    (db, created.doc_id)
}

#[test]
fn autocommit_update_with_current_values_writes_nothing() {
    workers::block_on(async {
        let (db, doc_id) = setup().await;
        let auto = AutoCommitMutator::new(Arc::clone(&db));
        let before = block_count(&db).await;

        let doc = auto
            .get_for_update("Status", &doc_id)
            .await
            .unwrap()
            .unwrap();
        let result = auto
            .update("Status", doc, fields(&["state", "detail"]))
            .await
            .unwrap();

        assert_eq!(result.fields_modified, 0);
        assert!(result.commit_cid.is_none());
        assert_eq!(block_count(&db).await, before);
    })
    .unwrap()
}

#[test]
fn autocommit_update_writes_only_the_changed_field() {
    workers::block_on(async {
        let (db, doc_id) = setup().await;
        let auto = AutoCommitMutator::new(Arc::clone(&db));
        let before = block_count(&db).await;

        let mut doc = auto
            .get_for_update("Status", &doc_id)
            .await
            .unwrap()
            .unwrap();
        doc.set("state", NormalValue::String("busy".to_string()))
            .unwrap();
        let result = auto
            .update("Status", doc, fields(&["state", "detail"]))
            .await
            .unwrap();

        assert!(result.commit_cid.is_some());
        // One field block for `state` and one composite.
        assert_eq!(block_count(&db).await, before + 2);
        assert_eq!(
            result.document.get("detail"),
            Some(&NormalValue::String("boot".to_string()))
        );
    })
    .unwrap()
}

#[test]
fn autocommit_set_replacement_with_current_value_writes_a_block() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), TAGGED_SDL)
            .await
            .unwrap();
        let auto = AutoCommitMutator::new(Arc::clone(&db));
        let created = auto
            .create(
                "Tagged",
                Document::from_json_str(
                    r#"{"name": "one", "tags": ["a", "b"]}"#,
                    tagged_collection(),
                )
                .unwrap(),
            )
            .await
            .unwrap();
        let before = block_count(&db).await;
        let expected = auto
            .get_for_update("Tagged", &created.doc_id)
            .await
            .unwrap()
            .unwrap();
        let result = auto
            .update_if_unchanged("Tagged", expected.clone(), expected, fields(&["tags"]))
            .await
            .unwrap();

        assert!(result.commit_cid.is_some());
        assert_eq!(block_count(&db).await, before + 2);
        assert_eq!(
            result.document.get("tags"),
            Some(&NormalValue::StringArray(vec!["a".into(), "b".into()]))
        );
    })
    .unwrap();
}

#[test]
fn json_repeats_and_conditional_updates_use_register_numbers() {
    workers::block_on(async {
        const SDL: &str = "type Item { meta: JSON fixed: JSON @immutable tag: String }";
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), SDL)
            .await
            .unwrap();
        let auto = AutoCommitMutator::new(db.clone());
        let mut original = Document::new(parsed(SDL));
        let number = |n: f64| {
            NormalValue::Json(serde_json::json!({"nested":[{"n":n},9007199254740993_i64]}))
        };
        original.set("meta", number(1.0)).unwrap();
        original.set("fixed", number(-0.0)).unwrap();
        let id = auto.create("Item", original).await.unwrap().doc_id;
        let before = block_count(&db).await;
        let mut expected = auto.get_for_update("Item", &id).await.unwrap().unwrap();
        expected.set("meta", number(1.0)).unwrap();
        let repeat = auto
            .update("Item", expected.clone(), fields(&["meta"]))
            .await
            .unwrap();
        assert!(repeat.commit_cid.is_none());
        assert_eq!(block_count(&db).await, before);
        let mut changed = expected.clone();
        changed
            .set("tag", NormalValue::String("next".into()))
            .unwrap();
        let update = auto
            .update_if_unchanged("Item", expected, changed, fields(&["tag"]))
            .await
            .unwrap();
        assert!(update.commit_cid.is_some());

        let mut invalid = auto.get_for_update("Item", &id).await.unwrap().unwrap();
        invalid.set("fixed", number(0.0)).unwrap();
        let error = auto
            .update("Item", invalid, fields(&["fixed"]))
            .await
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("immutable field 'fixed' cannot be changed"));
    })
    .unwrap()
}

#[test]
fn unsigned_json_conditional_updates_reject_adjacent_integers() {
    workers::block_on(async {
        const SDL: &str = "type Item { meta: JSON tag: String }";
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), SDL)
            .await
            .unwrap();
        let auto = AutoCommitMutator::new(db.clone());
        let number = |n: u64| NormalValue::Json(serde_json::json!({"n": n}));
        let start = 1_u64 << 63;
        let mut original = Document::new(parsed(SDL));
        original.set("meta", number(start)).unwrap();
        original
            .set("tag", NormalValue::String("old".into()))
            .unwrap();
        let id = auto.create("Item", original).await.unwrap().doc_id;
        let before = block_count(&db).await;
        let mut current = auto.get_for_update("Item", &id).await.unwrap().unwrap();
        let mut adjacent = current.clone();
        adjacent.set("meta", number(start + 1)).unwrap();
        let mut changed = current.clone();
        changed
            .set("tag", NormalValue::String("next".into()))
            .unwrap();

        assert!(matches!(
            auto.update_if_unchanged("Item", adjacent.clone(), changed.clone(), fields(&["tag"]),)
                .await,
            Err(query::QueryError::TransactionConflict(_))
        ));
        assert!(matches!(
            auto.update_if_fields_unchanged(
                "Item",
                adjacent.clone(),
                fields(&["meta"]),
                changed,
                fields(&["tag"]),
            )
            .await,
            Err(query::QueryError::TransactionConflict(_))
        ));
        assert_eq!(block_count(&db).await, before);

        let exact = NormalValue::Json(serde_json::json!({"n": start as f64}));
        current.set("meta", exact).unwrap();
        let update = auto
            .update_if_unchanged("Item", current, adjacent, fields(&["meta"]))
            .await
            .unwrap();
        assert!(update.commit_cid.is_some());
        let stored = auto.get_for_update("Item", &id).await.unwrap().unwrap();
        assert_eq!(stored.get("meta"), Some(&number(start + 1)));
    })
    .unwrap()
}

#[test]
fn typed_json_arrays_compare_with_their_materialized_register() {
    workers::block_on(async {
        const SDL: &str = "type Item { meta: JSON tag: String }";
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), SDL)
            .await
            .unwrap();
        let auto = AutoCommitMutator::new(db.clone());
        let mut original = Document::new(parsed(SDL));
        let typed = NormalValue::Float64Array(vec![1.0]);
        original.set("meta", typed.clone()).unwrap();
        let id = auto.create("Item", original).await.unwrap().doc_id;
        let before = block_count(&db).await;
        let mut expected = auto.get_for_update("Item", &id).await.unwrap().unwrap();
        assert_eq!(expected.get("meta"), Some(&NormalValue::IntArray(vec![1])));
        expected.set("meta", typed).unwrap();
        let repeat = auto
            .update("Item", expected.clone(), fields(&["meta"]))
            .await
            .unwrap();
        assert!(repeat.commit_cid.is_none());
        assert_eq!(block_count(&db).await, before);
        let mut changed = expected.clone();
        changed
            .set("meta", NormalValue::Float64Array(vec![1.5]))
            .unwrap();
        let update = auto
            .update_if_unchanged("Item", expected, changed, fields(&["meta"]))
            .await
            .unwrap();
        assert!(update.commit_cid.is_some());
        let stored = auto.get_for_update("Item", &id).await.unwrap().unwrap();
        assert_eq!(
            stored.get("meta"),
            Some(&NormalValue::Float64Array(vec![1.5]))
        );
    })
    .unwrap()
}

#[test]
fn nan_payload_changes_do_not_write_another_register_vote() {
    workers::block_on(async {
        // JSON has no NaN literal. Use the typed API to preserve the payload.
        const SDL: &str = "type Reading { x: Float64 }";
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), SDL)
            .await
            .unwrap();
        let auto = AutoCommitMutator::new(db.clone());
        let nan =
            |payload: u64| NormalValue::Float64(f64::from_bits(0x7ff8_0000_0000_0000 | payload));
        let mut original = Document::new(parsed(SDL));
        original.set("x", nan(1)).unwrap();
        let id = auto.create("Reading", original).await.unwrap().doc_id;
        let before = block_count(&db).await;
        for payload in [1, 2] {
            let mut doc = auto.get_for_update("Reading", &id).await.unwrap().unwrap();
            assert!(matches!(doc.get("x"), Some(NormalValue::Float64(x)) if x.is_nan()));
            doc.set("x", nan(payload)).unwrap();
            let result = auto.update("Reading", doc, fields(&["x"])).await.unwrap();
            assert!(result.commit_cid.is_none());
            assert_eq!(block_count(&db).await, before);
        }
    })
    .unwrap()
}

#[test]
fn signed_zero_changes_scalar_array_and_json_votes() {
    workers::block_on(async {
        const SDL: &str =
            "type Reading { x: Float64 y: Float32 xs: [Float64!] ys: [Float32] meta: JSON }";
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), SDL)
            .await
            .unwrap();
        let auto = AutoCommitMutator::new(db);
        let set = |doc: &mut Document, n: f64| {
            doc.set("x", NormalValue::Float64(n)).unwrap();
            doc.set("y", NormalValue::Float32(n as f32)).unwrap();
            doc.set("xs", NormalValue::Float64Array(vec![n])).unwrap();
            doc.set(
                "ys",
                NormalValue::NillableFloat32ElementArray(vec![None, Some(n as f32)]),
            )
            .unwrap();
            doc.set("meta", NormalValue::Json(serde_json::json!({"x":n})))
                .unwrap();
        };
        let mut original = Document::new(parsed(SDL));
        set(&mut original, 0.0);
        let id = auto.create("Reading", original).await.unwrap().doc_id;
        for n in [-0.0_f64, 0.0] {
            let stale = auto.get_for_update("Reading", &id).await.unwrap().unwrap();
            let mut changed = stale.clone();
            set(&mut changed, n);
            let names = fields(&["x", "y", "xs", "ys", "meta"]);
            let result = auto
                .update("Reading", changed, names.clone())
                .await
                .unwrap();
            assert_eq!(result.fields_modified, 5);
            let stored = auto.get_for_update("Reading", &id).await.unwrap().unwrap();
            for (name, path) in [
                ("x", ""),
                ("y", ""),
                ("xs", "/0"),
                ("ys", "/1"),
                ("meta", "/x"),
            ] {
                let value =
                    document::encoding::normal_value_to_json(stored.get(name).unwrap()).unwrap();
                assert_eq!(
                    value.pointer(path).unwrap().as_f64().unwrap().to_bits(),
                    n.to_bits(),
                    "{name}"
                );
                let result = auto
                    .update_if_fields_unchanged(
                        "Reading",
                        stale.clone(),
                        fields(&[name]),
                        stale.clone(),
                        fields(&[name]),
                    )
                    .await;
                assert!(
                    matches!(result, Err(query::QueryError::TransactionConflict(_))),
                    "{name}"
                );
            }
            assert!(matches!(
                auto.update_if_unchanged("Reading", stale.clone(), stale, names)
                    .await,
                Err(query::QueryError::TransactionConflict(_))
            ));
        }
    })
    .unwrap()
}

#[test]
fn autocommit_typed_datetime_arrays_persist_offset_only_changes() {
    workers::block_on(async {
        const SDL: &str = "type Event { at: [DateTime!] maybe: [DateTime] }";
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), SDL)
            .await
            .unwrap();
        let auto = AutoCommitMutator::new(db);
        let utc = document::parse_rfc3339("2024-01-01T00:00:00Z").unwrap();
        let east = "2024-01-01T01:00:00+01:00";
        let set_times = |doc: &mut Document, last| {
            doc.set("at", NormalValue::TimeArray(vec![utc, last]))
                .unwrap();
            doc.set(
                "maybe",
                NormalValue::NillableTimeElementArray(vec![None, Some(last)]),
            )
            .unwrap();
        };
        let mut doc = Document::new(parsed(SDL));
        set_times(&mut doc, utc);
        let id = auto.create("Event", doc).await.unwrap().doc_id;

        let mut doc = auto.get_for_update("Event", &id).await.unwrap().unwrap();
        let stale = doc.clone();
        set_times(&mut doc, document::parse_rfc3339(east).unwrap());
        let result = auto
            .update("Event", doc, fields(&["at", "maybe"]))
            .await
            .unwrap();
        assert!(result.commit_cid.is_some());

        // Both the full-document and projected preconditions must reject
        // the old offset even though chrono considers the instants equal.
        let full = auto
            .update_if_unchanged("Event", stale.clone(), stale.clone(), fields(&["at"]))
            .await;
        let projected = auto
            .update_if_fields_unchanged(
                "Event",
                stale.clone(),
                fields(&["maybe"]),
                stale,
                fields(&["maybe"]),
            )
            .await;
        for result in [full, projected] {
            assert!(matches!(
                result,
                Err(query::error::QueryError::TransactionConflict(_))
            ));
        }
        let saved = auto.get_for_update("Event", &id).await.unwrap().unwrap();
        for name in ["at", "maybe"] {
            let read = document::encoding::normal_value_to_json(saved.get(name).unwrap()).unwrap();
            assert_eq!(read[1], east, "{name}");
        }
        let unchanged = auto
            .update("Event", saved, fields(&["at", "maybe"]))
            .await
            .unwrap();
        assert!(unchanged.commit_cid.is_none());
    })
    .unwrap()
}

#[test]
fn transaction_update_with_current_values_writes_nothing() {
    workers::block_on(async {
        let (db, doc_id) = setup().await;
        let before = block_count(&db).await;

        let mutator = DbDocMutator::new(Arc::clone(&db), db.new_txn(false).await.unwrap());
        let doc = mutator
            .get_for_update("Status", &doc_id)
            .await
            .unwrap()
            .unwrap();
        let result = mutator
            .update("Status", doc, fields(&["state", "detail"]))
            .await
            .unwrap();
        mutator.take_txn().await.unwrap().commit().await.unwrap();

        assert_eq!(result.fields_modified, 0);
        assert_eq!(block_count(&db).await, before);
    })
    .unwrap()
}

#[test]
fn transaction_set_replacement_with_current_value_writes_a_block() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), TAGGED_SDL)
            .await
            .unwrap();
        let auto = AutoCommitMutator::new(Arc::clone(&db));
        let created = auto
            .create(
                "Tagged",
                Document::from_json_str(
                    r#"{"name": "one", "tags": ["a", "b"]}"#,
                    tagged_collection(),
                )
                .unwrap(),
            )
            .await
            .unwrap();
        let before = block_count(&db).await;

        let mutator = DbDocMutator::new(Arc::clone(&db), db.new_txn(false).await.unwrap());
        let expected = mutator
            .get_for_update("Tagged", &created.doc_id)
            .await
            .unwrap()
            .unwrap();
        let result = mutator
            .update("Tagged", expected, fields(&["tags"]))
            .await
            .unwrap();
        mutator.take_txn().await.unwrap().commit().await.unwrap();

        assert_eq!(result.fields_modified, 1);
        assert_eq!(block_count(&db).await, before + 2);
        assert_eq!(
            result.document.get("tags"),
            Some(&NormalValue::StringArray(vec!["a".into(), "b".into()]))
        );
    })
    .unwrap()
}

#[test]
fn transaction_update_writes_only_the_changed_field() {
    workers::block_on(async {
        let (db, doc_id) = setup().await;
        let before = block_count(&db).await;

        let mutator = DbDocMutator::new(Arc::clone(&db), db.new_txn(false).await.unwrap());
        let mut doc = mutator
            .get_for_update("Status", &doc_id)
            .await
            .unwrap()
            .unwrap();
        doc.set("state", NormalValue::String("busy".to_string()))
            .unwrap();
        let result = mutator
            .update("Status", doc, fields(&["state", "detail"]))
            .await
            .unwrap();
        mutator.take_txn().await.unwrap().commit().await.unwrap();

        assert_eq!(result.fields_modified, 1);
        assert_eq!(block_count(&db).await, before + 2);
    })
    .unwrap()
}

#[test]
fn batch_update_with_current_values_writes_nothing() {
    workers::block_on(async {
        use db::write::autocommit::batch::BatchMutator;
        use query::mutator::MutationBatchController;

        let (db, doc_id) = setup().await;
        let before = block_count(&db).await;
        let mutator =
            BatchMutator::new(Arc::clone(&db), Arc::new(db.new_txn(false).await.unwrap())).await;
        let mut doc = mutator
            .get_for_update("Status", &doc_id)
            .await
            .unwrap()
            .unwrap();
        doc.set_write_preparation(Arc::new(document::WritePreparation::new(1, 1)));
        let result = mutator
            .update("Status", doc, fields(&["state", "detail"]))
            .await
            .unwrap();
        mutator.commit().await.unwrap();

        assert_eq!(result.fields_modified, 0);
        assert!(result.commit_cid.is_none());
        assert!(result.document.write_preparation().is_none());
        assert_eq!(block_count(&db).await, before);
    })
    .unwrap()
}

#[test]
fn batch_update_writes_only_the_changed_field() {
    workers::block_on(async {
        use db::write::autocommit::batch::BatchMutator;
        use query::mutator::MutationBatchController;

        let (db, doc_id) = setup().await;
        let before = block_count(&db).await;
        let mutator =
            BatchMutator::new(Arc::clone(&db), Arc::new(db.new_txn(false).await.unwrap())).await;
        let mut doc = mutator
            .get_for_update("Status", &doc_id)
            .await
            .unwrap()
            .unwrap();
        doc.set("state", NormalValue::String("busy".into()))
            .unwrap();
        let result = mutator
            .update("Status", doc, fields(&["state", "detail"]))
            .await
            .unwrap();
        mutator.commit().await.unwrap();

        assert_eq!(result.fields_modified, 1);
        assert_eq!(block_count(&db).await, before + 2);
        assert_eq!(
            result.document.get("detail"),
            Some(&NormalValue::String("boot".into()))
        );
    })
    .unwrap()
}
