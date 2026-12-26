use crdt::field::testing::check_field_crdt;
use crdt::{Crdts, FieldCrdt, FieldCrdtError, JsonField};
use defra_core::block::CrdtDelta;
use defra_core::block_delta::{JsonDeltaPayload, LwwDeltaPayload, TextDeltaPayload};
use defra_core::json_crdt::{JsonEdit, JsonOp, MAX_JSON_PATH_DEPTH};
use document::{FieldOp, NormalValue};
use proptest::prelude::*;
use schema::{CType, FieldDescription, FieldKind};
use serde_json::{json, Value};

fn field() -> FieldDescription {
    FieldDescription::new("1", "meta", FieldKind::json(), CType::Json)
}

fn json_crdt() -> &'static dyn FieldCrdt {
    crdt::field::native(CType::Json).unwrap()
}

fn values(values: &[Value]) -> Vec<NormalValue> {
    values.iter().cloned().map(NormalValue::Json).collect()
}

#[test]
fn json_meets_the_contract() {
    check_field_crdt(
        json_crdt(),
        &field(),
        &values(&[json!({"a": 1, "b": {"c": 2}}), json!(5)]),
        &values(&[
            json!({"a": 2, "b": {"c": 2}}),
            json!({"b": {"d": [1, 2]}}),
            json!("text"),
        ]),
    );
}

/// The ID a Json block's operation takes is #2150's block ID, byte for byte,
/// so data written before Json became a tagged type still merges.
#[test]
fn a_json_op_id_is_the_block_id_json_blocks_were_written_with() {
    let tagged = json_crdt().tagged().expect("Json is tagged");
    let hex = |bytes: Vec<u8>| -> String { bytes.iter().map(|b| format!("{b:02x}")).collect() };
    assert_eq!(
        hex(tagged.op_id(3, &[vec![1, 0x71, 0x12], vec![1, 0x55]], b"json ops")),
        "6a4275e21a9b038a024aa1c1db0ff1f2b82ceb3ebf5a55e7c3e2b08bda48d46a"
    );
    assert_eq!(
        hex(tagged.op_id(1, &[], b"")),
        "9e3d2c0f8d5e3c41b566eba970a28524fb384c5fd714e37e168c0dedefd020ee"
    );
}

#[test]
fn json_is_tagged_and_not_causal() {
    assert!(json_crdt().tagged().is_some());
    assert!(json_crdt().causal().is_none());
}

fn json_block() -> CrdtDelta {
    CrdtDelta::Json(JsonDeltaPayload {
        field_name: "meta".into(),
        priority: 1,
        collection_version_id: "v".into(),
        data: Vec::new(),
    })
}

/// A Json block is read only for a Json field, and a Json field reads no
/// block of another family.
#[test]
fn a_json_block_is_refused_like_any_other_family() {
    let refusal = |delta: &CrdtDelta, declared| match delta_crdt(delta, declared) {
        Err(error) => error.to_string(),
        Ok(ctype) => panic!("{declared} accepted a {} block", ctype),
    };
    let json = json_block();
    for declared in [
        CType::LwwRegister,
        CType::PCounter,
        CType::PnCounter,
        CType::Text,
    ] {
        assert_eq!(
            refusal(&json, declared),
            format!("field 'meta' is declared {declared}, but its block is of type json")
        );
    }
    for declared in [CType::Json, CType::None] {
        assert_eq!(delta_crdt(&json, declared).ok(), Some(CType::Json));
    }
    let lww = CrdtDelta::Lww(LwwDeltaPayload {
        field_name: "meta".into(),
        priority: 1,
        collection_version_id: "v".into(),
        data: Vec::new(),
    });
    let text = CrdtDelta::Text(TextDeltaPayload {
        field_name: "meta".into(),
        priority: 1,
        collection_version_id: "v".into(),
        data: Vec::new(),
    });
    assert_eq!(
        refusal(&lww, CType::Json),
        "field 'meta' is declared Json, but its block is of type LWW"
    );
    assert_eq!(
        refusal(&text, CType::Json),
        "field 'meta' is declared Json, but its block is of type text"
    );
}

