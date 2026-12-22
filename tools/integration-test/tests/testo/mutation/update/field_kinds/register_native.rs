//! Inputs and preconditions not expressible by a JSON UpdateDoc patch.
use db::{AutoCommitMutator, DB};
use document::{Document, NormalValue};
use query::mutator::DocMutator;
use rapidhash::RapidHashSet;
use serde_json::json;
use std::sync::Arc;
use storage::RegolithStore;

async fn fixture(sdl: &str) -> (Arc<DB>, Document) {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    db.add_collection(&defra_core::RequestContext::ambient(), sdl)
        .await
        .unwrap();
    let doc = Document::new(db.require_collection("Item").unwrap().schema_arc());
    (db, doc)
}

fn fields(names: &[&str]) -> RapidHashSet<String> {
    names.iter().map(|name| name.to_string()).collect()
}

#[test]
#[mantra_macros::req_test("defra.crdt.lww_projection.nan")]
fn nan_payloads_do_not_create_a_commit() {
    workers::block_on(async {
        let (db, mut doc) = fixture("type Item { x: Float64 y: Float32 @index }").await;
        let auto = AutoCommitMutator::new(db);
        let set = |doc: &mut Document, payload: u32| {
            doc.set(
                "x",
                NormalValue::Float64(f64::from_bits(0x7ff8_0000_0000_0000 | u64::from(payload))),
            )
            .unwrap();
            doc.set(
                "y",
                NormalValue::Float32(f32::from_bits(0x7fc0_0000 | payload)),
            )
            .unwrap();
        };
        set(&mut doc, 1);
        let id = auto.create("Item", doc).await.unwrap().doc_id;
        for payload in [1, 2] {
            let mut loaded = auto.get_for_update("Item", &id).await.unwrap().unwrap();
            assert!(matches!(loaded.get("x"), Some(NormalValue::Float64(x)) if x.is_nan()));
            assert!(matches!(loaded.get("y"), Some(NormalValue::Float32(y)) if y.is_nan()));
            set(&mut loaded, payload);
            let result = auto
                .update("Item", loaded, fields(&["x", "y"]))
                .await
                .unwrap();
            assert!(result.commit_cid.is_none());
            assert_eq!(result.fields_modified, 0);
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.crdt.lww_projection.float32")]
fn float32_votes_follow_the_stored_precision() {
    workers::block_on(async {
        let (db, mut doc) = fixture("type Item { x: Float32 fixed: Float32 @immutable }").await;
        let auto = AutoCommitMutator::new(db);
        let integer = NormalValue::Int(16_777_217);
        doc.set("x", NormalValue::Float32(1.0)).unwrap();
        doc.set("fixed", integer.clone()).unwrap();
        let id = auto.create("Item", doc).await.unwrap().doc_id;
        let mut patch = auto.get_for_update("Item", &id).await.unwrap().unwrap();
        patch.set("x", integer.clone()).unwrap();
        let result = auto.update("Item", patch, fields(&["x"])).await.unwrap();
        assert!(result.commit_cid.is_some());
        let mut loaded = auto.get_for_update("Item", &id).await.unwrap().unwrap();
        assert_eq!(
            result.document.get("x"),
            Some(&NormalValue::Float32(16_777_216.0))
        );
        assert_eq!(result.document.get("x"), loaded.get("x"));
        for name in ["x", "fixed"] {
            loaded.set(name, integer.clone()).unwrap();
        }
        let repeat = auto
            .update("Item", loaded.clone(), fields(&["x", "fixed"]))
            .await
            .unwrap();
        assert!(repeat.commit_cid.is_none());
        loaded.set("fixed", NormalValue::Int(16_777_218)).unwrap();
        let err = auto
            .update("Item", loaded, fields(&["fixed"]))
            .await
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("immutable field 'fixed' cannot be changed"),
            "{err}"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.crdt.lww_projection.float64")]
fn float64_votes_follow_the_stored_precision() {
    workers::block_on(async {
        let (db, mut doc) =
            fixture("type Item { x: Float64 @index fixed: Float64 @immutable note: String }").await;
        let auto = AutoCommitMutator::new(db);
        doc.set("x", NormalValue::Float64(-0.0)).unwrap();
        doc.set("fixed", NormalValue::Int(7)).unwrap();
        let id = auto.create("Item", doc).await.unwrap().doc_id;
        let mut patch = auto.get_for_update("Item", &id).await.unwrap().unwrap();
        patch.set("x", NormalValue::Int(0)).unwrap();
        patch.set("fixed", NormalValue::Int(7)).unwrap();
        let zero = auto
            .update("Item", patch, fields(&["x", "fixed"]))
            .await
            .unwrap();
        assert_eq!(zero.fields_modified, 1);
        assert!(
            matches!(zero.document.get("x"), Some(NormalValue::Float64(x)) if x.to_bits() == 0)
        );

        let mut patch = zero.document;
        for changed in [true, false] {
            patch
                .set("x", NormalValue::Int(9_007_199_254_740_993))
                .unwrap();
            patch.set("note", "kept").unwrap();
            let result = auto
                .update("Item", patch, fields(&["x", "note"]))
                .await
                .unwrap();
            assert_eq!(result.commit_cid.is_some(), changed);
            assert_eq!(result.fields_modified, if changed { 2 } else { 0 });
            patch = auto.get_for_update("Item", &id).await.unwrap().unwrap();
            for doc in [&result.document, &patch] {
                assert_eq!(doc.id(), Some(&id));
                assert_eq!(
                    doc.get("x"),
                    Some(&NormalValue::Float64(9_007_199_254_740_992.0))
                );
                assert_eq!(doc.get("note"), Some(&NormalValue::String("kept".into())));
            }
        }
        patch.set("fixed", NormalValue::Int(8)).unwrap();
        let err = auto
            .update("Item", patch, fields(&["fixed"]))
            .await
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("immutable field 'fixed' cannot be changed"),
            "{err}"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.crdt.lww_projection.float_arrays")]
fn float_array_updates_return_the_stored_values() {
    use NormalValue::*;
    workers::block_on(async {
        let (db, mut doc) = fixture("type Item { xs: [Float32!] ys: [Float64] }").await;
        let auto = AutoCommitMutator::new(db);
        doc.set("xs", Float32Array(vec![-0.0])).unwrap();
        doc.set("ys", Float64Array(vec![-0.0])).unwrap();
        let id = auto.create("Item", doc).await.unwrap().doc_id;
        let mut patch = auto.get_for_update("Item", &id).await.unwrap().unwrap();
        for (xs, ys, stored_xs, stored_ys) in [
            (
                IntArray(vec![0]),
                IntArray(vec![0]),
                Float32Array(vec![0.0]),
                Float64Array(vec![0.0]),
            ),
            (
                IntArray(vec![16_777_217]),
                IntArray(vec![9_007_199_254_740_993]),
                Float32Array(vec![16_777_216.0]),
                Float64Array(vec![9_007_199_254_740_992.0]),
            ),
            (
                IntArray(vec![]),
                NillableFloat64ElementArray(vec![None, Some(3.0)]),
                JsonArray(vec![]),
                NillableFloat64ElementArray(vec![None, Some(3.0)]),
            ),
            (
                NillableFloat32Array(None),
                IntArray(vec![]),
                Null,
                JsonArray(vec![]),
            ),
        ] {
            for changed in [true, false] {
                patch.set("xs", xs.clone()).unwrap();
                patch.set("ys", ys.clone()).unwrap();
                let result = auto
                    .update("Item", patch, fields(&["xs", "ys"]))
                    .await
                    .unwrap();
                assert_eq!(result.commit_cid.is_some(), changed);
                assert_eq!(result.fields_modified, if changed { 2 } else { 0 });
                patch = auto.get_for_update("Item", &id).await.unwrap().unwrap();
                for doc in [&result.document, &patch] {
                    assert_eq!(doc.id(), Some(&id));
                    assert_eq!(doc.get("xs"), (!stored_xs.is_nil()).then_some(&stored_xs));
                    assert_eq!(doc.get("ys"), Some(&stored_ys));
                }
            }
        }
    })
    .unwrap();
}

async fn reject_stale(auto: &AutoCommitMutator, expected: Document, field: &str) {
    let mut patch = expected.clone();
    patch.set("tag", "wrong").unwrap();
    let selected = auto
        .update_if_fields_unchanged(
            "Item",
            expected.clone(),
            fields(&[field]),
            patch.clone(),
            fields(&["tag"]),
        )
        .await;
    assert!(matches!(
        selected,
        Err(query::QueryError::TransactionConflict(_))
    ));
    let whole = auto
        .update_if_unchanged("Item", expected, patch, fields(&["tag"]))
        .await;
    assert!(matches!(
        whole,
        Err(query::QueryError::TransactionConflict(_))
    ));
}

#[test]
#[mantra_macros::req_test("defra.crdt.lww_projection.unsigned")]
fn adjacent_unsigned_json_votes_conflict() {
    workers::block_on(async {
        let (db, mut doc) = fixture("type Item { meta: JSON tag: String }").await;
        let auto = AutoCommitMutator::new(db);
        let big = 1_u64 << 63;
        let number = |n: u64| NormalValue::Json(json!({"n": n}));
        doc.set("meta", number(big)).unwrap();
        let id = auto.create("Item", doc).await.unwrap().doc_id;
        let mut expected = auto.get_for_update("Item", &id).await.unwrap().unwrap();
        expected.set("meta", number(big + 1)).unwrap();
        reject_stale(&auto, expected, "meta").await;
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.crdt.lww_projection.json_repeat")]
fn integral_json_satisfies_the_precondition() {
    workers::block_on(async {
        let (db, mut doc) = fixture("type Item { meta: JSON tag: String }").await;
        let auto = AutoCommitMutator::new(db);
        doc.set("meta", NormalValue::Json(json!({"n": 1}))).unwrap();
        let id = auto.create("Item", doc).await.unwrap().doc_id;
        let mut expected = auto.get_for_update("Item", &id).await.unwrap().unwrap();
        expected
            .set("meta", NormalValue::Json(json!({"n": 1.0})))
            .unwrap();
        let mut patch = expected.clone();
        patch.set("tag", "accepted").unwrap();
        let result = auto
            .update_if_unchanged("Item", expected, patch, fields(&["tag"]))
            .await
            .unwrap();
        assert!(result.commit_cid.is_some());
        assert_eq!(
            result.document.get("tag"),
            Some(&NormalValue::String("accepted".into()))
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.crdt.lww_projection.mutable_zero")]
fn opposite_zero_sign_is_stale() {
    workers::block_on(async {
        let (db, mut doc) = fixture("type Item { xs: [Float64!] tag: String }").await;
        let auto = AutoCommitMutator::new(db);
        doc.set("xs", NormalValue::Float64Array(vec![0.0])).unwrap();
        let id = auto.create("Item", doc).await.unwrap().doc_id;
        let expected = auto.get_for_update("Item", &id).await.unwrap().unwrap();
        let mut patch = expected.clone();
        patch
            .set("xs", NormalValue::Float64Array(vec![-0.0]))
            .unwrap();
        assert!(auto
            .update("Item", patch, fields(&["xs"]))
            .await
            .unwrap()
            .commit_cid
            .is_some());
        reject_stale(&auto, expected, "xs").await;
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.crdt.lww_projection.offset")]
fn whole_document_save_retains_new_offsets() {
    workers::block_on(async {
        let (db, mut doc) = fixture("type Item { dates: [DateTime!] maybe: [DateTime] }").await;
        let set = |doc: &mut Document, text| {
            let date = document::parse_rfc3339(text).unwrap();
            doc.set("dates", NormalValue::TimeArray(vec![date]))
                .unwrap();
            doc.set(
                "maybe",
                NormalValue::NillableTimeElementArray(vec![None, Some(date)]),
            )
            .unwrap();
        };
        set(&mut doc, "2024-01-01T00:00:00Z");
        let auto = AutoCommitMutator::new(db.clone());
        let id = auto.create("Item", doc).await.unwrap().doc_id;
        let mut patch = auto.get_for_update("Item", &id).await.unwrap().unwrap();
        let east = "2024-01-01T01:00:00+01:00";
        set(&mut patch, east);
        patch.clean();
        let collection = db.require_collection("Item").unwrap();
        let txn = db.new_txn(false).await.unwrap();
        let short = collection
            .resolve_doc_short_id(&txn.systemstore().unwrap(), &id)
            .await
            .unwrap()
            .unwrap();
        collection
            .save_with_datastore(&txn.datastore().unwrap(), &patch, short)
            .await
            .unwrap();
        txn.commit().await.unwrap();
        let stored = auto.get_for_update("Item", &id).await.unwrap().unwrap();
        for (name, index) in [("dates", 0), ("maybe", 1)] {
            let values =
                document::encoding::normal_value_to_json(stored.get(name).unwrap()).unwrap();
            assert_eq!(values[index], east);
        }
    })
    .unwrap();
}
