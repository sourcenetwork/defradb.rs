use crdt::field::{CounterField, LwwField, TextField};
use crdt::stored::{
    document_from_storage, document_from_storage_projected, encode_parts, Part, StoredDocument,
    ValueKind,
};
use crdt::Crdts;
use document::NormalValue;
use schema::CollectionVersion;

const MAGIC: &[u8; 4] = b"DFV\x01";

/// The projection type of a read that keeps every field.
type NoProjection = fn(&str) -> bool;

/// Whether two values of one register store the same state. An absent field
/// stores nothing, as nil does.
fn stores_same(
    left: Option<&NormalValue>,
    right: Option<&NormalValue>,
) -> Result<bool, crdt::FieldCrdtError> {
    let stored = |value: Option<&NormalValue>| {
        LwwField::stored("f".into(), 0, value.unwrap_or(&NormalValue::Null))
            .map(|state| state.value)
    };
    Ok(stored(left)? == stored(right)?)
}

use schema::{CType, CollectionBuilder, FieldDescription, FieldKind, ScalarKind};

fn test_collection() -> CollectionVersion {
    ["name", "same", "count"]
        .iter()
        .enumerate()
        .fold(
            CollectionBuilder::new("Test", "bafytest"),
            |builder, (i, name)| {
                builder.field(FieldDescription::new(
                    i.to_string(),
                    *name,
                    FieldKind::Scalar(ScalarKind::None),
                    CType::LwwRegister,
                ))
            },
        )
        .build()
}

#[test]
fn document_from_storage_materializes_a_stored_document() {
    let mut stored = StoredDocument::default();
    stored.fields.insert(
        1,
        LwwField::stored("name".to_owned(), 1, &NormalValue::String("Ada".to_owned())).unwrap(),
    );
    let bytes = stored.encode().unwrap();

    let document = document_from_storage(&bytes, test_collection(), &Crdts::default()).unwrap();
    assert_eq!(
        document.get("name").and_then(NormalValue::as_str),
        Some("Ada")
    );
}

#[test]
fn values_that_store_alike_compare_the_same_whatever_their_variant() {
    let empty = [
        NormalValue::JsonArray(Vec::new()),
        NormalValue::StringArray(Vec::new()),
        NormalValue::NillableStringArray(Some(Vec::new())),
        NormalValue::NillableStringElementArray(Vec::new()),
        NormalValue::IntArray(Vec::new()),
    ];
    for left in &empty {
        for right in &empty {
            assert!(
                stores_same(Some(left), Some(right)).unwrap(),
                "{left:?} and {right:?}"
            );
        }
    }
    assert!(stores_same(
        Some(&NormalValue::StringArray(vec!["a".to_owned()])),
        Some(&NormalValue::NillableStringArray(Some(
            vec!["a".to_owned()]
        ))),
    )
    .unwrap());
    assert!(stores_same(None, Some(&NormalValue::Null)).unwrap());
    assert!(stores_same(None, Some(&NormalValue::NillableStringArray(None))).unwrap());
}

#[test]
fn values_that_store_differently_compare_as_changed() {
    let empty = NormalValue::JsonArray(Vec::new());
    for other in [
        NormalValue::StringArray(vec!["a".to_owned()]),
        NormalValue::NillableStringArray(None),
        NormalValue::String(String::new()),
    ] {
        assert!(
            !stores_same(Some(&empty), Some(&other)).unwrap(),
            "{other:?}"
        );
    }
    assert!(!stores_same(None, Some(&empty)).unwrap());
    assert!(!stores_same(
        Some(&NormalValue::Int(5)),
        Some(&NormalValue::String("5".to_owned())),
    )
    .unwrap());
}

#[test]
fn document_from_storage_rejects_invalid_field_values() {
    let mut bytes = MAGIC.to_vec();
    bytes.extend_from_slice(&1_u32.to_be_bytes()); // field count
    bytes.extend_from_slice(&1_u32.to_be_bytes()); // field ID
    bytes.push(0); // LWW tag
    bytes.extend_from_slice(&1_u64.to_be_bytes()); // priority
    bytes.extend_from_slice(&4_u32.to_be_bytes());
    bytes.extend_from_slice(b"name");
    bytes.extend_from_slice(&1_u32.to_be_bytes());
    bytes.push(0xff); // invalid CBOR

    assert!(StoredDocument::decode(&bytes).is_none());
    assert!(document_from_storage(&bytes, test_collection(), &Crdts::default()).is_err());
}