/// A named set on a Json field sets each leaf at its path and leaves every
/// other key alone; a written value replaces the field's; a path delete
/// removes one path. Only Json takes path edits.
#[test]
fn a_json_field_takes_sets_and_path_edits() {
    let json = json_crdt();
    let field = field();
    let current = NormalValue::Json(json!({"a": 1, "b": {"c": 2}, "s": 5}));
    let named = json
        .named_op(FieldOp::Set(NormalValue::Json(
            json!({"b": {"d": 3}, "s": {"t": 1}}),
        )))
        .unwrap();
    assert_eq!(
        json.apply(&field, Some(&current), &named).unwrap(),
        NormalValue::Json(json!({"a": 1, "b": {"c": 2, "d": 3}, "s": {"t": 1}}))
    );
    let replaced = json.op(NormalValue::Json(json!({"z": 0})), false).unwrap();
    assert_eq!(
        json.apply(&field, Some(&current), &replaced).unwrap(),
        NormalValue::Json(json!({"z": 0}))
    );
    let delete = FieldOp::Paths(vec![JsonOp {
        path: vec!["b".into(), "c".into()],
        edit: JsonEdit::Delete,
    }]);
    assert_eq!(json.named_op(delete.clone()).unwrap(), delete);
    assert_eq!(
        json.apply(&field, Some(&current), &delete).unwrap(),
        NormalValue::Json(json!({"a": 1, "b": {}, "s": 5}))
    );
    for op in [
        FieldOp::Increment(NormalValue::Int(1)),
        FieldOp::Edit(Vec::new()),
    ] {
        assert!(json.named_op(op).is_err());
    }
    for ctype in [CType::LwwRegister, CType::Text, CType::PnCounter] {
        let message = crdt::field::native(ctype)
            .unwrap()
            .named_op(delete.clone())
            .unwrap_err()
            .to_string();
        assert!(message.contains("do not support path edits"), "{message}");
    }
}

#[test]
fn only_a_json_field_has_conflicts() {
    let lww = FieldDescription::new("1", "meta", FieldKind::string(), CType::LwwRegister);
    let message = JsonField::conflicts(&lww, None).unwrap_err().to_string();
    assert_eq!(
        message,
        "LwwRegister fields do not support conflict queries"
    );
    assert_eq!(JsonField::conflicts(&field(), None).unwrap(), Vec::new());
}

