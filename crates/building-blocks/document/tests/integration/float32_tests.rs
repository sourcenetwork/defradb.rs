//! A `Float32` field reads back as the `f32` it stored and renders as Go
//! renders a `float32`: `1.2`, not `1.2000000476837158` (#2360).

use document::encoding::{normal_value_to_json, retype_float32, widen_f32};
use document::{Document, FieldValue, NormalValue};
use schema::{CType, CollectionBuilder, FieldDescription, FieldKind, ScalarArrayKind, ScalarKind};
use serde_json::json;

fn float32_collection() -> schema::CollectionVersion {
    float_collection(
        ScalarKind::Float32,
        ScalarArrayKind::Float32Array,
        ScalarArrayKind::NillableFloat32Array,
    )
}

fn float64_collection() -> schema::CollectionVersion {
    float_collection(
        ScalarKind::Float64,
        ScalarArrayKind::Float64Array,
        ScalarArrayKind::NillableFloat64Array,
    )
}

fn float_collection(
    scalar: ScalarKind,
    array: ScalarArrayKind,
    nullable: ScalarArrayKind,
) -> schema::CollectionVersion {
    CollectionBuilder::new("Test", "bafytest")
        .field(FieldDescription::new(
            "1",
            "score",
            FieldKind::Scalar(scalar),
            CType::LwwRegister,
        ))
        .field(FieldDescription::new(
            "2",
            "scores",
            FieldKind::ScalarArray(array),
            CType::LwwRegister,
        ))
        .field(FieldDescription::new(
            "3",
            "maybe",
            FieldKind::ScalarArray(nullable),
            CType::LwwRegister,
        ))
        .build()
}

#[test]
fn widen_f32_renders_the_shortest_decimal() {
    assert_eq!(widen_f32(1.2), 1.2);
    assert_eq!(widen_f32(-3.4e-12), -3.4e-12);
    assert_eq!(widen_f32(f32::MAX), 3.4028235e38);
    assert_eq!(widen_f32(f32::MIN_POSITIVE), 1.1754944e-38);
    assert_eq!(widen_f32(0.0), 0.0);
}

#[test]
fn widen_f32_narrows_back_to_the_same_f32() {
    // Every 4099th bit pattern covers each exponent and sign, subnormals included.
    for bits in (0..=u32::MAX).step_by(4099) {
        let value = f32::from_bits(bits);
        if value.is_finite() {
            assert_eq!(
                (widen_f32(value) as f32).to_bits(),
                value.to_bits(),
                "{value}"
            );
        }
    }
}

#[test]
fn float32_values_render_as_go_renders_them() {
    assert_eq!(
        normal_value_to_json(&NormalValue::Float32(1.2)).unwrap(),
        json!(1.2)
    );
    assert_eq!(
        normal_value_to_json(&NormalValue::Float32Array(vec![1.2, -0.1])).unwrap(),
        json!([1.2, -0.1])
    );
    assert_eq!(
        normal_value_to_json(&NormalValue::NillableFloat32ElementArray(vec![
            None,
            Some(3.3)
        ]))
        .unwrap(),
        json!([null, 3.3])
    );
}

#[test]
fn a_stored_float32_document_reads_back_as_float32() {
    let collection = float32_collection();
    let mut written = Document::new(collection.clone());
    written.set("score", NormalValue::Float32(1.2)).unwrap();
    written
        .set("scores", NormalValue::Float32Array(vec![1.2, 2.5]))
        .unwrap();
    written
        .set(
            "maybe",
            NormalValue::NillableFloat32ElementArray(vec![None, Some(0.1)]),
        )
        .unwrap();
    let bytes = written.to_cbor().unwrap();

    let read = Document::from_cbor(&bytes, collection).unwrap();
    assert_eq!(read.get("score"), Some(&NormalValue::Float32(1.2)));
    assert_eq!(
        read.get("scores"),
        Some(&NormalValue::Float32Array(vec![1.2, 2.5]))
    );
    assert_eq!(
        read.get("maybe"),
        Some(&NormalValue::NillableFloat32ElementArray(vec![
            None,
            Some(0.1)
        ]))
    );
    assert_eq!(
        read.to_cbor().unwrap(),
        bytes,
        "re-encoding is byte-identical"
    );
}