#[test]
fn stored_document_rejects_duplicate_field_names() {
    let mut stored = StoredDocument::default();
    for id in [1, 2] {
        stored.fields.insert(
            id,
            LwwField::stored("same".to_owned(), 1, &NormalValue::Null).unwrap(),
        );
    }
    assert!(stored.encode().is_none());

    let mut bytes = MAGIC.to_vec();
    bytes.extend_from_slice(&2_u32.to_be_bytes()); // field count
    for id in [1_u32, 2] {
        bytes.extend_from_slice(&id.to_be_bytes());
        bytes.push(0); // LWW tag
        bytes.extend_from_slice(&1_u64.to_be_bytes()); // priority
        bytes.extend_from_slice(&4_u32.to_be_bytes());
        bytes.extend_from_slice(b"same");
        bytes.extend_from_slice(&0_u32.to_be_bytes()); // null value
    }
    assert!(StoredDocument::decode(&bytes).is_none());
}

/// Borrowed parts encode, after any prefix, exactly as a stored document
/// of the same fields does, and a document they cannot form is refused.
#[test]
fn encoded_parts_are_the_stored_document_of_those_fields() {
    let mut stored = StoredDocument::default();
    stored.fields.insert(
        2,
        CounterField::stored(
            "count".to_owned(),
            ValueKind::Int64,
            7,
            &NormalValue::Int(-3),
        )
        .unwrap(),
    );
    stored.fields.insert(
        5,
        LwwField::stored("name".to_owned(), 9, &NormalValue::String("Ada".to_owned())).unwrap(),
    );
    let parts = || stored.fields.iter().map(|(id, field)| (*id, field.part()));
    assert_eq!(encode_parts(&[], parts()), stored.encode());
    assert_eq!(
        encode_parts(b"pre", parts()).unwrap(),
        [b"pre".as_slice(), &stored.encode().unwrap()].concat()
    );
    let decoded = StoredDocument::decode(&encode_parts(&[], parts()).unwrap()).unwrap();
    assert_eq!(decoded, stored);

    let field = |id: u32, name: &'static str| {
        (
            id,
            Part {
                name,
                kind: ValueKind::Int64,
                priority: 1,
                value: &[0; 8],
            },
        )
    };
    assert!(encode_parts(&[], [field(2, "a"), field(1, "b")].into_iter()).is_none());
    assert!(encode_parts(&[], [field(1, "a"), field(1, "b")].into_iter()).is_none());
    assert!(encode_parts(&[], [field(1, "a"), field(2, "a")].into_iter()).is_none());
    assert!(encode_parts(&[], [field(1, "")].into_iter()).is_none());
    let short = Part {
        name: "a",
        kind: ValueKind::Int64,
        priority: 1,
        value: &[0; 4],
    };
    assert!(encode_parts(&[], std::iter::once((1, short))).is_none());
}

#[test]
fn a_text_operand_replaces_the_stored_text_whatever_its_priority() {
    let text = |priority, value: &str| {
        let mut doc = StoredDocument::default();
        doc.fields.insert(
            1,
            TextField::stored(
                "body".to_owned(),
                priority,
                &NormalValue::String(value.to_owned()),
            )
            .unwrap(),
        );
        doc
    };
    let mut stored = text(5, "zzz");
    stored.apply(text(3, "abc"), &Crdts::default()).unwrap();
    let body = &stored.fields[&1];
    assert_eq!(
        body.materialize(&Crdts::default())
            .as_ref()
            .and_then(NormalValue::as_str),
        Some("abc")
    );
    assert_eq!(body.priority, 5);
    let decoded = StoredDocument::decode(&stored.encode().unwrap()).unwrap();
    assert_eq!(decoded.fields[&1].kind, ValueKind::Text);
    let mut lww = StoredDocument::default();
    lww.fields.insert(
        1,
        LwwField::stored("body".to_owned(), 9, &NormalValue::String("x".to_owned())).unwrap(),
    );
    assert!(text(1, "a").apply(lww, &Crdts::default()).is_none());
}