fn json_value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        (0i64..3).prop_map(Value::from),
        "[a-b]{0,2}".prop_map(Value::from),
        proptest::collection::vec((0i64..2).prop_map(Value::from), 0..2).prop_map(Value::from),
    ];
    leaf.prop_recursive(2, 6, 3, |inner| {
        proptest::collection::btree_map("[a-c]", inner, 0..3)
            .prop_map(|map| Value::Object(map.into_iter().collect()))
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn json_merge_laws_hold(
        stored in proptest::collection::vec(json_value(), 1..3),
        inputs in proptest::collection::vec(json_value(), 1..4),
    ) {
        check_field_crdt(json_crdt(), &field(), &values(&stored), &values(&inputs));
    }
}

/// A write of a map over a value whose map is only implied by a concurrent
/// edit below it (`{"a": null}` racing `""`) still reads as the map written.
#[test]
fn a_map_written_over_an_implied_map_reads_as_written() {
    check_field_crdt(
        json_crdt(),
        &field(),
        &[NormalValue::Null],
        &values(&[json!({}), json!({"a": null}), json!("")]),
    );
}

/// Two path edits of one Json field in one write stack in order, as #2150's
/// edit_json calls did, and a later set drops them.
#[test]
fn json_path_edits_in_one_write_stack_in_order() {
    let collection = schema::CollectionBuilder::new("Test", "bafytest")
        .field(field())
        .build();
    let op = |path: &[&str], edit| JsonOp {
        path: path.iter().map(|key| key.to_string()).collect(),
        edit,
    };
    let mut doc = document::Document::new(collection);
    doc.edit("meta", FieldOp::Paths(vec![op(&["a"], JsonEdit::Delete)]))
        .unwrap();
    doc.edit(
        "meta",
        FieldOp::Paths(vec![op(&["b", "c"], JsonEdit::Set(json!(2)))]),
    )
    .unwrap();
    let pending = doc.pending_op("meta").unwrap();
    assert_eq!(
        pending,
        &FieldOp::Paths(vec![
            op(&["a"], JsonEdit::Delete),
            op(&["b", "c"], JsonEdit::Set(json!(2))),
        ])
    );
    assert_eq!(
        json_crdt()
            .apply(
                &field(),
                Some(&NormalValue::Json(json!({"a": 1, "b": {}}))),
                pending
            )
            .unwrap(),
        NormalValue::Json(json!({"b": {"c": 2}}))
    );
    doc.edit("meta", FieldOp::Set(NormalValue::Json(json!(1))))
        .unwrap();
    assert_eq!(doc.pending_op("meta"), None, "a set drops the edits");
}

/// A delete through a missing path creates nothing, so a later set of an
/// empty map in the same write still makes its block, which the set
/// replacing the path no longer needs the delete in.
#[test]
fn a_delete_through_a_missing_path_leaves_a_later_set_in_the_write() {
    let op = |path: &[&str], edit| JsonOp {
        path: path.iter().map(|key| key.to_string()).collect(),
        edit,
    };
    let empty = NormalValue::Json(json!({}));
    let delete = op(&["a", "b"], JsonEdit::Delete);
    assert_eq!(
        json_crdt()
            .apply(
                &field(),
                Some(&empty),
                &FieldOp::Paths(vec![delete.clone()])
            )
            .unwrap(),
        empty
    );
    let write = FieldOp::Paths(vec![delete.clone(), op(&["a"], JsonEdit::Set(json!({})))]);
    let data = json_crdt()
        .block_data(&field(), &empty, Some(&write))
        .unwrap()
        .unwrap();
    assert_eq!(
        defra_core::json_crdt::decode_ops(&data).unwrap(),
        vec![op(&["a"], JsonEdit::Map)]
    );
    assert_eq!(
        json_crdt().apply(&field(), Some(&empty), &write).unwrap(),
        NormalValue::Json(json!({"a": {}}))
    );
}

fn json_edit() -> impl Strategy<Value = JsonOp> {
    let path = proptest::collection::vec("[a-b]", 1..4);
    let edit = prop_oneof![
        Just(JsonEdit::Delete),
        Just(JsonEdit::Map),
        json_value().prop_map(JsonEdit::Set),
    ];
    (path, edit).prop_map(|(path, edit)| JsonOp { path, edit })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2048))]

    /// The ops a write of several path edits carries land on the stored
    /// state as the value the write reads its edits against, including a
    /// state an earlier path-edit write left, whose maps may be held up only
    /// by the sets below them.
    #[test]
    fn a_path_edit_write_lands_as_it_reads(
        stored in json_value(),
        earlier in proptest::collection::vec(json_edit(), 0..3),
        edits in proptest::collection::vec(json_edit(), 1..4),
    ) {
        let tagged = json_crdt().tagged().expect("Json is tagged");
        let current = NormalValue::Json(stored);
        let state = tagged.state(&field(), 1, &current).unwrap();
        let earlier = FieldOp::Paths(earlier);
        let first = crdt::field::tagged::local_write(tagged, &field(), Some(&state), &earlier, 2, &[vec![0]], 0)
            .unwrap();
        let state = crdt::field::tagged::land(tagged, Some(&state), first.operand).unwrap();
        let op = FieldOp::Paths(edits);
        let write = crdt::field::tagged::local_write(tagged, &field(), Some(&state), &op, 3, &[vec![1]], 1)
            .unwrap();
        prop_assert_eq!(write.value, json_crdt().apply(&field(), Some(&first.value), &op).unwrap());
    }
}

