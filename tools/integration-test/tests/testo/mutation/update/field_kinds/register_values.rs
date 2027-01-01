//! A register rewrite compares the values a subsequent read can distinguish.

use integration_test::actions::{AddCollection, AddDoc, Request, UpdateDoc};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::{m, ClientType};
use serde_json::{json, Value};

fn add_item(document: Value) -> AddDoc {
    AddDoc {
        collection: "Item".into(),
        doc_map: Some(document),
        common: Common {
            capture: captures([("doc", "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn update_item(patch: Value) -> UpdateDoc {
    UpdateDoc {
        collection: "Item".into(),
        doc_id: Text::reference("doc"),
        doc_map: patch,
        expected_data: json!({}),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.crdt.lww_projection.blob")]
fn blob_array_ties_match_local_bytes() {
    use document::NormalValue;
    use schema::{CType, FieldDescription, FieldKind};

    let field = FieldDescription::new("1", "payload", FieldKind::blob(), CType::LwwRegister);
    let lww = crdt::field::native(CType::LwwRegister).unwrap();
    for (local, peer) in [(1, 2), (2, 1)] {
        let mut state = lww
            .state(&field, 3, &NormalValue::Bytes(vec![local]))
            .unwrap();
        // A CBOR array of one byte, not the canonical CBOR byte string.
        let incoming = lww.block_state(&field, 3, &[0x81, peer]).unwrap();
        lww.merge(&mut state, incoming).unwrap();
        assert_eq!(
            lww.materialize(state.part()),
            Some(NormalValue::Blob(defra_core::BlobValue::inline(vec![2])))
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.crdt.lww_projection.immutable_datetime")]
fn immutable_datetime_compares_stored_text_with_the_wire_timestamp() {
    use document::NormalValue;
    use schema::{CType, FieldDescription, FieldKind};

    let field = FieldDescription::new("1", "fixed", FieldKind::datetime(), CType::LwwRegister);
    let register = crdt::field::native(CType::LwwRegister).unwrap();
    let text = NormalValue::String("2024-01-01T00:00:00.5Z".into());
    let stored = register.state(&field, 1, &text).unwrap();
    for (timestamp, same) in [
        ("2024-01-01T00:00:00.500+00:00", true),
        ("2024-01-01T01:00:00.500+01:00", false),
        ("2024-01-01T00:00:00.501Z", false),
    ] {
        let value = NormalValue::Time(document::parse_rfc3339(timestamp).unwrap());
        let mut bytes = Vec::new();
        ciborium::into_writer(&value, &mut bytes).unwrap();
        let incoming = register.block_state(&field, 2, &bytes).unwrap();
        assert_eq!(incoming.value == stored.value, same, "{timestamp}");
    }
}

#[test]
#[mantra_macros::req_test("defra.crdt.lww_projection.json_range")]
fn json_block_rejects_integers_below_the_signed_minimum() {
    use schema::{CType, FieldDescription, FieldKind};

    let field = FieldDescription::new("1", "meta", FieldKind::json(), CType::LwwRegister);
    let lww = crdt::field::native(CType::LwwRegister).unwrap();
    // CBOR negative integers encode -1 minus the unsigned argument.
    let mut block = [0x81, 0x3b, 0x80, 0, 0, 0, 0, 0, 0, 0];
    assert_eq!(
        lww.block_state(&field, 1, &block).unwrap_err().to_string(),
        "cannot decode the data of field meta: invalid LWW state"
    );
    block[2..].copy_from_slice(&i64::MAX.to_be_bytes());
    let state = lww.block_state(&field, 1, &block).unwrap();
    assert_eq!(
        lww.materialize(state.part()),
        Some(document::NormalValue::IntArray(vec![i64::MIN]))
    );
}

#[test]
#[mantra_macros::req_test("defra.crdt.lww_projection.index")]
fn unique_float_index_uses_the_stored_value() {
    use document::{Document, NormalValue};
    use query::mutator::DocMutator;
    use std::sync::Arc;
    use storage::RegolithStore;

    workers::block_on(async {
        let db = Arc::new(db::DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type Item { x: Float32 @index(unique: true) tag: String }",
        )
        .await
        .unwrap();
        let schema = db.require_collection("Item").unwrap().schema_arc();
        let item = |tag: &str, value: NormalValue| {
            let mut doc = Document::new(schema.clone());
            doc.set("tag", tag).unwrap();
            doc.set("x", value).unwrap();
            doc
        };
        let auto = db::AutoCommitMutator::new(db);
        let id = auto
            .create("Item", item("first", NormalValue::Int(16_777_217)))
            .await
            .unwrap()
            .doc_id;
        let stored = auto.get_for_update("Item", &id).await.unwrap().unwrap();
        let rounded = NormalValue::Float32(16_777_216.0);
        assert_eq!(stored.get("x"), Some(&rounded));
        let second = item("second", rounded);
        let error = auto.create("Item", second.clone()).await.unwrap_err();
        assert!(auto.delete("Item", &id).await.unwrap().existed);
        let replacement = auto.create("Item", second).await.unwrap();
        assert_ne!(replacement.doc_id, id);
        let query::error::QueryError::UniqueViolation(message) = error else {
            panic!("expected a unique violation, got {error}");
        };
        assert_eq!(
            message,
            format!(
                "can not index a doc's field(s) that violates unique index. DocID: {}, x: Float32(16777216.0)",
                replacement.doc_id
            )
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.crdt.lww_projection.identity")]
fn rejected_register_does_not_reserve_identity() {
    use db::write::autocommit::BatchMutator;
    use document::{Document, NormalValue};
    use query::mutator::{DocMutator, MutationBatchController};
    use std::sync::Arc;
    use storage::RegolithStore;

    workers::block_on(async {
        let db = Arc::new(db::DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type Item { xs: [Float32] }",
        )
        .await
        .unwrap();
        let schema = db.require_collection("Item").unwrap().schema_arc();
        let item = |n| {
            let mut doc = Document::new(schema.clone());
            doc.set(
                "xs",
                NormalValue::NillableFloat32ElementArray(vec![None, Some(n)]),
            )
            .unwrap();
            doc
        };
        let batch = BatchMutator::new(db.clone(), Arc::new(db.new_txn(false).await.unwrap())).await;
        let invalid = item(f32::INFINITY);
        let error = batch.create("Item", invalid.clone()).await.unwrap_err();
        assert!(error.to_string().contains("invalid LWW state"), "{error}");
        let id = batch.create("Item", item(1.0)).await.unwrap().doc_id;
        batch.commit().await.unwrap();

        let auto = db::AutoCommitMutator::new(db);
        assert!(auto.get_for_update("Item", &id).await.unwrap().is_some());
        let retry = auto.create("Item", invalid).await.unwrap_err();
        assert!(retry.to_string().contains("invalid LWW state"), "{retry}");
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.crdt.lww_projection.json_repeat")]
fn repeating_integral_json_keeps_original_commits() {
    let original = json!({"meta": {"a": 1.0}});
    let commits = || Request {
        request: "query { _commits { fieldName cid } }".into(),
        expected_data: json!({
            "_commits": m::unordered(json!([
                {"fieldName": "meta", "cid": m::same("field")},
                {"fieldName": "_C", "cid": m::same("composite")},
            ])),
        }),
        ..Default::default()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..TestCase::from_actions(vec![
            AddCollection {
                sdl: "type Item { meta: JSON }".into(),
                ..Default::default()
            }
            .into(),
            add_item(original.clone()).into(),
            Request {
                request: "query { Item { meta } }".into(),
                expected_data: json!({"Item": [{"meta": {"a": m::number_text("1")}}]}),
                ..Default::default()
            }
            .into(),
            commits().into(),
            update_item(original).into(),
            update_item(json!({"meta": {"a": 1}})).into(),
            commits().into(),
        ])
    }
    .execute();
}

fn positive_zero() -> Value {
    // Ordinary numeric equality treats both signs as zero.
    m::all(json!([0, m::not(m::number_text("-0.0"))]))
}

#[test]
#[mantra_macros::req_test("defra.crdt.lww_projection.immutable_zero")]
fn immutable_registers_reject_zero_sign_changes() {
    let reject = |field: &str, patch| UpdateDoc {
        expected_error: Some(format!("immutable field '{field}' cannot be changed")),
        expected_data: Value::Null,
        ..update_item(patch)
    };
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..TestCase::from_actions(vec![
            AddCollection {
                sdl: "type Item { meta: JSON @immutable x: Float64 @immutable y: Float32 @immutable xs: JSON @immutable }"
                    .into(),
                ..Default::default()
            }
            .into(),
            add_item(json!({"meta": {"a": -0.0}, "x": 0.0, "y": -0.0, "xs": [0.0]})).into(),
            reject("meta", json!({"meta": {"a": 0.0}})).into(),
            reject("x", json!({"x": -0.0})).into(),
            reject("y", json!({"y": 0.0})).into(),
            reject("xs", json!({"xs": [-0.0]})).into(),
            Request {
                request: "query { Item { meta x y xs } }".into(),
                expected_data: json!({"Item": [{
                    "meta": {"a": m::number_text("-0.0")},
                    "x": positive_zero(),
                    "y": m::number_text("-0.0"),
                    "xs": [positive_zero()],
                }]}),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.crdt.lww_projection.mutable_zero")]
fn mutable_registers_store_zero_sign_changes() {
    let values = |zero: Value| json!({"meta": {"a": zero}, "x": zero, "y": zero, "xs": [zero], "ys": [null, zero]});
    let read = |zero| Request {
        request: "query { Item { meta x y xs ys } }".into(),
        expected_data: json!({"Item": [values(zero)]}),
        ..Default::default()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..TestCase::from_actions(vec![
            AddCollection {
                sdl: "type Item { meta: JSON x: Float64 y: Float32 xs: [Float64!] ys: [Float32] }"
                    .into(),
                ..Default::default()
            }
            .into(),
            add_item(values(json!(0.0))).into(),
            update_item(values(json!(-0.0))).into(),
            read(m::number_text("-0.0")).into(),
            update_item(values(json!(0.0))).into(),
            read(positive_zero()).into(),
        ])
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.crdt.lww_projection.immutable_json")]
fn immutable_json_distinguishes_adjacent_integers() {
    // The document read materializes 1.0 as 1. Repeating the original
    // floating-point input must still compare equal after that round trip.
    let original = json!({"meta": {"x": 9_007_199_254_740_992_i64, "a": 1.0}});
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..TestCase::from_actions(vec![
            AddCollection {
                sdl: "type Item { meta: JSON @immutable }".into(),
                ..Default::default()
            }
            .into(),
            add_item(original.clone()).into(),
            update_item(original).into(),
            UpdateDoc {
                collection: "Item".into(),
                doc_id: Text::reference("doc"),
                doc_map: json!({"meta": {"x": 9_007_199_254_740_993_i64, "a": 1.0}}),
                expected_error: Some("immutable field 'meta' cannot be changed".into()),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Item { meta } }".into(),
                expected_data: json!({"Item": [{"meta": {"x": 9_007_199_254_740_992_i64, "a": 1}}]}),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.crdt.lww_projection.offset")]
fn datetime_arrays_keep_replacement_offsets() {
    let utc = "2024-01-01T00:00:00Z";
    let east = "2024-01-01T01:00:00+01:00";
    let replacement = json!({"at": [utc, east], "maybe": [null, east]});
    TestCase {
        id: integration_test::scenario_id!(),
        ..TestCase::from_actions(vec![
            AddCollection {
                sdl: "type Event { at: [DateTime!] maybe: [DateTime] }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Event".into(),
                doc_map: Some(json!({"at": [utc, utc], "maybe": [null, utc]})),
                common: Common {
                    capture: captures([("doc", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            UpdateDoc {
                collection: "Event".into(),
                doc_id: Text::reference("doc"),
                doc_map: replacement.clone(),
                expected_data: json!({}),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Event { at maybe } }".into(),
                expected_data: json!({"Event": [replacement]}),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}