fn overflowing_values() -> impl Iterator<Item = (&'static str, NormalValue)> {
    [1e39, -1e39].into_iter().flat_map(|large| {
        [
            ("score", NormalValue::Float64(large)),
            ("score", NormalValue::NillableFloat64(Some(large))),
            (
                "scores",
                NormalValue::JsonArray(vec![json!(1), json!(large)]),
            ),
            (
                "scores",
                NormalValue::JsonArray(vec![json!(large), json!(1)]),
            ),
            (
                "scores",
                NormalValue::NillableFloat64Array(Some(vec![0.1, large])),
            ),
            (
                "maybe",
                NormalValue::NillableFloat64Array(Some(vec![large, 0.1])),
            ),
            (
                "scores",
                NormalValue::NillableFloat64ElementArray(vec![Some(large)]),
            ),
            ("scores", NormalValue::Float64Array(vec![0.1, large])),
            ("maybe", NormalValue::Float64Array(vec![0.1, large])),
            // A leading null makes the CBOR decoder return a JsonArray.
            (
                "maybe",
                NormalValue::JsonArray(vec![json!(null), json!(large)]),
            ),
            (
                "maybe",
                NormalValue::NillableFloat64ElementArray(vec![Some(0.1), None, Some(large)]),
            ),
        ]
    })
}

fn assert_overflow(err: document::Error, name: &str) {
    assert!(matches!(
        err,
        document::Error::InvalidFieldValue { field, message }
            if field == name && message == "value out of Float32 range"
    ));
}

#[test]
#[mantra_macros::req_test("defra.document.float32_overflow")]
fn from_cbor_rejects_finite_overflow_only_under_float32() {
    for (name, value) in overflowing_values() {
        let wide = float64_collection();
        let mut written = Document::new(wide.clone());
        written.set(name, value).unwrap();
        let bytes = written.to_cbor().unwrap();

        let read = Document::from_cbor(&bytes, wide).unwrap();
        assert_eq!(read.to_map().unwrap(), written.to_map().unwrap());

        let err = Document::from_cbor(&bytes, float32_collection()).unwrap_err();
        assert_overflow(err, name);
    }
}

#[test]
#[mantra_macros::req_test("defra.document.float32_overflow")]
fn from_cbor_narrows_widened_float32_extremes_exactly() {
    for limit in [f32::MAX, -f32::MAX] {
        let mut written = Document::new(float64_collection());
        written
            .set("score", NormalValue::Float64(widen_f32(limit)))
            .unwrap();
        let bytes = written.to_cbor().unwrap();

        let read = Document::from_cbor(&bytes, float32_collection()).unwrap();
        assert_eq!(read.get("score"), Some(&NormalValue::Float32(limit)));
    }
}

#[test]
#[mantra_macros::req_test("defra.document.float32_overflow")]
fn load_preserves_the_entire_wide_value_on_float32_overflow() {
    let mut doc = Document::new(float32_collection());
    for (name, value) in overflowing_values() {
        doc.load(name.into(), value.clone());
        assert_eq!(doc.get(name), Some(&value));
    }
}

#[test]
#[mantra_macros::req_test("defra.document.float32_overflow")]
fn set_refuses_float32_overflow_without_replacing_the_previous_value() {
    let mut doc = Document::new(float32_collection());
    doc.set("score", NormalValue::Float32(1.2)).unwrap();
    doc.set("scores", NormalValue::Float32Array(vec![1.2]))
        .unwrap();
    doc.set(
        "maybe",
        NormalValue::NillableFloat32ElementArray(vec![Some(1.2)]),
    )
    .unwrap();

    doc.clean();
    for (name, value) in overflowing_values() {
        let previous = doc.get(name).unwrap().clone();
        assert_overflow(doc.set(name, value).unwrap_err(), name);
        assert_eq!(doc.get(name), Some(&previous));
        assert!(!doc.is_dirty());
    }
}