#[test]
fn proof_lww_preserves_cid_order_and_winner_across_serialization() {
    use crdt::FieldCrdt;

    let field = FieldDescription::new("1", "name", FieldKind::string(), CType::LwwRegister);
    let losing = LwwField
        .block_state_with_digest(&field, 5, &[1; 32], b"\x61z")
        .unwrap();
    let winner = LwwField
        .block_state_with_digest(&field, 5, &[2; 32], b"\x61a")
        .unwrap();
    for (mut state, incoming) in [(losing.clone(), winner.clone()), (winner.clone(), losing)] {
        LwwField.merge(&mut state, incoming).unwrap();
        let document = StoredDocument {
            fields: [(1, state)].into(),
        };
        let decoded = StoredDocument::decode(&document.encode().unwrap()).unwrap();
        let state = &decoded.fields[&1];
        assert_eq!(LwwField::winner_digest(state.part()), Some(&[2; 32]));
        assert_eq!(
            state.materialize(&Crdts::default()),
            Some(NormalValue::String("a".into()))
        );
    }

    let older = LwwField
        .block_state_with_digest(&field, 4, &[3; 32], b"\x61b")
        .unwrap();
    let smaller_cid = LwwField
        .block_state_with_digest(&field, 5, &[1; 32], b"\x61z")
        .unwrap();
    let states = [older, smaller_cid, winner.clone()];
    for [first, second, third] in [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ] {
        let mut left = states[first].clone();
        LwwField.merge(&mut left, states[second].clone()).unwrap();
        LwwField.merge(&mut left, states[third].clone()).unwrap();

        let mut right = states[second].clone();
        LwwField.merge(&mut right, states[third].clone()).unwrap();
        LwwField.merge(&mut right, states[first].clone()).unwrap();
        LwwField.merge(&mut right, winner.clone()).unwrap();

        assert_eq!(left, winner);
        assert_eq!(right, winner);
    }

    let mut legacy = LwwField.block_state(&field, 5, b"\x61z").unwrap();
    assert!(LwwField.merge(&mut legacy, winner).is_none());
}

/// A stored document of `(field ID, name, kind tag, state)` parts, written as
/// the store writes them but without checking the states.
fn raw_document(parts: &[(u32, &str, u8, &[u8])]) -> Vec<u8> {
    let mut bytes = MAGIC.to_vec();
    bytes.extend_from_slice(&(parts.len() as u32).to_be_bytes());
    for (id, name, kind, state) in parts {
        bytes.extend_from_slice(&id.to_be_bytes());
        bytes.push(*kind);
        bytes.extend_from_slice(&1_u64.to_be_bytes());
        bytes.extend_from_slice(&(name.len() as u32).to_be_bytes());
        bytes.extend_from_slice(name.as_bytes());
        bytes.extend_from_slice(&(state.len() as u32).to_be_bytes());
        bytes.extend_from_slice(state);
    }
    bytes
}

const LWW: u8 = 0;
const INT64: u8 = 1;
const ADA: &[u8] = &[0x63, b'A', b'd', b'a'];

/// A field the read does not keep is not decoded: a state that is not CBOR
/// fails a whole read and is no trouble to a read that leaves it.
#[test]
fn a_projected_read_does_not_decode_the_fields_it_leaves() {
    let bytes = raw_document(&[(1, "name", LWW, ADA), (2, "same", LWW, &[0xff])]);
    assert!(document_from_storage(&bytes, test_collection(), &Crdts::default()).is_err());

    let keep_name = |name: &str| name == "name";
    let document = document_from_storage_projected(
        &bytes,
        test_collection(),
        &Crdts::default(),
        Some(keep_name),
    )
    .unwrap();
    assert_eq!(
        document.get("name").and_then(NormalValue::as_str),
        Some("Ada")
    );
    assert!(document.get("same").is_none());
    assert_eq!(document.unread_fields(), 1);

    let whole = document_from_storage_projected(
        &bytes,
        test_collection(),
        &Crdts::default(),
        None::<NoProjection>,
    );
    assert!(whole.is_err(), "no projection reads every field");
}

/// A scan counts the fields a document stores, as Go counts the pairs it
/// fetches. A projected read adds the fields it left to those it kept, and
/// agrees with the whole read on which fields count: one that reads as nil does
/// not, however it is stored.
#[test]
fn a_projected_read_counts_the_fields_a_whole_read_counts() {
    let value = 7_i64.to_be_bytes();
    let documents = [
        raw_document(&[
            (1, "name", LWW, ADA),
            (2, "same", LWW, ADA),
            (3, "count", INT64, &value),
        ]),
        // An emptied register and a legacy CBOR null read as nil.
        raw_document(&[
            (1, "name", LWW, ADA),
            (2, "same", LWW, &[]),
            (3, "count", LWW, &[0xf6]),
        ]),
        raw_document(&[
            (1, "name", LWW, &[]),
            (2, "same", LWW, &[0xf6]),
            (3, "count", LWW, &[]),
        ]),
    ];
    let crdts = Crdts::default();
    for bytes in &documents {
        let whole = document_from_storage(bytes, test_collection(), &crdts).unwrap();
        let kept_sets: [&[&str]; 5] = [
            &[],
            &["name"],
            &["same"],
            &["count"],
            &["name", "same", "count"],
        ];
        for kept in kept_sets {
            let projected = document_from_storage_projected(
                bytes,
                test_collection(),
                &crdts,
                Some(|name: &str| kept.contains(&name)),
            )
            .unwrap();
            assert_eq!(
                projected.field_names().count() + projected.unread_fields(),
                whole.field_names().count(),
                "keeping {kept:?}"
            );
            for name in projected.field_names() {
                assert_eq!(projected.get(name), whole.get(name), "{name}");
            }
        }
    }
}

