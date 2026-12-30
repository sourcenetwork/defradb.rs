//! Integration tests for Document type

use crate::common;

use document::{Document, NormalValue, SDN_NAMESPACE_V0};

#[test]
fn test_new_document() {
    let doc = common::doc(&[]);
    assert!(doc.id().is_none());
    assert!(doc.is_empty());
    assert!(doc.is_dirty());
}

/// A JSON field's value is bounded where it is written: a document copies its
/// values, so a value that nests past the limit must be refused before any
/// later stage could copy it.
#[test]
fn test_set_refuses_a_json_value_past_the_depth_limit() {
    use schema::{CType, CollectionBuilder, FieldDescription, FieldKind};
    let collection = CollectionBuilder::new("Test", "bafytest")
        .field(FieldDescription::new(
            "1",
            "meta",
            FieldKind::json(),
            CType::Json,
        ))
        .build();
    let mut doc = Document::new(collection.clone());
    let value = |depth: usize| {
        (0..depth).rev().fold(
            serde_json::json!(1),
            |inner, key| serde_json::json!({key.to_string(): inner}),
        )
    };
    doc.set("meta", NormalValue::Json(value(125))).unwrap();
    // 127 segments plus an object is exactly the limit.
    doc.edit(
        "meta",
        document::FieldOp::Paths(vec![defra_core::json_crdt::JsonOp {
            path: (0..127).map(|index| index.to_string()).collect(),
            edit: defra_core::json_crdt::JsonEdit::Set(serde_json::json!({"a": 1})),
        }]),
    )
    .unwrap();
    let error = doc
        .set("meta", NormalValue::Json(value(129)))
        .expect_err("129 containers is one past the limit");
    assert!(matches!(
        error,
        document::Error::JsonDepthTooDeep {
            depth: 129,
            limit: 128
        }
    ));
    // A null nillable array is no container; a byte array of one element is
    // two, since each byte string is its own array.
    use document::encoding::normal_value_depth;
    let mut doc = Document::new(collection.clone());
    doc.set("meta", NormalValue::NillableIntArray(None))
        .unwrap();
    assert_eq!(normal_value_depth(&NormalValue::NillableIntArray(None)), 0);
    doc.set("meta", NormalValue::NillableIntArray(Some(vec![1])))
        .unwrap();
    assert_eq!(
        normal_value_depth(&NormalValue::NillableIntArray(Some(vec![1]))),
        1
    );
    doc.set("meta", NormalValue::BytesArray(vec![vec![1, 2]]))
        .unwrap();
    assert_eq!(
        normal_value_depth(&NormalValue::BytesArray(vec![vec![1, 2]])),
        2
    );

    // Refusing a native set must not change the value or stage any write.
    let mut unchanged = Document::new(collection.clone());
    let original = NormalValue::Json(serde_json::json!({"a": 1}));
    unchanged.set("meta", original.clone()).unwrap();
    unchanged.clean();
    let error = unchanged
        .edit(
            "meta",
            document::FieldOp::Paths(vec![defra_core::json_crdt::JsonOp {
                path: (0..129).map(|index| index.to_string()).collect(),
                edit: defra_core::json_crdt::JsonEdit::Set(serde_json::json!(7)),
            }]),
        )
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "JSON value nests 129 containers; maximum is 128"
    );
    assert_eq!(unchanged.get("meta"), Some(&original));
    assert_eq!(unchanged.pending_op("meta"), None);
    assert!(!unchanged.is_dirty());

    // A path edit is bounded where it is taken: its stored value is copied by
    // every later write, so a deep one is refused now.
    // A segment count the answer must report exactly: 200 segments plus the
    // value's one container is 201, and the limit is 128.
    let deep_path = (0..200).map(|index| index.to_string()).collect::<Vec<_>>();
    let error = doc
        .edit(
            "meta",
            document::FieldOp::Paths(vec![defra_core::json_crdt::JsonOp {
                path: deep_path,
                edit: defra_core::json_crdt::JsonEdit::Set(serde_json::json!({"a": 1})),
            }]),
        )
        .expect_err("the path plus the value builds too many containers");
    match error {
        document::Error::JsonDepthTooDeep { depth, limit } => {
            assert_eq!(
                (depth, limit),
                (201, 128),
                "the refusal names the depth that was sent"
            );
        }
        other => panic!("expected a depth refusal, got {other:?}"),
    }

    // A document counts its own containers: the object, `values`, and the
    // wrapper of the field that carries the value.
    let mut nested = Document::new(collection);
    // It fits on its own: 2 + the wrapper + 126 is 129 only once it is
    // wrapped in another document.
    nested.set("meta", NormalValue::Json(value(126))).unwrap();
    let error = doc
        .set("meta", NormalValue::Document(Box::new(nested)))
        .expect_err("a document counts its own containers");
    assert!(matches!(error, document::Error::JsonDepthTooDeep { .. }));

    let plain = CollectionBuilder::new("Plain", "bafyplain")
        .field(FieldDescription::new(
            "1",
            "meta",
            FieldKind::json(),
            CType::LwwRegister,
        ))
        .build();
    let mut plain = Document::new(plain);
    let nested = NormalValue::Json(value(129));
    plain.set("meta", nested.clone()).unwrap();
    assert_eq!(plain.get("meta"), Some(&nested));
}

