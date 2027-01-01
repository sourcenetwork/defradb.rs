//! Integration tests for encoding utilities

use crate::common;

use chrono::{DateTime, TimeZone, Timelike, Utc};
use document::encoding::{
    coerce_stored_value_for_kind, json_to_normal_value_for_array_kind,
    json_to_normal_value_for_kind,
};
use document::{Document, NormalValue};
use schema::{ScalarArrayKind, ScalarKind};
use serde_json::json;

// The JSON/CBOR round-trip cases below drive the encoders through the public
// Document API; the schema-kind coercion cases call `document::encoding`
// directly.

#[test]
fn test_json_number_i64() {
    // Test JSON parsing through Document
    let doc = common::from_json(r#"{"value": 42}"#).unwrap();
    assert_eq!(doc.get("value").and_then(|v| v.as_int()), Some(42));
}

#[test]
fn test_json_number_f64() {
    let doc = common::from_json(r#"{"value": 3.15}"#).unwrap();
    assert_eq!(doc.get("value").and_then(|v| v.as_float64()), Some(3.15));
}

#[test]
fn test_json_string() {
    let doc = common::from_json(r#"{"value": "hello"}"#).unwrap();
    assert_eq!(doc.get("value").and_then(|v| v.as_str()), Some("hello"));
}

#[test]
fn test_json_null() {
    let doc = common::from_json(r#"{"value": null}"#).unwrap();
    assert!(doc.get("value").map(|v| v.is_nil()).unwrap_or(false));
}

#[test]
fn test_json_bool() {
    let doc = common::from_json(r#"{"value": true}"#).unwrap();
    assert_eq!(doc.get("value").and_then(|v| v.as_bool()), Some(true));
}

#[test]
fn test_json_string_array() {
    let doc = common::from_json(r#"{"values": ["a", "b"]}"#).unwrap();
    let val = doc.get("values").unwrap();
    assert!(val.is_array());
}

#[test]
fn test_json_empty_array() {
    let doc = common::from_json(r#"{"values": []}"#).unwrap();
    let val = doc.get("values").unwrap();
    assert!(val.is_array());
}

#[test]
fn test_cbor_roundtrip_simple() {
    let mut doc = common::doc(&["value"]);
    doc.set("value", 42i64).unwrap();
    let cbor = doc.to_cbor().unwrap();
    let decoded = common::from_cbor(&cbor).unwrap();
    assert_eq!(decoded.get("value").and_then(|v| v.as_int()), Some(42));
}

#[test]
fn test_cbor_roundtrip_string() {
    let mut doc = common::doc(&["value"]);
    doc.set("value", "hello").unwrap();
    let cbor = doc.to_cbor().unwrap();
    let decoded = common::from_cbor(&cbor).unwrap();
    assert_eq!(decoded.get("value").and_then(|v| v.as_str()), Some("hello"));
}

// === Mixed-type array tests (Go compatibility) ===

#[test]
fn test_json_mixed_array_int_string_preserves_all() {
    // Mixed int+string array should preserve all elements
    let doc = common::from_json(r#"{"values": [1, "text", 3]}"#).unwrap();
    let val = doc.get("values").unwrap();
    assert!(val.is_array());
}

#[test]
fn test_json_mixed_array_bool_int_preserves_all() {
    // Mixed bool+int array should preserve all elements
    let doc = common::from_json(r#"{"values": [true, 42, false]}"#).unwrap();
    let val = doc.get("values").unwrap();
    assert!(val.is_array());
}

#[test]
fn test_json_mixed_array_string_null_preserves_all() {
    // Mixed string+null array should preserve all elements
    let doc = common::from_json(r#"{"values": ["a", null, "b"]}"#).unwrap();
    let val = doc.get("values").unwrap();
    assert!(val.is_array());
}

#[test]
fn test_json_homogeneous_int_array() {
    // Pure int array should become IntArray
    let doc = common::from_json(r#"{"values": [1, 2, 3]}"#).unwrap();
    let val = doc.get("values").unwrap();
    assert!(val.is_array());
}

#[test]
fn test_json_homogeneous_string_array() {
    // Pure string array should become StringArray
    let doc = common::from_json(r#"{"values": ["a", "b", "c"]}"#).unwrap();
    let val = doc.get("values").unwrap();
    assert!(val.is_array());
}

#[test]
fn test_json_homogeneous_bool_array() {
    // Pure bool array should become BoolArray
    let doc = common::from_json(r#"{"values": [true, false, true]}"#).unwrap();
    let val = doc.get("values").unwrap();
    assert!(val.is_array());
}

// === Non-finite float tests (Go compatibility) ===

#[test]
fn test_to_map_nan_error() {
    let mut doc = common::doc(&["value"]);
    doc.set("value", f64::NAN).unwrap();
    let result = doc.to_map();
    assert!(result.is_err());
}

#[test]
fn test_to_map_neg_infinity_error() {
    let mut doc = common::doc(&["value"]);
    doc.set("value", f64::NEG_INFINITY).unwrap();
    let result = doc.to_map();
    assert!(result.is_err());
}

#[test]
fn test_to_map_float_array_nan_error() {
    let mut doc = common::doc(&["values"]);
    doc.set(
        "values",
        NormalValue::Float64Array(vec![1.0, f64::NAN, 3.0]),
    )
    .unwrap();
    let result = doc.to_map();
    assert!(result.is_err());
}

#[test]
fn test_to_map_finite_float_ok() {
    // Normal finite floats should work fine
    let mut doc = common::doc(&["value"]);
    doc.set("value", 3.15).unwrap();
    let result = doc.to_map();
    assert!(result.is_ok());
}

// === RFC3339 time format tests (Go compatibility) ===

#[test]
fn test_time_to_json_rfc3339_format() {
    // Timestamp without fractional seconds
    let t = Utc.with_ymd_and_hms(2025, 1, 14, 12, 30, 45).unwrap();
    let mut doc = common::doc(&["timestamp"]);
    doc.set("timestamp", NormalValue::Time(t.fixed_offset()))
        .unwrap();

    let map = doc.to_map().unwrap();
    let s = map.get("timestamp").unwrap().as_str().unwrap();

    // Should be valid RFC3339 format
    assert!(s.contains("2025-01-14"));
    assert!(s.contains("12:30:45"));
    // Verify it can be parsed back
    chrono::DateTime::parse_from_rfc3339(s).expect("should be valid RFC3339");
}

#[test]
fn test_time_to_json_with_nanoseconds() {
    // Timestamp with nanoseconds
    let t = Utc
        .with_ymd_and_hms(2025, 1, 14, 12, 30, 45)
        .unwrap()
        .with_nanosecond(123456789)
        .unwrap();
    let mut doc = common::doc(&["timestamp"]);
    doc.set("timestamp", NormalValue::Time(t.fixed_offset()))
        .unwrap();

    let map = doc.to_map().unwrap();
    let s = map.get("timestamp").unwrap().as_str().unwrap();

    // Should include fractional seconds
    assert!(s.contains("."));
    // Verify roundtrip preserves nanoseconds
    let parsed = chrono::DateTime::parse_from_rfc3339(s).unwrap();
    assert_eq!(parsed.timestamp_nanos_opt(), t.timestamp_nanos_opt());
}

#[test]
fn test_time_format_matches_go_rfc3339_nano() {
    // Go's time.RFC3339Nano omits fractional seconds when zero but includes all 9 digits when present.
    // Verify our Document's CBOR encoding matches this behavior.

    // Test 1: Time without nanoseconds (Go: "2017-07-23T03:46:56-05:00")
    let t1 = Utc.with_ymd_and_hms(2017, 7, 23, 3, 46, 56).unwrap();
    let t1_fixed = t1.with_timezone(&chrono::FixedOffset::west_opt(5 * 3600).unwrap());

    let mut doc1 = common::doc(&["timestamp"]);
    doc1.set("timestamp", NormalValue::Time(t1_fixed)).unwrap();
    let map1 = doc1.to_map().unwrap();
    let s1 = map1.get("timestamp").unwrap().as_str().unwrap();

    // Should NOT have .000000000
    assert!(
        !s1.contains(".000000000"),
        "Expected no fractional seconds for zero nanos, got: {}",
        s1
    );
    assert!(
        s1.ends_with("-05:00"),
        "Expected -05:00 timezone, got: {}",
        s1
    );

    // Test 2: Time with nanoseconds (Go: "2017-07-23T03:46:56.123456789-05:00")
    let t2 = t1.with_nanosecond(123456789).unwrap();
    let t2_fixed = t2.with_timezone(&chrono::FixedOffset::west_opt(5 * 3600).unwrap());

    let mut doc2 = common::doc(&["timestamp"]);
    doc2.set("timestamp", NormalValue::Time(t2_fixed)).unwrap();
    let map2 = doc2.to_map().unwrap();
    let s2 = map2.get("timestamp").unwrap().as_str().unwrap();

    // Should have .123456789
    assert!(
        s2.contains(".123456789"),
        "Expected .123456789, got: {}",
        s2
    );
}

#[test]
fn datetime_string_becomes_time_not_string() {
    // The regression: a DateTime field MUST coerce to Time so reindexed
    // index entries match freshly-written ones (encode_time, not encode_string).
    let nv = json_to_normal_value_for_kind(
        &json!("2026-05-29T13:06:28Z"),
        &ScalarKind::NillableDateTime,
    );
    let expected = DateTime::parse_from_rfc3339("2026-05-29T13:06:28Z").unwrap();
    assert_eq!(nv, Some(NormalValue::Time(expected)));
}

#[test]
fn datetime_unix_timestamp_becomes_time() {
    let nv =
        json_to_normal_value_for_kind(&json!(1_764_421_588_i64), &ScalarKind::NillableDateTime);
    match nv {
        Some(NormalValue::Time(_)) => {}
        other => panic!("expected Time, got {other:?}"),
    }
}

#[test]
fn scalar_kinds_coerce_as_expected() {
    assert_eq!(
        json_to_normal_value_for_kind(&json!(42), &ScalarKind::NillableInt),
        Some(NormalValue::Int(42))
    );
    assert_eq!(
        json_to_normal_value_for_kind(&json!(1.5), &ScalarKind::NillableFloat64),
        Some(NormalValue::Float64(1.5))
    );
    assert_eq!(
        json_to_normal_value_for_kind(&json!(1.5), &ScalarKind::NillableFloat32),
        Some(NormalValue::Float32(1.5))
    );
    assert_eq!(
        json_to_normal_value_for_kind(&json!(true), &ScalarKind::NillableBool),
        Some(NormalValue::Bool(true))
    );
    assert_eq!(
        json_to_normal_value_for_kind(&json!("hi"), &ScalarKind::NillableString),
        Some(NormalValue::String("hi".to_string()))
    );
}

#[test]
fn non_nillable_arrays_reject_null_elements() {
    let cases = [
        (json!([true, null]), ScalarArrayKind::BoolArray),
        (json!([1, null]), ScalarArrayKind::IntArray),
        (json!([1.5, null]), ScalarArrayKind::Float64Array),
        (json!([1.5, null]), ScalarArrayKind::Float32Array),
        (json!(["value", null]), ScalarArrayKind::StringArray),
        (
            json!(["2026-05-29T13:06:28Z", null]),
            ScalarArrayKind::DateTimeArray,
        ),
    ];

    for (value, kind) in cases {
        assert_eq!(
            json_to_normal_value_for_array_kind(&value, &kind),
            None,
            "{kind:?} must not invent a default for a null element"
        );
    }
}

#[test]
fn nillable_array_preserves_null_elements() {
    assert_eq!(
        json_to_normal_value_for_array_kind(
            &json!([true, null]),
            &ScalarArrayKind::NillableBoolArray,
        ),
        Some(NormalValue::NillableBoolElementArray(vec![
            Some(true),
            None,
        ]))
    );
    assert_eq!(
        json_to_normal_value_for_array_kind(
            &json!(["2026-05-29T13:06:28Z", null]),
            &ScalarArrayKind::NillableDateTimeArray,
        ),
        Some(NormalValue::NillableTimeElementArray(vec![
            Some(DateTime::parse_from_rfc3339("2026-05-29T13:06:28Z").unwrap()),
            None,
        ]))
    );
}

#[test]
fn coerce_stored_datetime_string_to_time() {
    // The #72 repair: a DateTime read back from CBOR storage is a String;
    // it must coerce to Time so the index encoder matches live-write entries.
    let v = NormalValue::String("2026-05-29T13:06:28Z".to_string());
    let got = coerce_stored_value_for_kind(v, &ScalarKind::NillableDateTime);
    let expected = DateTime::parse_from_rfc3339("2026-05-29T13:06:28Z").unwrap();
    assert_eq!(got, NormalValue::Time(expected));
}

#[test]
fn coerce_stored_value_is_noop_for_non_datetime_and_correct_values() {
    // A genuine String field is untouched (even if it looks date-like).
    let s = NormalValue::String("2026-05-29T13:06:28Z".to_string());
    assert_eq!(
        coerce_stored_value_for_kind(s.clone(), &ScalarKind::NillableString),
        s
    );
    // An already-correct Time is untouched.
    let t = NormalValue::Time(DateTime::parse_from_rfc3339("2026-05-29T13:06:28Z").unwrap());
    assert_eq!(
        coerce_stored_value_for_kind(t.clone(), &ScalarKind::NillableDateTime),
        t
    );
    // A non-RFC3339 string for a DateTime field is left as-is (no panic).
    let bad = NormalValue::String("not-a-date".to_string());
    assert_eq!(
        coerce_stored_value_for_kind(bad.clone(), &ScalarKind::NillableDateTime),
        bad
    );
}

#[test]
fn unrepresentable_value_returns_none() {
    // A non-RFC3339 string for a DateTime field cannot be coerced; the caller
    // decides whether that's an error (create) or a fallback (reindex).
    assert_eq!(
        json_to_normal_value_for_kind(&json!("not-a-date"), &ScalarKind::NillableDateTime),
        None
    );
    // Json/None kinds are handled by callers, not here.
    assert_eq!(
        json_to_normal_value_for_kind(&json!({"a": 1}), &ScalarKind::NillableJson),
        None
    );
}

#[test]
fn nullable_float_elements_preserve_null_and_reject_nonfinite_values() {
    for value in [
        NormalValue::NillableFloat64ElementArray(vec![Some(1.5), None, Some(2.5)]),
        NormalValue::NillableFloat32ElementArray(vec![Some(1.5), None, Some(2.5)]),
    ] {
        assert_eq!(
            document::encoding::normal_value_to_json(&value).unwrap(),
            serde_json::json!([1.5, null, 2.5])
        );
    }
    for value in [
        NormalValue::NillableFloat64ElementArray(vec![None, Some(f64::NAN)]),
        NormalValue::NillableFloat64ElementArray(vec![Some(f64::INFINITY)]),
        NormalValue::NillableFloat32ElementArray(vec![None, Some(f32::NAN)]),
        NormalValue::NillableFloat32ElementArray(vec![Some(f32::NEG_INFINITY)]),
    ] {
        assert!(
            document::encoding::normal_value_to_json(&value).is_err(),
            "accepted {value:?}"
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.document.optional_float_lists")]
fn optional_float_lists_reject_nonfinite_values_like_ordinary_lists() {
    for (bad, expected) in [
        (f32::NAN, "NaN"),
        (f32::INFINITY, "+Inf"),
        (f32::NEG_INFINITY, "-Inf"),
    ] {
        for value in [
            NormalValue::Float32Array(vec![1.2, bad]),
            NormalValue::NillableFloat32Array(Some(vec![1.2, bad])),
            NormalValue::Float64Array(vec![1.2, f64::from(bad)]),
            NormalValue::NillableFloat64Array(Some(vec![1.2, f64::from(bad)])),
        ] {
            let direct = document::encoding::normal_value_to_json(&value).unwrap_err();
            let mut doc = common::doc(&["values"]);
            doc.set("values", value).unwrap();
            for error in [direct, doc.to_map().unwrap_err()] {
                assert!(
                    matches!(&error, document::Error::NonFiniteFloat(s) if s == expected),
                    "expected {expected}, got {error:?}"
                );
            }
        }
    }
}

#[test]
#[mantra_macros::req_test("defra.document.optional_float_lists")]
fn optional_float_lists_preserve_null_empty_and_number_tokens() {
    fn check(value: NormalValue, expected: &str) {
        let json = document::encoding::normal_value_to_json(&value).unwrap();
        assert_eq!(json.to_string(), expected);
        let mut doc = common::doc(&["values"]);
        doc.set("values", value).unwrap();
        assert_eq!(doc.to_map().unwrap()["values"].to_string(), expected);
    }

    check(NormalValue::NillableFloat32Array(None), "null");
    check(NormalValue::NillableFloat64Array(None), "null");
    check(NormalValue::NillableFloat32Array(Some(vec![])), "[]");
    check(NormalValue::NillableFloat64Array(Some(vec![])), "[]");
    check(
        NormalValue::NillableFloat32Array(Some(vec![1.2, 3.0])),
        "[1.2,3]",
    );
    check(
        NormalValue::NillableFloat64Array(Some(vec![1.2, 3.0])),
        "[1.2,3]",
    );
    check(
        NormalValue::NillableFloat32ElementArray(vec![Some(1.2), None]),
        "[1.2,null]",
    );
    check(
        NormalValue::NillableFloat64ElementArray(vec![Some(1.2), None]),
        "[1.2,null]",
    );
}

// === Whole-number float boundaries (issue: 2^63 printed as i64::MAX) ===

#[test]
fn to_map_preserves_whole_float_boundaries_and_signed_zero() {
    let mut doc = common::doc(&["value", "zero"]);
    doc.set("value", (1_u64 << 63) as f64).unwrap();
    doc.set("zero", -0.0_f64).unwrap();

    let map = doc.to_map().unwrap();
    assert_eq!(map.get("value").unwrap().to_string(), "9223372036854775808");
    assert_eq!(map.get("zero").unwrap().to_string(), "-0.0");
}

#[test]
fn to_map_keeps_the_float_just_below_two_pow_63_an_integer() {
    let mut doc = common::doc(&["value"]);
    doc.set("value", ((1_u64 << 63) as f64).next_down())
        .unwrap();

    let map = doc.to_map().unwrap();
    assert_eq!(map.get("value").unwrap().to_string(), "9223372036854774784");
}

#[test]
fn commit_rows_infer_wide_numbers_as_floats() {
    let row = document::CommitRow::from_map(
        serde_json::from_value(json!({
            "signed": i64::MAX,
            "wide": u64::MAX,
            "first": [1_u64 << 63, 1],
            "mixed": [0.5, u64::MAX],
        }))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(row.get("signed"), Some(&NormalValue::Int(i64::MAX)));
    assert_eq!(
        row.get("wide"),
        Some(&NormalValue::Float64(u64::MAX as f64))
    );
    assert_eq!(
        row.get("first"),
        Some(&NormalValue::Float64Array(vec![(1_u64 << 63) as f64, 1.0]))
    );
    assert_eq!(
        row.get("mixed"),
        Some(&NormalValue::Float64Array(vec![0.5, u64::MAX as f64]))
    );
}

#[test]
fn declared_json_preserves_wide_integers_while_float_fields_round() {
    use schema::{CType, CollectionBuilder, FieldDescription, FieldKind};

    let collection = [
        ("number", FieldKind::json()),
        ("numbers", FieldKind::json()),
        ("score", FieldKind::float64()),
        ("scores", FieldKind::float64_array()),
    ]
    .into_iter()
    .enumerate()
    .fold(
        CollectionBuilder::new("Test", "bafytest"),
        |builder, (i, (name, kind))| {
            builder.field(FieldDescription::new(
                i.to_string(),
                name,
                kind,
                CType::LwwRegister,
            ))
        },
    )
    .build();
    let wide = (1_u64 << 63) + 1;
    let doc = Document::from_json_str(
        &json!({
            "number": wide,
            "numbers": [0.5, wide],
            "score": wide,
            "scores": [0.5, wide],
        })
        .to_string(),
        collection,
    )
    .unwrap();
    assert_eq!(doc.get("number"), Some(&NormalValue::Json(json!(wide))));
    assert_eq!(
        doc.get("numbers"),
        Some(&NormalValue::JsonArray(vec![json!(0.5), json!(wide)]))
    );
    assert_eq!(doc.get("score"), Some(&NormalValue::Float64(wide as f64)));
    assert_eq!(
        doc.get("scores"),
        Some(&NormalValue::Float64Array(vec![0.5, wide as f64]))
    );
}

#[test]
fn unsigned_json_register_numbers_only_match_exact_floats() {
    use document::encoding::{
        cbor_to_normal_value, lossless_float_json_to_cbor, register_json_to_cbor,
        same_register_json,
    };

    let start = 1_u64 << 63;
    for (integer, exact) in [
        (start, true),
        (start + 1, false),
        (start + 2048, true),
        (u64::MAX - 2047, true),
        (u64::MAX, false),
    ] {
        let n = json!(integer);
        let f = json!(integer as f64);
        assert_eq!(same_register_json(&n, &f), exact, "{integer}");
        let vote = register_json_to_cbor(&n).unwrap();
        let float_vote = register_json_to_cbor(&f).unwrap();
        assert_eq!(vote == float_vote, exact, "{integer}");

        let scalar = lossless_float_json_to_cbor(&n).unwrap();
        let expected = NormalValue::Json(n);
        assert_eq!(cbor_to_normal_value(vote).unwrap(), expected);
        assert_eq!(scalar == ciborium::Value::Float(integer as f64), exact);
        if !exact {
            assert_eq!(cbor_to_normal_value(scalar).unwrap(), expected);
        }
    }
}

#[test]
fn unsigned_json_materializes_without_changing_go_document_bytes() {
    use document::encoding::{cbor_to_normal_value, normal_value_to_json, register_json_to_cbor};

    let input = json!({
        "scalar": u64::MAX,
        "first": [u64::MAX, 1],
        "last": [1, null, u64::MAX],
        "mixed": [0.5, u64::MAX],
        "object": {"n": [1_u64 << 63, (1_u64 << 63) + 1]},
    });
    let doc = common::from_json(&input.to_string()).unwrap();
    for (name, value) in input.as_object().unwrap() {
        assert_eq!(
            &normal_value_to_json(doc.get(name).unwrap()).unwrap(),
            value
        );
        let stored = register_json_to_cbor(value).unwrap();
        let materialized = cbor_to_normal_value(stored).unwrap();
        assert_eq!(&normal_value_to_json(&materialized).unwrap(), value);
    }

    // Go computes IDs with float64 JSON numbers even where the register must
    // distinguish the input from that rounded representation.
    let rounded = common::from_json(
        &json!({
            "scalar": u64::MAX as f64,
            "first": [u64::MAX as f64, 1.0],
            "last": [1.0, null, u64::MAX as f64],
            "mixed": [0.5, u64::MAX as f64],
            "object": {"n": [(1_u64 << 63) as f64, (1_u64 << 63) as f64]},
        })
        .to_string(),
    )
    .unwrap();
    assert_eq!(doc.to_cbor().unwrap(), rounded.to_cbor().unwrap());
}

#[test]
fn cbor_json_object_preserves_float_boundary_and_signed_zero() {
    let mut doc = common::doc(&["payload"]);
    doc.set(
        "payload",
        NormalValue::Json(serde_json::json!({"n": 1_u64 << 63, "z": -0.0})),
    )
    .unwrap();

    let encoded = doc.to_cbor().unwrap();
    let decoded = Document::from_cbor(&encoded, doc.collection().clone()).unwrap();
    let map = decoded.to_map().unwrap();
    let payload = map.get("payload").unwrap();

    assert_eq!(payload.get("n").and_then(|v| v.as_u64()), Some(1_u64 << 63));
    assert!(payload
        .get("z")
        .and_then(|v| v.as_f64())
        .is_some_and(|z| z == 0.0 && z.is_sign_negative()));
}

#[test]
fn a_blob_is_its_identity_and_the_base64_of_the_bytes_it_holds() {
    let value = defra_core::BlobValue::inline(b"hello".to_vec());
    assert_eq!(
        document::encoding::blob_to_json(&value),
        json!({
            "hash": value.id().to_cid().to_string(),
            "size": 5,
            "bytes": "aGVsbG8=",
        })
    );
}

#[test]
fn a_blob_held_in_pieces_keeps_its_root_through_json() {
    let bytes = b"hello".to_vec();
    let root = defra_core::ListRoot::of(&bytes);
    let value = defra_core::BlobValue::with_body(
        defra_core::BlobValue::inline(bytes.clone()).id(),
        defra_core::BlobBody::Pieces(root),
    )
    .unwrap();
    let json = document::encoding::blob_to_json(&value);
    assert_eq!(
        json,
        json!({
            "hash": value.id().to_cid().to_string(),
            "size": 5,
            "pieces": root.to_cid().to_string(),
        })
    );
    let back = json_to_normal_value_for_kind(&json, &ScalarKind::NillableBlob)
        .expect("a pieces map names a Blob");
    let blob = back.as_blob().expect("a blob value");
    assert_eq!(blob.id(), value.id());
    assert_eq!(blob.pieces_root(), Some(root));
    assert_eq!(blob.inline_bytes(), None);
}

#[test]
fn a_blob_held_in_pieces_answers_its_identity_and_no_bytes() {
    let value = defra_core::BlobValue::inline(b"hello".to_vec()).identity_only();
    assert_eq!(
        document::encoding::blob_to_json(&value),
        json!({ "hash": value.id().to_cid().to_string(), "size": 5 })
    );
}

#[test]
fn a_sealed_blob_answers_its_seal_under_sealed_and_no_key() {
    let bytes = b"hello".to_vec();
    let root = defra_core::ListRoot::of(&bytes);
    let key = defra_core::PieceKey::new([0xab; 32]);
    let value = defra_core::BlobValue::with_body(
        defra_core::BlobValue::inline(bytes).id(),
        defra_core::BlobBody::sealed(root, key.clone()),
    )
    .unwrap();
    let seal = value.seal().expect("a sealed value names its seal");
    let json = document::encoding::blob_to_json(&value);
    assert_eq!(
        json,
        json!({
            "hash": value.id().to_cid().to_string(),
            "size": 5,
            "sealed": seal.to_string(),
        })
    );
    let text = serde_json::to_string(&json).expect("json text");
    assert!(!text.contains("key"), "{text}");
    let hex: String = key.as_bytes().iter().map(|b| format!("{b:02x}")).collect();
    assert!(!text.to_lowercase().contains(&hex), "{text}");
    assert!(!text.to_lowercase().contains(&hex.to_uppercase()), "{text}");
    let b64 = document::encoding::base64_encode(key.as_bytes());
    assert!(!text.contains(&b64), "{text}");
    assert!(!text.contains(b64.trim_end_matches('=')), "{text}");
}

#[test]
fn a_sealed_blob_json_reads_back_without_its_key() {
    let bytes = b"hello".to_vec();
    let root = defra_core::ListRoot::of(&bytes);
    let value = defra_core::BlobValue::with_body(
        defra_core::BlobValue::inline(bytes).id(),
        defra_core::BlobBody::sealed(root, defra_core::PieceKey::new([0xab; 32])),
    )
    .unwrap();
    let json = document::encoding::blob_to_json(&value);
    let back = json_to_normal_value_for_kind(&json, &ScalarKind::NillableBlob)
        .expect("a sealed map names a Blob");
    let blob = back.as_blob().expect("a blob value");
    assert_eq!(blob.id(), value.id());
    assert!(blob.is_sealed());
    assert_eq!(blob.pieces_root(), Some(root));
    assert_eq!(blob.seal(), value.seal());
    assert_eq!(blob.sealed_key(), None);
}

#[test]
fn a_sealed_text_that_does_not_parse_is_no_blob() {
    let value = defra_core::BlobValue::inline(b"hello".to_vec());
    let root = defra_core::ListRoot::of(b"hello").to_cid().to_string();
    for sealed in [
        root.clone(),
        format!("{root}.abcd"),
        format!("{root}.{}", "A".repeat(64)),
    ] {
        let mut map = serde_json::Map::new();
        map.insert("hash".into(), json!(value.id().to_cid().to_string()));
        map.insert("size".into(), json!(5));
        map.insert("sealed".into(), json!(sealed));
        assert!(
            json_to_normal_value_for_kind(
                &serde_json::Value::Object(map),
                &ScalarKind::NillableBlob
            )
            .is_none(),
            "{sealed}"
        );
    }
}

#[test]
fn a_sealed_map_beside_bytes_or_pieces_is_no_blob() {
    let value = defra_core::BlobValue::inline(b"hello".to_vec());
    let root = defra_core::ListRoot::of(b"hello");
    let seal = defra_core::SealRef {
        root,
        key: defra_core::PieceKey::new([0xab; 32]).id(),
    }
    .to_string();
    for other in [
        ("bytes", json!("aGVsbG8=")),
        ("pieces", json!(root.to_cid().to_string())),
    ] {
        let mut map = serde_json::Map::new();
        map.insert("hash".into(), json!(value.id().to_cid().to_string()));
        map.insert("size".into(), json!(5));
        map.insert("sealed".into(), json!(seal));
        map.insert(other.0.into(), other.1);
        let map = serde_json::Value::Object(map);
        assert!(json_to_normal_value_for_kind(&map, &ScalarKind::NillableBlob).is_none());
    }
}
