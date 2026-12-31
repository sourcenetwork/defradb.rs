//! A `[T!]` field refuses a null element on create and update, as Go does,
//! instead of storing a zero value.

use schema::{FieldKind, ScalarArrayKind};
use serde_json::json;

use super::json_to_normal_value_with_kind;

#[test]
fn float32_keeps_finite_limits_and_real_nulls() {
    use document::NormalValue;
    use schema::ScalarKind;

    let scalar = FieldKind::Scalar(ScalarKind::NillableFloat32);
    let required = FieldKind::ScalarArray(ScalarArrayKind::Float32Array);
    let optional = FieldKind::ScalarArray(ScalarArrayKind::NillableFloat32Array);
    for n in [f32::MIN, f32::MAX] {
        let number = f64::from(n);
        assert_eq!(
            json_to_normal_value_with_kind(&json!(number), Some(&scalar)).unwrap(),
            NormalValue::Float32(n)
        );
        assert_eq!(
            json_to_normal_value_with_kind(&json!([number]), Some(&required)).unwrap(),
            NormalValue::Float32Array(vec![n])
        );
        assert_eq!(
            json_to_normal_value_with_kind(&json!([null, number]), Some(&optional)).unwrap(),
            NormalValue::NillableFloat32ElementArray(vec![None, Some(n)])
        );
    }
}

#[test]
fn stored_json_depth_error_survives_mutation_conversion() {
    let value = document::NormalValue::UnrenderableJson(Default::default());
    let error = super::normal_value_to_json(&value).unwrap_err();
    assert_eq!(
        error.to_string(),
        document::Error::StoredJsonTooDeep.to_string()
    );
    assert!(matches!(
        error,
        crate::QueryError::Document(document::Error::StoredJsonTooDeep)
    ));
}

#[test]
fn non_nillable_scalar_array_rejects_null_element() {
    for kind in [
        ScalarArrayKind::BoolArray,
        ScalarArrayKind::IntArray,
        ScalarArrayKind::Float64Array,
        ScalarArrayKind::Float32Array,
        ScalarArrayKind::StringArray,
    ] {
        let error =
            json_to_normal_value_with_kind(&json!([null]), Some(&FieldKind::ScalarArray(kind)))
                .unwrap_err();
        assert_eq!(
            error.to_string(),
            "null value provided for non-nillable field",
            "{kind:?}"
        );
    }
}

#[test]
fn nillable_scalar_array_keeps_null_element() {
    let value = json_to_normal_value_with_kind(
        &json!([1, null, 3]),
        Some(&FieldKind::ScalarArray(ScalarArrayKind::NillableIntArray)),
    )
    .unwrap();
    assert_eq!(
        value,
        document::NormalValue::NillableIntElementArray(vec![Some(1), None, Some(3)])
    );
}