/// What a value encodes as is what it counts as: a natively built document and
/// its serialization agree on the number of containers.
#[test]
fn test_native_depth_matches_serialized_depth() {
    use document::encoding::normal_value_depth;
    use document::{JsonLeafValue, JsonPath, JsonPathPart, JsonScalarValue};
    use schema::{CType, CollectionBuilder, CrdtName, FieldDescription, FieldKind};

    fn serialized_depth(value: &serde_json::Value) -> usize {
        match value {
            serde_json::Value::Object(map) => {
                1 + map.values().map(serialized_depth).max().unwrap_or(0)
            }
            serde_json::Value::Array(items) => {
                1 + items.iter().map(serialized_depth).max().unwrap_or(0)
            }
            _ => 0,
        }
    }

    let custom = CrdtName::new("scalar").unwrap();
    let collection = CollectionBuilder::new("Test", "bafytest")
        .field(FieldDescription::new(
            "1",
            "meta",
            FieldKind::json(),
            CType::Json,
        ))
        .field(FieldDescription::new(
            "2",
            "tag",
            FieldKind::json(),
            CType::Custom(custom),
        ))
        .build();
    let mut doc = Document::new(collection);

    // A leaf with a named part is its struct, its path array and the part's
    // own object; an index-only path has no third container.
    let named = JsonLeafValue::new(
        JsonPath(vec![JsonPathPart::Property("key".to_string())]),
        JsonScalarValue::Null,
    );
    let indexed = JsonLeafValue::new(JsonPath(vec![JsonPathPart::Index]), JsonScalarValue::Null);
    assert_eq!(
        normal_value_depth(&NormalValue::JsonLeaf(named.clone())),
        serialized_depth(&serde_json::to_value(named).unwrap())
    );
    assert_eq!(
        normal_value_depth(&NormalValue::JsonLeaf(indexed.clone())),
        serialized_depth(&serde_json::to_value(indexed).unwrap())
    );

    // A custom CRDT names itself as an object in the field's wrapper.
    doc.set_unchecked("tag".to_string(), NormalValue::Int(7));
    let native = normal_value_depth(&NormalValue::Document(Box::new(doc.clone())));
    let encoded = serialized_depth(&serde_json::to_value(&doc).unwrap());
    assert_eq!(native, encoded, "{native} vs {encoded}");
}

#[test]
fn test_set_and_get() {
    let mut doc = common::doc(&["active", "age", "name"]);
    doc.set("name", "Alice").unwrap();
    doc.set("age", 30i64).unwrap();
    doc.set("active", true).unwrap();

    assert_eq!(doc.get("name").and_then(|v| v.as_str()), Some("Alice"));
    assert_eq!(doc.get("age").and_then(|v| v.as_int()), Some(30));
    assert_eq!(doc.get("active").and_then(|v| v.as_bool()), Some(true));
    assert!(doc.get("missing").is_none());
}

#[test]
fn test_from_json() {
    let json = r#"{"name": "Bob", "age": 25, "active": true}"#;
    let doc = common::from_json(json).unwrap();

    assert_eq!(doc.get("name").and_then(|v| v.as_str()), Some("Bob"));
    assert_eq!(doc.get("age").and_then(|v| v.as_int()), Some(25));
    assert_eq!(doc.get("active").and_then(|v| v.as_bool()), Some(true));
    // No client-side DocID generation: identity is assigned at save time
    // from the genesis composite block CID.
    assert!(doc.id().is_none());
}