#[test]
fn a_delete_below_a_map_only_its_sets_hold_keeps_the_map() {
    let op = |path: &[&str], edit| JsonOp {
        path: path.iter().map(|key| key.to_string()).collect(),
        edit,
    };
    let tagged = json_crdt().tagged().expect("Json is tagged");
    let state = tagged
        .state(&field(), 1, &NormalValue::Json(json!({})))
        .unwrap();
    let set = FieldOp::Paths(vec![op(&["a", "b"], JsonEdit::Set(json!(1)))]);
    let first =
        crdt::field::tagged::local_write(tagged, &field(), Some(&state), &set, 2, &[vec![0]], 0)
            .unwrap();
    let state = crdt::field::tagged::land(tagged, Some(&state), first.operand).unwrap();
    let delete = FieldOp::Paths(vec![op(&["a", "b"], JsonEdit::Delete)]);
    let write =
        crdt::field::tagged::local_write(tagged, &field(), Some(&state), &delete, 3, &[vec![1]], 1)
            .unwrap();
    assert_eq!(write.value, NormalValue::Json(json!({"a": {}})));
}

/// The type a native node reads a field block as.
fn delta_crdt(delta: &CrdtDelta, declared: CType) -> Result<CType, FieldCrdtError> {
    Crdts::default()
        .delta(delta, declared)
        .map(|crdt| crdt.ctype())
}

fn path_of(depth: usize) -> Vec<String> {
    (0..depth).map(|index| format!("k{index}")).collect()
}

/// A block's bytes written without the checked encoder, as a peer could send
/// them.
fn raw_ops(ops: &[JsonOp]) -> Vec<u8> {
    let mut data = Vec::new();
    ciborium::into_writer(ops, &mut data).unwrap();
    data
}

fn at_path<'value>(value: &'value Value, path: &[String]) -> Option<&'value Value> {
    path.iter()
        .try_fold(value, |node, key| node.as_object()?.get(key))
}

/// The deepest path the JSON CRDT admits lands and reads; one segment more is
/// refused by both the block-state and the effect of a peer's block, in both
/// wire formats, rather than building a value from it.
#[test]
fn a_json_block_path_depth_boundary() {
    let typed = json_crdt();
    let tagged = typed.tagged().expect("Json is tagged");
    let field = field();
    let op = |depth: usize| JsonOp {
        path: path_of(depth),
        edit: JsonEdit::Set(json!(7)),
    };
    let plain = raw_ops(&[op(MAX_JSON_PATH_DEPTH)]);
    let write = {
        let mut data = Vec::new();
        ciborium::into_writer(
            &serde_json::json!({"nonce": 1, "ops": [op(MAX_JSON_PATH_DEPTH)]}),
            &mut data,
        )
        .unwrap();
        data
    };
    for data in [&plain, &write] {
        let state = tagged
            .effect(&field, None, data, b"id", 1, &|_| true)
            .expect("a path of the limit is admitted");
        let value = typed
            .materialize(state.part())
            .and_then(|value| value.as_json().cloned())
            .expect("it materializes");
        assert_eq!(
            at_path(&value, &path_of(MAX_JSON_PATH_DEPTH)),
            Some(&json!(7))
        );
        assert!(typed.block_state(&field, 1, data).is_ok());
    }

    let too_deep = |data: &[u8]| {
        let error = tagged
            .effect(&field, None, data, b"id", 1, &|_| true)
            .expect_err("a path past the limit is refused");
        assert_eq!(
            error.to_string(),
            format!(
                "JSON value nests {} containers; maximum is {MAX_JSON_PATH_DEPTH}",
                MAX_JSON_PATH_DEPTH + 1
            )
        );
        assert!(matches!(
            error,
            FieldCrdtError::Core(defra_core::Error::JsonPathTooDeep { .. })
        ));
        assert!(typed.block_state(&field, 1, data).is_err());
    };
    let deep = vec![
        JsonOp {
            path: vec!["a".into()],
            edit: JsonEdit::Map,
        },
        op(MAX_JSON_PATH_DEPTH + 1),
    ];
    too_deep(&raw_ops(&deep));
    let mut deep_write = Vec::new();
    ciborium::into_writer(
        &serde_json::json!({"nonce": 1, "ops": deep}),
        &mut deep_write,
    )
    .unwrap();
    too_deep(&deep_write);
}