/// A JSON field reads by its frontier, not its bytes: one set to a value
/// reads as it, and one deleted or set to null reads as a nil that a whole read
/// leaves out of the document. A projected read counts the same fields.
#[test]
fn a_projected_read_counts_json_fields_as_a_whole_read_does() {
    use defra_core::json_crdt::{Frontier, JsonEdit, JsonOp};

    let root = |edit| {
        vec![JsonOp {
            path: Vec::new(),
            edit,
        }]
    };
    let set = |value: serde_json::Value, priority| {
        Frontier::default().local_delta(&root(JsonEdit::Set(value)), b"set", priority)
    };
    let mut cleared = set(serde_json::json!([1, 2]), 1);
    cleared.compose(Frontier::default().local_delta(&root(JsonEdit::Delete), b"del", 2));
    let states = [
        ("a value", set(serde_json::json!([1, 2]), 1)),
        ("a json null", set(serde_json::Value::Null, 1)),
        ("a deleted value", cleared),
    ];

    const JSON: u8 = 5;
    let crdts = Crdts::default();
    for (label, frontier) in states {
        let state = frontier.encode().unwrap();
        let bytes = raw_document(&[(1, "name", LWW, ADA), (2, "same", JSON, &state)]);
        let whole = document_from_storage(&bytes, test_collection(), &crdts).unwrap();
        let projected = document_from_storage_projected(
            &bytes,
            test_collection(),
            &crdts,
            Some(|name: &str| name == "name"),
        )
        .unwrap();
        assert_eq!(
            projected.field_names().count() + projected.unread_fields(),
            whole.field_names().count(),
            "{label}"
        );
    }
}

/// A stored document of one custom-kind part, `state` as its bytes.
fn custom_document(state: &[u8]) -> Vec<u8> {
    let name = crate::custom_tagged::name();
    let name = name.as_str().as_bytes();
    let mut bytes = MAGIC.to_vec();
    bytes.extend_from_slice(&1_u32.to_be_bytes());
    bytes.extend_from_slice(&1_u32.to_be_bytes());
    bytes.push(6); // custom kind
    bytes.push(name.len() as u8);
    bytes.extend_from_slice(name);
    bytes.extend_from_slice(&1_u64.to_be_bytes());
    bytes.extend_from_slice(&4_u32.to_be_bytes());
    bytes.extend_from_slice(b"same");
    bytes.extend_from_slice(&(state.len() as u32).to_be_bytes());
    bytes.extend_from_slice(state);
    bytes
}

/// A custom CRDT whose state materializes to a nil is absent from a whole
/// read, so a projected read counts it no more than it counts a native nil.
#[test]
fn a_projected_read_counts_custom_fields_as_a_whole_read_does() {
    use crdt::field::Registration;
    use defra_core::json_crdt::{Frontier, JsonEdit, JsonOp};

    let root = |edit| {
        vec![JsonOp {
            path: Vec::new(),
            edit,
        }]
    };
    let set = |value: serde_json::Value, priority| {
        Frontier::default().local_delta(&root(JsonEdit::Set(value)), b"set", priority)
    };
    let mut cleared = set(serde_json::json!({"a": 1}), 1);
    cleared.compose(Frontier::default().local_delta(&root(JsonEdit::Delete), b"del", 2));
    let states = [
        ("a value", set(serde_json::json!({"a": 1}), 1)),
        ("a deleted value", cleared),
    ];
    let crdts = Crdts::new([Registration::new(crate::custom_tagged::CustomJson)]).unwrap();
    for (label, frontier) in states {
        let state = frontier.encode().unwrap();
        let bytes = custom_document(&state);
        let whole = document_from_storage(&bytes, test_collection(), &crdts).unwrap();
        let projected = document_from_storage_projected(
            &bytes,
            test_collection(),
            &crdts,
            Some(|name: &str| name == "name"),
        )
        .unwrap();
        assert_eq!(
            projected.field_names().count() + projected.unread_fields(),
            whole.field_names().count(),
            "{label}"
        );
    }
}