#[test]
fn test_from_json_with_doc_id() {
    let genesis_cid: cid::Cid = "bafyreie7rtdexuf47f633477mfieshkeh5rwnjeommkgqrzl22n6g4bfmm"
        .parse()
        .unwrap();
    let doc_id_str = document::DocID::new_v0(genesis_cid).to_string();

    let json = format!(r#"{{"_docID": "{}", "name": "Test2"}}"#, doc_id_str);
    let doc = common::from_json(&json).unwrap();

    assert_eq!(doc.id().unwrap().to_string(), doc_id_str);
}

#[test]
fn test_to_map() {
    let mut doc = common::doc(&["count", "name"]);
    doc.set("name", "Charlie").unwrap();
    doc.set("count", 42i64).unwrap();

    let map = doc.to_map().unwrap();
    assert_eq!(
        map.get("name"),
        Some(&serde_json::Value::String("Charlie".into()))
    );
    assert_eq!(map.get("count"), Some(&serde_json::json!(42)));
}

#[test]
fn test_to_map_non_finite_float_error() {
    let mut doc = common::doc(&["name", "value"]);
    doc.set("name", "test").unwrap();
    doc.set("value", f64::NAN).unwrap();

    let result = doc.to_map();
    assert!(result.is_err());
}

#[test]
fn test_to_map_infinity_error() {
    let mut doc = common::doc(&["value"]);
    doc.set("value", f64::INFINITY).unwrap();

    let result = doc.to_map();
    assert!(result.is_err());
}

#[test]
fn test_dirty_tracking() {
    let mut doc = common::doc(&["field"]);
    assert!(doc.is_dirty());

    doc.clean();
    assert!(!doc.is_dirty());

    doc.set("field", "value").unwrap();
    assert!(doc.is_dirty());
}

#[test]
fn test_dirty_fields() {
    let mut doc = common::doc(&["field1", "field2"]);
    doc.set("field1", "value1").unwrap();
    doc.set("field2", "value2").unwrap();
    doc.clean();

    doc.set("field1", "new_value").unwrap();

    let dirty: Vec<_> = doc.dirty_fields().collect();
    assert_eq!(dirty.len(), 1);
    assert_eq!(dirty[0].0, "field1");
}

#[test]
fn test_remove_field() {
    let mut doc = common::doc(&["name"]);
    doc.set("name", "Alice").unwrap();
    assert!(doc.has_field("name"));

    doc.remove("name");
    assert!(!doc.has_field("name"));
}

#[test]
fn test_len_and_is_empty() {
    let mut doc = common::doc(&["field"]);
    assert!(doc.is_empty());
    assert_eq!(doc.len(), 0);

    doc.set("field", "value").unwrap();
    assert!(!doc.is_empty());
    assert_eq!(doc.len(), 1);
}

#[test]
fn test_cbor_field_order_independence() {
    // Documents with same content but different field insertion order
    // produce identical canonical CBOR
    let mut doc1 = common::doc(&["a", "b", "c"]);
    doc1.set("a", "first").unwrap();
    doc1.set("b", "second").unwrap();
    doc1.set("c", "third").unwrap();

    let mut doc2 = common::doc(&["a", "b", "c"]);
    doc2.set("c", "third").unwrap(); // Different insertion order
    doc2.set("a", "first").unwrap();
    doc2.set("b", "second").unwrap();

    let mut doc3 = common::doc(&["a", "b", "c"]);
    doc3.set("b", "second").unwrap(); // Another order
    doc3.set("c", "third").unwrap();
    doc3.set("a", "first").unwrap();

    // Canonical CBOR encoding is insertion-order independent — this keeps
    // genesis composite CIDs (and therefore DocIDs) deterministic.
    assert_eq!(doc1.to_cbor().unwrap(), doc2.to_cbor().unwrap());
    assert_eq!(doc2.to_cbor().unwrap(), doc3.to_cbor().unwrap());
}

#[test]
fn test_cbor_encoding() {
    let mut doc = common::doc(&["count", "name"]);
    doc.set("name", "Test").unwrap();
    doc.set("count", 42i64).unwrap();

    let cbor = doc.to_cbor().unwrap();
    assert!(!cbor.is_empty());

    // CBOR should be deterministic
    let cbor2 = doc.to_cbor().unwrap();
    assert_eq!(cbor, cbor2);

    // First byte should be 0xa2 (map with 2 entries)
    assert_eq!(cbor[0], 0xa2, "CBOR should start with map marker");
}

#[test]
fn test_cbor_roundtrip() {
    let mut doc = common::doc(&["active", "age", "name", "score"]);
    doc.set("name", "Alice").unwrap();
    doc.set("age", 30i64).unwrap();
    doc.set("active", true).unwrap();
    doc.set("score", 95.5).unwrap();

    let cbor = doc.to_cbor().unwrap();
    let decoded = common::from_cbor(&cbor).unwrap();

    assert_eq!(
        doc.get("name").and_then(|v| v.as_str()),
        decoded.get("name").and_then(|v| v.as_str())
    );
    assert_eq!(
        doc.get("age").and_then(|v| v.as_int()),
        decoded.get("age").and_then(|v| v.as_int())
    );
    assert_eq!(
        doc.get("active").and_then(|v| v.as_bool()),
        decoded.get("active").and_then(|v| v.as_bool())
    );
    assert_eq!(
        doc.get("score").and_then(|v| v.as_float64()),
        decoded.get("score").and_then(|v| v.as_float64())
    );

    // Decoded document should not be dirty (loaded from storage)
    assert!(!decoded.is_dirty());
}

fn collection_with_json_property() -> std::sync::Arc<schema::CollectionVersion> {
    use schema::{CType, CollectionBuilder, FieldDescription, FieldKind, ScalarKind};

    CollectionBuilder::new("Test", "bafytest")
        .field(FieldDescription::new(
            "0",
            "Name",
            FieldKind::Scalar(ScalarKind::NillableString),
            CType::LwwRegister,
        ))
        .field(FieldDescription::new(
            "1",
            "meta",
            FieldKind::json(),
            CType::Json,
        ))
        .build()
        .into()
}

#[test]
#[mantra_macros::req_test("defra.document.cbor.property_null")]
fn test_cbor_omits_null_json_property() {
    let collection = collection_with_json_property();
    let mut doc = Document::new(collection.clone());
    doc.set("Name", "Alice").unwrap();
    let omitted = doc.to_cbor().unwrap();
    assert_eq!(omitted, GO_STRING_DOC_CBOR);

    doc.set("meta", NormalValue::Null).unwrap();
    assert_eq!(doc.to_cbor().unwrap(), omitted);

    doc.set("meta", NormalValue::Json(serde_json::Value::Null))
        .unwrap();
    let encoded = doc.to_cbor().unwrap();
    assert_eq!(encoded, omitted);

    let input = r#"{"Name":"Alice","meta":null}"#;
    let parsed = Document::from_json_str(input, collection.clone()).unwrap();
    assert_eq!(parsed.to_cbor().unwrap(), omitted);

    let decoded = Document::from_cbor(&encoded, collection).unwrap();
    assert!(!decoded.has_field("meta"));
    assert_eq!(decoded.get("Name").and_then(|v| v.as_str()), Some("Alice"));
    assert_eq!(decoded.to_cbor().unwrap(), encoded);
}

#[test]
#[mantra_macros::req_test("defra.document.cbor.property_null")]
fn test_cbor_preserves_nulls_inside_json_property() {
    let collection = collection_with_json_property();
    let mut doc = Document::new(collection.clone());
    doc.set("Name", "Alice").unwrap();

    for value in [
        serde_json::json!({"member": null}),
        serde_json::json!(["first", null, "last"]),
    ] {
        doc.set("meta", NormalValue::Json(value.clone())).unwrap();
        let encoded = doc.to_cbor().unwrap();
        let decoded = Document::from_cbor(&encoded, collection.clone()).unwrap();
        let fields = decoded.to_map().unwrap();
        assert_eq!(fields["meta"], value);
        assert_eq!(fields["Name"], "Alice");
        assert_eq!(decoded.to_cbor().unwrap(), encoded);
    }
}

#[test]
fn test_cbor_roundtrip_empty_doc() {
    let doc = common::doc(&[]);
    let cbor = doc.to_cbor().unwrap();
    let decoded = common::from_cbor(&cbor).unwrap();

    assert!(decoded.is_empty());
    assert!(!decoded.is_dirty());
}

#[test]
fn test_cbor_roundtrip_arrays() {
    let mut doc = common::doc(&["bools", "ints", "strings"]);
    doc.set("ints", NormalValue::IntArray(vec![1, 2, 3]))
        .unwrap();
    doc.set(
        "strings",
        NormalValue::StringArray(vec!["a".into(), "b".into()]),
    )
    .unwrap();
    doc.set("bools", NormalValue::BoolArray(vec![true, false]))
        .unwrap();

    let cbor = doc.to_cbor().unwrap();
    let decoded = common::from_cbor(&cbor).unwrap();

    assert!(decoded.get("ints").unwrap().is_array());
    assert!(decoded.get("strings").unwrap().is_array());
    assert!(decoded.get("bools").unwrap().is_array());
}

#[test]
fn test_from_cbor_invalid_bytes() {
    let result = common::from_cbor(&[0xff, 0xfe, 0xfd]);
    assert!(result.is_err());
}

#[test]
fn test_from_cbor_not_a_map() {
    // CBOR integer instead of map
    let result = common::from_cbor(&[0x18, 0x2a]); // Integer 42
    assert!(result.is_err());
}

#[test]
fn test_cbor_roundtrip_go_simple_doc() {
    // Decode Go's CBOR and verify we can read it
    let decoded = common::from_cbor(&[
        0xa2, 0x63, 0x41, 0x67, 0x65, 0x18, 0x1a, 0x64, 0x4e, 0x61, 0x6d, 0x65, 0x64, 0x4a, 0x6f,
        0x68, 0x6e,
    ])
    .unwrap();

    assert_eq!(decoded.get("Name").and_then(|v| v.as_str()), Some("John"));
    assert_eq!(decoded.get("Age").and_then(|v| v.as_int()), Some(26));
}

#[test]
fn test_array_fields() {
    let json = r#"{"tags": ["a", "b", "c"], "numbers": [1, 2, 3]}"#;
    let doc = common::from_json(json).unwrap();

    let tags = doc.get("tags");
    assert!(tags.is_some());
    assert!(tags.unwrap().is_array());

    let numbers = doc.get("numbers");
    assert!(numbers.is_some());
    assert!(numbers.unwrap().is_array());
}

// ==========================================================================
// Golden tests for Go wire compatibility
// Generated from Go DefraDB using: go test -v -run TestGenerateRustFixtures ./client/
// ==========================================================================

// SDN Namespace UUID for verification (must match Go's SDNNamespaceV0)
const GO_SDN_NAMESPACE: &str = "c94acbfa-dd53-40d0-97f3-29ce16c333fc";

// Test case 1: Simple document {"Name": "John", "Age": 26}
const GO_SIMPLE_DOC_CBOR: &[u8] = &[
    0xa2, 0x63, 0x41, 0x67, 0x65, 0x18, 0x1a, 0x64, 0x4e, 0x61, 0x6d, 0x65, 0x64, 0x4a, 0x6f, 0x68,
    0x6e,
];

// Test case 2: String-only document {"Name": "Alice"}
const GO_STRING_DOC_CBOR: &[u8] = &[
    0xa1, 0x64, 0x4e, 0x61, 0x6d, 0x65, 0x65, 0x41, 0x6c, 0x69, 0x63, 0x65,
];

// Test case 3: Boolean document {"Active": true}
const GO_BOOL_DOC_CBOR: &[u8] = &[0xa1, 0x66, 0x41, 0x63, 0x74, 0x69, 0x76, 0x65, 0xf5];

// Test case 4: Empty document {}
const GO_EMPTY_DOC_CBOR: &[u8] = &[0xa0];

#[test]
fn test_sdn_namespace_matches_go() {
    assert_eq!(
        SDN_NAMESPACE_V0.to_string(),
        GO_SDN_NAMESPACE,
        "SDN namespace UUID must match Go's SDNNamespaceV0"
    );
}

#[test]
fn test_cbor_matches_go_simple_doc() {
    // Go test case: {"Name": "John", "Age": 26}
    let mut doc = common::doc(&["Age", "Name"]);
    doc.set("Name", "John").unwrap();
    doc.set("Age", 26i64).unwrap();

    let cbor = doc.to_cbor().unwrap();
    assert_eq!(
        cbor, GO_SIMPLE_DOC_CBOR,
        "CBOR encoding must match Go's output.\nRust: {:02x?}\nGo:   {:02x?}",
        cbor, GO_SIMPLE_DOC_CBOR
    );
}

#[test]
fn test_cbor_matches_go_string_doc() {
    // Go test case: {"Name": "Alice"}
    let mut doc = common::doc(&["Name"]);
    doc.set("Name", "Alice").unwrap();

    let cbor = doc.to_cbor().unwrap();
    assert_eq!(
        cbor, GO_STRING_DOC_CBOR,
        "CBOR encoding must match Go's output.\nRust: {:02x?}\nGo:   {:02x?}",
        cbor, GO_STRING_DOC_CBOR
    );
}

#[test]
fn test_cbor_matches_go_bool_doc() {
    // Go test case: {"Active": true}
    let mut doc = common::doc(&["Active"]);
    doc.set("Active", true).unwrap();

    let cbor = doc.to_cbor().unwrap();
    assert_eq!(
        cbor, GO_BOOL_DOC_CBOR,
        "CBOR encoding must match Go's output.\nRust: {:02x?}\nGo:   {:02x?}",
        cbor, GO_BOOL_DOC_CBOR
    );
}

#[test]
fn test_cbor_matches_go_empty_doc() {
    // Go test case: {}
    let doc = common::doc(&[]);

    let cbor = doc.to_cbor().unwrap();
    assert_eq!(
        cbor, GO_EMPTY_DOC_CBOR,
        "CBOR encoding must match Go's output.\nRust: {:02x?}\nGo:   {:02x?}",
        cbor, GO_EMPTY_DOC_CBOR
    );
}

#[test]
fn test_canonical_cbor_key_ordering() {
    // Verify canonical CBOR ordering: shorter keys first, then lexicographic
    // Keys: "z" (1 char), "aa" (2 chars), "ab" (2 chars)
    let mut doc = common::doc(&["aa", "ab", "z"]);
    doc.set("ab", 3i64).unwrap();
    doc.set("z", 1i64).unwrap();
    doc.set("aa", 2i64).unwrap();

    let cbor = doc.to_cbor().unwrap();

    // Expected order: z (1 char), aa (2 chars), ab (2 chars)
    // a3 = map with 3 entries
    // 61 7a = "z"
    // 01 = 1
    // 62 61 61 = "aa"
    // 02 = 2
    // 62 61 62 = "ab"
    // 03 = 3
    let expected = &[
        0xa3, 0x61, 0x7a, 0x01, 0x62, 0x61, 0x61, 0x02, 0x62, 0x61, 0x62, 0x03,
    ];
    assert_eq!(
        cbor, expected,
        "Keys should be sorted by length first, then lexicographically.\nGot: {:02x?}\nExpected: {:02x?}",
        cbor, expected
    );
}

#[test]
fn test_doc_id_string_format() {
    // DocID string should start with "bae-" (base32 encoded version 0x01)
    let genesis_cid: cid::Cid = "bafyreie7rtdexuf47f633477mfieshkeh5rwnjeommkgqrzl22n6g4bfmm"
        .parse()
        .unwrap();
    let doc = Document::with_id(
        document::DocID::new_v0(genesis_cid),
        common::collection(&[]),
    );

    let doc_id_str = doc.id().unwrap().to_string();
    assert!(
        doc_id_str.starts_with("bae-"),
        "DocID should start with 'bae-' prefix, got: {}",
        doc_id_str
    );

    // Should contain a valid UUID after the prefix
    let uuid_part = &doc_id_str[4..]; // Skip "bae-"
    assert!(
        uuid::Uuid::parse_str(uuid_part).is_ok(),
        "DocID should contain valid UUID after prefix, got: {}",
        uuid_part
    );
}

#[test]
fn test_cbor_encoding_matches_go_nested_json() {
    // Go's JSON type encodes numbers as float64, which CBOR canonical
    // encoding with ShortestFloat16 encodes as float16 when possible.
    //
    // Go canonical CBOR output for:
    // {"name": "John", "custom": {"tree": "maple", "age": 250}}
    // where "custom" is stored as NormalValue::Json (Go's JSON type)
    //
    // Expected bytes (37 bytes):
    // a2646e616d65644a6f686e66637573746f6da263616765f95bd06474726565656d61706c65
    //
    // Breakdown:
    // a2                 - map(2)
    // 64 6e616d65        - text(4) "name"
    // 64 4a6f686e        - text(4) "John"
    // 66 637573746f6d    - text(6) "custom"
    // a2                 - map(2)
    // 63 616765          - text(3) "age"
    // f9 5bd0            - float16(250.0)
    // 64 74726565        - text(4) "tree"
    // 65 6d61706c65      - text(5) "maple"
    let expected_hex = "a2646e616d65644a6f686e66637573746f6da263616765f95bd06474726565656d61706c65";
    let expected_bytes: Vec<u8> = (0..expected_hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&expected_hex[i..i + 2], 16).unwrap())
        .collect();

    // Create the same document in Rust
    let json = r#"{"name": "John", "custom": {"tree": "maple", "age": 250}}"#;
    let doc = common::from_json(json).expect("should parse");

    let cbor_bytes = doc.to_cbor().expect("should encode");

    assert_eq!(
        cbor_bytes, expected_bytes,
        "CBOR encoding should match Go's JSON-type canonical encoding"
    );
}