/// A local write that would make a path deeper than the limit is refused
/// before it is encoded; a scalar at the same path is written.
#[test]
fn local_json_path_expansion_obeys_depth_limit() {
    let typed = json_crdt();
    let field = field();
    let path = path_of(MAX_JSON_PATH_DEPTH);
    let expanded = FieldOp::Paths(vec![JsonOp {
        path: path.clone(),
        edit: JsonEdit::Set(json!({"child": 1})),
    }]);
    assert!(typed
        .block_data(&field, &NormalValue::Null, Some(&expanded))
        .is_err());
    let scalar = FieldOp::Paths(vec![JsonOp {
        path,
        edit: JsonEdit::Set(json!(1)),
    }]);
    let data = typed
        .block_data(&field, &NormalValue::Null, Some(&scalar))
        .expect("a scalar at the limit is written")
        .expect("the write makes a block");
    assert!(typed.block_state(&field, 1, &data).is_ok());
}

#[test]
fn a_delete_below_a_leaf_at_the_limit_does_not_turn_it_into_a_map() {
    let scalar = JsonOp {
        path: path_of(MAX_JSON_PATH_DEPTH),
        edit: JsonEdit::Set(json!(7)),
    };
    let delete = JsonOp {
        path: path_of(MAX_JSON_PATH_DEPTH + 1),
        edit: JsonEdit::Delete,
    };
    let op = FieldOp::Paths(vec![scalar, delete]);
    let value = json_crdt().apply(&field(), None, &op).unwrap();
    assert_eq!(
        at_path(value.as_json().unwrap(), &path_of(MAX_JSON_PATH_DEPTH)),
        Some(&json!(7))
    );
}

