//! A `[T!]` field refuses a null element on create and update, as Go does,
//! instead of storing a zero value.

use schema::{FieldDescription, FieldKind, ScalarArrayKind};
use serde_json::json;

use super::create_conversions::json_to_normal_value_for_field;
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
/// The field a Blob write names, so the error says which field was wrong.
fn audio_field() -> FieldDescription {
    FieldDescription::new("2", "audio", FieldKind::blob(), schema::CType::LwwRegister)
}

#[test]
fn blob_input_is_decoded_from_base64() {
    let value =
        json_to_normal_value_for_field(&json!("aGVsbG8="), "Recording", Some(&audio_field()), None)
            .unwrap();
    let blob = value.as_blob().expect("a blob value");
    assert_eq!(blob.inline_bytes(), Some(&b"hello"[..]));
}

#[test]
fn blob_input_that_is_not_base64_names_its_field() {
    let error = json_to_normal_value_for_field(
        &json!("not base64!"),
        "Recording",
        Some(&audio_field()),
        None,
    )
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        "invalid base64 in Blob value. Field: Recording.audio"
    );
}

#[test]
fn a_null_blob_input_stays_null() {
    let value =
        json_to_normal_value_for_field(&json!(null), "Recording", Some(&audio_field()), None)
            .unwrap();
    assert_eq!(value, document::NormalValue::Null);
}

#[test]
fn a_blob_default_map_holding_bytes_converts_as_the_write_form() {
    let hello = defra_core::BlobValue::inline(b"hello".to_vec());
    let default = json!({
        "hash": hello.id().to_cid().to_string(),
        "size": 5,
        "bytes": "aGVsbG8=",
    });
    let value =
        json_to_normal_value_for_field(&default, "Recording", Some(&audio_field()), None).unwrap();
    let blob = value.as_blob().expect("a blob value");
    assert_eq!(blob.id(), hello.id());
    assert_eq!(blob.inline_bytes(), Some(&b"hello"[..]));
}

#[test]
fn a_blob_map_naming_no_bytes_converts_to_that_identity() {
    let hello = defra_core::BlobValue::inline(b"hello".to_vec());
    let default = json!({
        "hash": hello.id().to_cid().to_string(),
        "size": 5,
    });
    let value =
        json_to_normal_value_for_field(&default, "Recording", Some(&audio_field()), None).unwrap();
    let blob = value.as_blob().expect("a blob value");
    assert_eq!(blob.id(), hello.id());
    assert_eq!(blob.body(), &defra_core::BlobBody::Identity);
}

#[test]
fn a_blob_map_with_a_wrong_hash_names_its_field() {
    let hello = defra_core::BlobValue::inline(b"hello".to_vec());
    let input = json!({
        "hash": hello.id().to_cid().to_string(),
        "size": 5,
        "bytes": "b3RoZXI=",
    });
    let error = json_to_normal_value_for_field(&input, "Recording", Some(&audio_field()), None)
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Blob map names no value it holds. Field: Recording.audio"
    );
}

#[test]
fn a_blob_write_map_naming_a_pieces_root_names_its_field() {
    let hello = defra_core::BlobValue::inline(b"hello".to_vec());
    let root = defra_core::PieceHash::of(b"hello");
    let input = json!({
        "hash": hello.id().to_cid().to_string(),
        "size": 5,
        "pieces": root.to_cid().to_string(),
    });
    let error = json_to_normal_value_for_field(&input, "Recording", Some(&audio_field()), None)
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Blob map names no value it holds. Field: Recording.audio"
    );
}

#[test]
fn a_blob_write_map_naming_a_sealed_root_names_its_field() {
    let hello = defra_core::BlobValue::inline(b"hello".to_vec());
    let list = defra_core::ListRoot::of(b"hello");
    let key = defra_core::PieceKey::new([3u8; 32]);
    let seal = defra_core::SealRef {
        root: list,
        key: key.id(),
    };
    let input = json!({
        "hash": hello.id().to_cid().to_string(),
        "size": 5,
        "sealed": seal.to_string(),
    });
    let error = json_to_normal_value_for_field(&input, "Recording", Some(&audio_field()), None)
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Blob map names no value it holds. Field: Recording.audio"
    );
}