#[test]
fn get_mut_does_not_dirty_on_field_miss() {
    // Regression for #812: Document::get_mut used to unconditionally set
    // is_dirty = true before checking whether the field existed. A caller
    // that probes for an optional field with get_mut and gets None would
    // trigger unnecessary saves + CRDT delta generation without ever
    // modifying the document. Match Go's document.go, which only sets
    // the dirty flag inside doc.set() after a value is written.
    let json = r#"{"name": "Alice"}"#;
    let mut doc = common::from_json(json).expect("should parse");
    doc.clean(); // start from a fully-clean state

    // Probe a field that doesn't exist.
    let missing = doc.get_mut("does_not_exist");
    assert!(missing.is_none(), "missing field must return None");
    assert!(
        !doc.is_dirty(),
        "probing a missing field must not mark the document dirty"
    );

    // Probe a field that exists — now it should mark dirty.
    let present = doc.get_mut("name");
    assert!(present.is_some(), "existing field must return Some");
    assert!(
        doc.is_dirty(),
        "mutating an existing field via get_mut must mark the document dirty"
    );
}

#[test]
fn set_unknown_field_errors() {
    let mut doc = common::doc(&["name"]);
    let err = doc.set("missing", "x").unwrap_err();
    assert!(matches!(err, document::Error::FieldNotExist(ref name) if name == "missing"));
    assert!(err.to_string().contains("does not exist"));
    assert!(doc.is_empty());
}