/// A genuinely deep visible legacy value is not mistaken for an absent
/// value, but its frontier bytes can still be decoded and kept.
#[test]
fn legacy_deep_json_frontier_is_preserved_but_not_materialized() {
    let typed = json_crdt();
    let tagged = typed.tagged().expect("Json is tagged");
    let field = field();

    // Persisted legacy layout, rather than a block received from a peer.
    let legacy_bytes = {
        let mut bytes = Vec::new();
        ciborium::into_writer(
            &serde_json::json!({
                "removes": [],
                "entries": [{
                    "path": vec!["a"; MAX_JSON_PATH_DEPTH + 1],
                    "block": [1u8, 2],
                    "priority": 1,
                    "edit": {"set": 1},
                    "seen": [],
                }],
            }),
            &mut bytes,
        )
        .unwrap();
        bytes
    };
    let legacy = crdt::stored::StoredField {
        name: field.name.clone(),
        kind: crdt::stored::ValueKind::Json,
        priority: 1,
        value: legacy_bytes,
    };
    let opaque = typed.materialize(legacy.part()).unwrap();
    assert!(
        matches!(&opaque, NormalValue::UnrenderableJson(bytes) if bytes.as_ref() == legacy.value)
    );
    assert!(document::encoding::normal_value_to_cbor(&opaque).is_err());
    assert!(document::encoding::normal_value_to_json(&opaque).is_err());
    assert!(serde_json::to_value(&opaque).is_err());

    // Storage keeps it as structure: the frontier still decodes and encodes
    // without building a value, so an operator that folds state does not have
    // to drop it. A document holding it still encodes and decodes.
    let frontier = defra_core::json_crdt::Frontier::decode(legacy.value.as_slice())
        .expect("the legacy bytes are still a frontier");
    assert!(
        matches!(
            frontier.materialize(),
            Err(defra_core::Error::JsonPathTooDeep { .. })
        ),
        "the core reader distinguishes an over-depth value from absence"
    );
    assert!(frontier.encode().is_ok());
    let document = crdt::stored::StoredDocument {
        fields: [(1, legacy.clone())].into_iter().collect(),
    };
    let encoded = document.encode().expect("a document holding it encodes");
    let decoded = crdt::stored::StoredDocument::decode(&encoded).expect("it decodes");
    assert_eq!(decoded.fields.get(&1), Some(&legacy));

    // Refining it would read it first, so the write is refused instead of
    // being treated as an absent field.
    let write = FieldOp::Paths(vec![JsonOp {
        path: vec!["a".to_string()],
        edit: JsonEdit::Set(json!(1)),
    }]);
    let error = tagged
        .write_data(&field, Some(legacy.part()), &write, 1)
        .expect_err("the legacy state is not refined blindly");
    assert!(matches!(
        error,
        FieldCrdtError::Stored(document::Error::StoredJsonTooDeep)
    ));
    assert!(typed.apply(&field, Some(&opaque), &write).is_err());

    // A whole replacement supersedes the old paths, including when clearing
    // the field. The block must remove the deep set, not just hide it.
    for replacement in [NormalValue::Json(json!({"b": 3})), NormalValue::Null] {
        let op = FieldOp::Set(replacement.clone());
        let prepared =
            crdt::field::tagged::local_write(tagged, &field, Some(&legacy), &op, 2, &[vec![1]], 7)
                .unwrap();
        assert_eq!(prepared.value, replacement);
        let landed = crdt::field::tagged::land(tagged, Some(&legacy), prepared.operand).unwrap();
        assert!(defra_core::json_crdt::Frontier::decode(&landed.value)
            .unwrap()
            .entries()
            .iter()
            .all(|entry| entry.path.len() <= MAX_JSON_PATH_DEPTH));
    }

    // A concurrent winner may already hide that deep value even though its
    // entry is still needed for the frontier's merge semantics.
    let shallow = json!([7]);
    let winner = defra_core::json_crdt::Frontier::default().local_delta(
        &[JsonOp {
            path: vec![],
            edit: JsonEdit::Set(shallow.clone()),
        }],
        b"winner",
        2,
    );
    let mut frontier = frontier;
    frontier.compose(winner);
    assert_eq!(frontier.materialize().unwrap(), Some(shallow));

    // Setting b turns the root into a map. The preview now sees the old
    // branch under a, but the writer saw only the shallow root.
    let state = crdt::stored::StoredField {
        priority: 2,
        value: frontier.encode().unwrap(),
        ..legacy
    };
    let patch = FieldOp::Paths(vec![JsonOp {
        path: vec!["b".into()],
        edit: JsonEdit::Set(json!(2)),
    }]);
    let prepared =
        crdt::field::tagged::local_write(tagged, &field, Some(&state), &patch, 3, &[vec![2]], 8)
            .unwrap();
    assert_eq!(prepared.value, NormalValue::Json(json!({"b": 2})));
    let landed = crdt::field::tagged::land(tagged, Some(&state), prepared.operand).unwrap();
    let landed = defra_core::json_crdt::Frontier::decode(&landed.value).unwrap();
    assert_eq!(landed.materialize().unwrap(), Some(json!({"b": 2})));
    assert!(landed
        .entries()
        .iter()
        .any(|entry| entry.block == b"winner"));
}