#[test]
#[mantra_macros::req_test("defra.document.float32_overflow")]
fn json_float32_range_depends_on_the_whole_array() {
    for field in ["scores", "maybe"] {
        for array in ["[1,1e39]", "[1e39,1]"] {
            let input = format!(r#"{{"{field}":{array}}}"#);
            assert_overflow(
                Document::from_json_str(&input, float32_collection()).unwrap_err(),
                field,
            );
        }
        for array in [vec![json!("x"), json!(1e39)], vec![json!(1e39), json!("x")]] {
            let input = json!({(field): array}).to_string();
            let doc = Document::from_json_str(&input, float32_collection()).unwrap();
            assert_eq!(doc.get(field), Some(&NormalValue::JsonArray(array)));
        }
    }
    let doc = Document::from_json_str(
        r#"{"scores":[1,0.1],"maybe":[1,null,0.1]}"#,
        float32_collection(),
    )
    .unwrap();
    assert_eq!(
        doc.get("scores"),
        Some(&NormalValue::Float32Array(vec![1.0, 0.1]))
    );
    assert_eq!(
        doc.get("maybe"),
        Some(&NormalValue::NillableFloat32ElementArray(vec![
            Some(1.0),
            None,
            Some(0.1)
        ]))
    );
}

#[test]
#[mantra_macros::req_test("defra.document.float32_overflow")]
fn wrapped_float32_values_preserve_nulls_and_narrow_present_numbers() {
    use NormalValue::{
        Float64Array, JsonArray, NillableFloat32, NillableFloat32ElementArray, NillableFloat64,
        NillableFloat64Array, NillableFloat64ElementArray,
    };
    let mut doc = Document::new(float32_collection());
    let mut optional = Document::new(float_collection(
        ScalarKind::NillableFloat32,
        ScalarArrayKind::Float32Array,
        ScalarArrayKind::NillableFloat32Array,
    ));
    for document in [&mut doc, &mut optional] {
        document.set("score", NillableFloat64(Some(0.1))).unwrap();
        assert_overflow(
            document
                .set("score", NillableFloat64(Some(1e39)))
                .unwrap_err(),
            "score",
        );
        assert_eq!(document.get("score"), Some(&NillableFloat32(Some(0.1))));
        document.set("score", NillableFloat64(None)).unwrap();
        assert_eq!(document.get("score"), Some(&NillableFloat64(None)));
    }
    doc.set("maybe", NillableFloat64Array(Some(vec![0.1])))
        .unwrap();
    assert_eq!(
        doc.get("maybe"),
        Some(&NillableFloat32ElementArray(vec![Some(0.1)]))
    );
    for (field, value) in [
        ("maybe", NillableFloat64Array(None)),
        ("scores", JsonArray(vec![json!(1e39), json!(null)])),
        (
            "scores",
            NillableFloat64ElementArray(vec![None, Some(1e39)]),
        ),
        ("score", Float64Array(vec![1e39])),
        ("scores", NillableFloat64(Some(1e39))),
    ] {
        doc.set(field, value.clone()).unwrap();
        assert_eq!(doc.get(field), Some(&value));
    }
}

#[test]
#[mantra_macros::req_test("defra.document.float32_overflow")]
fn existing_non_finite_numbers_are_not_float32_overflow() {
    let mut doc = Document::new(float32_collection());
    for n in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        doc.set("score", NormalValue::Float64(n)).unwrap();
        let stored = doc.get("score").unwrap().as_float32().unwrap();
        assert!(stored.is_nan() && n.is_nan() || f64::from(stored) == n);
    }
}

#[test]
fn retype_leaves_other_kinds_and_values_alone() {
    let float64 = FieldKind::Scalar(ScalarKind::Float64);
    assert_eq!(
        retype_float32(NormalValue::Float64(1.2), &float64),
        NormalValue::Float64(1.2)
    );
    let float32 = FieldKind::Scalar(ScalarKind::Float32);
    assert_eq!(
        retype_float32(NormalValue::Int(3), &float32),
        NormalValue::Int(3)
    );
    let nillable = FieldKind::ScalarArray(ScalarArrayKind::NillableFloat32Array);
    let mixed = NormalValue::JsonArray(vec![json!(null), json!("x")]);
    assert_eq!(retype_float32(mixed.clone(), &nillable), mixed);
}

#[test]
fn setting_a_float64_array_on_float32_stores_float32() {
    let mut doc = Document::new(float32_collection());
    doc.set("scores", NormalValue::Float64Array(vec![0.1, 0.2]))
        .unwrap();
    assert_eq!(
        doc.get("scores"),
        Some(&NormalValue::Float32Array(vec![0.1f32, 0.2f32]))
    );
}

#[test]
fn setting_a_float64_on_float32_stores_float32() {
    let mut doc = Document::new(float32_collection());
    doc.set("score", NormalValue::Float64(0.1)).unwrap();
    assert_eq!(doc.get("score"), Some(&NormalValue::Float32(0.1f32)));
}

#[test]
fn a_float32_array_encodes_five_bytes_per_element() {
    // 0.1 .. 0.4 are not float16-exact, so each encodes as a 5-byte float32;
    // a stored f64 would take 9 bytes per element.
    let mut doc = Document::new(float32_collection());
    doc.set(
        "scores",
        NormalValue::Float64Array(vec![0.1, 0.2, 0.3, 0.4]),
    )
    .unwrap();
    let narrowed = doc.get_field_value("scores").unwrap().to_cbor().unwrap();
    let wide = FieldValue::new(
        CType::LwwRegister,
        NormalValue::Float64Array(vec![0.1, 0.2, 0.3, 0.4]),
    )
    .unwrap()
    .to_cbor()
    .unwrap();
    assert_eq!(narrowed.len(), 1 + 4 * 5, "f32 array is 5 bytes/element");
    assert_eq!(wide.len(), 1 + 4 * 9, "f64 array is 9 bytes/element");
}