#[test]
fn set_takes_the_crdt_type_from_the_definition() {
    use schema::{CType, CollectionBuilder, FieldDescription, FieldKind, ScalarKind};

    let collection = CollectionBuilder::new("Counters", "bafycounters")
        .field(FieldDescription::new(
            "0",
            "name",
            FieldKind::Scalar(ScalarKind::NillableString),
            CType::LwwRegister,
        ))
        .field(FieldDescription::new(
            "1",
            "views",
            FieldKind::Scalar(ScalarKind::NillableInt),
            CType::PnCounter,
        ))
        .build();
    let mut doc = Document::new(collection);
    doc.set("views", 1i64).unwrap();
    doc.set("name", "a").unwrap();

    assert_eq!(doc.crdt_type("views"), Some(CType::PnCounter));
    assert_eq!(
        doc.get_field_value("views").unwrap().crdt_type(),
        CType::PnCounter
    );
    assert_eq!(
        doc.get_field_value("name").unwrap().crdt_type(),
        CType::LwwRegister
    );
    assert_eq!(doc.crdt_type("missing"), None);
}

#[test]
fn set_refuses_a_relation_from_its_secondary_side() {
    use schema::{CType, CollectionBuilder, FieldDescription, FieldKind};

    let collection = CollectionBuilder::new("Author", "bafyauthor")
        .field(FieldDescription::new(
            "0",
            "books",
            FieldKind::relation("Book", true),
            CType::None,
        ))
        .build();
    let mut doc = Document::new(collection);
    let err = doc.set("books", NormalValue::Null).unwrap_err();
    assert!(
        matches!(err, document::Error::CannotSetRelationFromSecondarySide(ref name) if name == "books")
    );
    assert!(doc.is_empty());
}

#[test]
fn setting_a_field_drops_its_pending_op() {
    let mut doc = common::doc(&["hits"]);
    doc.edit("hits", document::FieldOp::Increment(NormalValue::Int(3)))
        .unwrap();
    assert!(doc.pending_op("hits").is_some());

    doc.edit("hits", document::FieldOp::Set(NormalValue::Int(10)))
        .unwrap();
    assert!(doc.pending_op("hits").is_none());
    assert_eq!(doc.get("hits"), Some(&NormalValue::Int(10)));
}