#[test]
fn native_json_crdt_values_are_bounded_before_copying_or_expanding() {
    let typed = json_crdt();
    let tagged = typed.tagged().expect("Json is tagged");
    let field = field();

    // The whole-field set path is bounded too, before it becomes ops.
    let too_deep_value = path_of(MAX_JSON_PATH_DEPTH + 1)
        .iter()
        .rev()
        .fold(json!(1), |inner, key| json!({ key.clone(): inner }));
    assert!(typed
        .apply(
            &field,
            None,
            &FieldOp::Set(NormalValue::Json(too_deep_value)),
        )
        .is_err());

    // A nested create value past the limit is refused before it is diffed,
    // by both the first-write encoder and the state builder.
    let nested = path_of(MAX_JSON_PATH_DEPTH + 1)
        .iter()
        .rev()
        .fold(json!(1), |inner, key| json!({ key.clone(): inner }));
    assert!(typed.encode(&NormalValue::Json(nested.clone())).is_err());
    assert!(tagged.state(&field, 1, &NormalValue::Json(nested)).is_err());

    // A stored value is bounded before it is materialized: an over-deep one at
    // a borrow, with no path edits to name it.
    let stored = NormalValue::Json(
        path_of(MAX_JSON_PATH_DEPTH + 1)
            .iter()
            .rev()
            .fold(json!(1), |inner, key| json!({ key.clone(): inner })),
    );
    let error = typed
        .apply(
            &field,
            Some(&stored),
            &FieldOp::Set(NormalValue::Json(json!(1))),
        )
        .expect_err("the stored value is over the limit");
    assert!(matches!(
        error,
        FieldCrdtError::Core(defra_core::Error::JsonPathTooDeep { .. })
    ));

    let collection = schema::CollectionBuilder::new("Test", "bafytest")
        .field(field.clone())
        .build();
    // A document of single-field documents ending in a scalar counts every
    // wrapper it encodes, so 43 of them are one past the limit.
    let mut chained = document::Document::new(collection.clone());
    chained.set("meta", NormalValue::Int(1)).unwrap();
    for _ in 0..42 {
        let mut parent = document::Document::new(collection.clone());
        parent
            .set("meta", NormalValue::Document(Box::new(chained)))
            .unwrap();
        chained = parent;
    }
    let error = typed
        .op(NormalValue::Document(Box::new(chained)), false)
        .expect_err("each wrapper is a container");
    assert!(
        matches!(
            error,
            FieldCrdtError::Core(defra_core::Error::JsonPathTooDeep { depth, .. })
                if depth == MAX_JSON_PATH_DEPTH + 1
        ),
        "{error:?}"
    );

    // A *document* current is measured too, at the depth it is encoded as: a
    // document is two objects and each field a wrapper above the field's
    // value, so a document is one past the limit before its field is.
    let document_at = |json_depth: usize| {
        let mut document = document::Document::new(collection.clone());
        let value = path_of(json_depth)
            .iter()
            .rev()
            .fold(json!(1), |inner, key| json!({ key.clone(): inner }));
        document.set("meta", NormalValue::Json(value)).unwrap();
        document
    };
    // `Document` (1) + `values` (2) + the field wrapper (3) + the value.
    let at_limit = document_at(MAX_JSON_PATH_DEPTH - 3);
    let replacement = FieldOp::Set(NormalValue::Int(1));
    typed
        .apply(
            &field,
            Some(&NormalValue::Document(Box::new(at_limit))),
            &replacement,
        )
        .expect("a document at the limit is admitted");
    let past_limit = document_at(MAX_JSON_PATH_DEPTH - 2);
    let error = typed
        .apply(
            &field,
            Some(&NormalValue::Document(Box::new(past_limit.clone()))),
            &replacement,
        )
        .expect_err("a document one past the limit is refused");
    assert!(
        matches!(
            error,
            FieldCrdtError::Core(defra_core::Error::JsonPathTooDeep { depth, .. })
                if depth == MAX_JSON_PATH_DEPTH + 1
        ),
        "{error:?}"
    );
    // An element array adds its own container: the document that fits on its
    // own is one past the limit inside one.
    let error = typed
        .apply(
            &field,
            Some(&NormalValue::NillableDocumentElementArray(vec![Some(
                document_at(MAX_JSON_PATH_DEPTH - 3),
            )])),
            &replacement,
        )
        .expect_err("an element array counts its own container");
    assert!(matches!(
        error,
        FieldCrdtError::Core(defra_core::Error::JsonPathTooDeep { .. })
    ));
    let error = typed
        .op(NormalValue::Document(Box::new(past_limit)), false)
        .expect_err("the op measures the value it was given");
    assert!(matches!(
        error,
        FieldCrdtError::Core(defra_core::Error::JsonPathTooDeep { .. })
    ));

    // A live value at the limit still writes and reads.
    let at_limit = FieldOp::Paths(vec![JsonOp {
        path: path_of(MAX_JSON_PATH_DEPTH),
        edit: JsonEdit::Set(json!(2)),
    }]);
    let data = typed
        .block_data(&field, &NormalValue::Null, Some(&at_limit))
        .expect("a path at the limit is written")
        .expect("the write makes a block");
    let state = typed.block_state(&field, 1, &data).expect("it is a state");
    assert!(typed.materialize(state.part()).is_some());
}
