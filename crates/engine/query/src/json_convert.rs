//! JSON conversion utilities for NormalValue types.
//!
//! This module handles converting document field values to JSON format.

use document::encoding::format_time_rfc3339_nano;
use document::NormalValue;
use serde_json::Value as JsonValue;

use crate::error::{QueryError, Result};

/// Convert NormalValue to JSON.
pub fn normal_value_to_json(value: &NormalValue) -> Result<JsonValue> {
    match value {
        NormalValue::Null => Ok(JsonValue::Null),
        NormalValue::Bool(b) => Ok(JsonValue::Bool(*b)),
        NormalValue::Int(i) => Ok(JsonValue::Number((*i).into())),
        NormalValue::Float64(f) => float64_to_json(*f),
        NormalValue::Float32(f) => float32_to_json(*f),
        NormalValue::String(s) => Ok(JsonValue::String(s.clone())),
        NormalValue::Bytes(b) => bytes_to_json(b),
        NormalValue::Blob(blob) => Ok(document::encoding::blob_to_json(blob)),
        NormalValue::Time(t) => Ok(JsonValue::String(format_time_rfc3339_nano(t))),
        NormalValue::Json(j) => Ok(j.clone()),
        NormalValue::UnrenderableJson(_) => Err(document::Error::StoredJsonTooDeep.into()),
        NormalValue::IntArray(arr) => Ok(JsonValue::Array(
            arr.iter().map(|i| JsonValue::Number((*i).into())).collect(),
        )),
        NormalValue::StringArray(arr) => Ok(JsonValue::Array(
            arr.iter().map(|s| JsonValue::String(s.clone())).collect(),
        )),
        NormalValue::BoolArray(arr) => Ok(JsonValue::Array(
            arr.iter().map(|b| JsonValue::Bool(*b)).collect(),
        )),
        NormalValue::Float64Array(arr) => float64_array_to_json(arr),
        NormalValue::Float32Array(arr) => float32_array_to_json(arr),
        NormalValue::NillableBool(opt) => Ok(opt.map(JsonValue::Bool).unwrap_or(JsonValue::Null)),
        NormalValue::NillableInt(opt) => Ok(opt
            .map(|i| JsonValue::Number(i.into()))
            .unwrap_or(JsonValue::Null)),
        NormalValue::NillableString(opt) => Ok(opt
            .as_ref()
            .map(|s| JsonValue::String(s.clone()))
            .unwrap_or(JsonValue::Null)),
        NormalValue::NillableFloat64(opt) => nillable_float64_to_json(*opt),
        NormalValue::NillableFloat32(opt) => nillable_float32_to_json(*opt),
        NormalValue::NillableTime(opt) => Ok(opt
            .as_ref()
            .map(|t| JsonValue::String(format_time_rfc3339_nano(t)))
            .unwrap_or(JsonValue::Null)),
        NormalValue::Document(doc) => Ok(JsonValue::String(format!("<document:{:?}>", doc.id()))),
        NormalValue::DocumentArray(docs) => Ok(JsonValue::Array(
            docs.iter()
                .map(|d| JsonValue::String(format!("<document:{:?}>", d.id())))
                .collect(),
        )),
        NormalValue::NillableBytes(opt) => nillable_bytes_to_json(opt.as_ref()),
        NormalValue::NillableDocument(opt) => Ok(opt
            .as_ref()
            .map(|d| JsonValue::String(format!("<document:{:?}>", d.id())))
            .unwrap_or(JsonValue::Null)),
        NormalValue::BytesArray(arr) => bytes_array_to_json(arr),
        NormalValue::TimeArray(arr) => Ok(JsonValue::Array(
            arr.iter()
                .map(|t| JsonValue::String(format_time_rfc3339_nano(t)))
                .collect(),
        )),
        NormalValue::JsonArray(arr) => Ok(JsonValue::Array(arr.clone())),
        NormalValue::NillableIntArray(opt) => Ok(opt
            .as_ref()
            .map(|arr| {
                JsonValue::Array(arr.iter().map(|i| JsonValue::Number((*i).into())).collect())
            })
            .unwrap_or(JsonValue::Null)),
        NormalValue::NillableStringArray(opt) => Ok(opt
            .as_ref()
            .map(|arr| JsonValue::Array(arr.iter().map(|s| JsonValue::String(s.clone())).collect()))
            .unwrap_or(JsonValue::Null)),
        NormalValue::NillableBoolArray(opt) => Ok(opt
            .as_ref()
            .map(|arr| JsonValue::Array(arr.iter().map(|b| JsonValue::Bool(*b)).collect()))
            .unwrap_or(JsonValue::Null)),
        NormalValue::NillableFloat64Array(opt) => nillable_float64_array_to_json(opt.as_ref()),
        NormalValue::NillableFloat32Array(opt) => nillable_float32_array_to_json(opt.as_ref()),
        NormalValue::NillableBytesArray(opt) => nillable_bytes_array_to_json(opt.as_ref()),
        NormalValue::NillableTimeArray(opt) => Ok(opt
            .as_ref()
            .map(|arr| {
                JsonValue::Array(
                    arr.iter()
                        .map(|t| JsonValue::String(format_time_rfc3339_nano(t)))
                        .collect(),
                )
            })
            .unwrap_or(JsonValue::Null)),
        NormalValue::NillableDocumentArray(opt) => Ok(opt
            .as_ref()
            .map(|arr| {
                JsonValue::Array(
                    arr.iter()
                        .map(|d| JsonValue::String(format!("<document:{:?}>", d.id())))
                        .collect(),
                )
            })
            .unwrap_or(JsonValue::Null)),
        NormalValue::NillableBoolElementArray(arr) => Ok(JsonValue::Array(
            arr.iter()
                .map(|opt| opt.map(JsonValue::Bool).unwrap_or(JsonValue::Null))
                .collect(),
        )),
        NormalValue::NillableIntElementArray(arr) => Ok(JsonValue::Array(
            arr.iter()
                .map(|opt| {
                    opt.map(|i| JsonValue::Number(i.into()))
                        .unwrap_or(JsonValue::Null)
                })
                .collect(),
        )),
        NormalValue::NillableFloat64ElementArray(arr) => {
            nillable_float64_element_array_to_json(arr)
        }
        NormalValue::NillableFloat32ElementArray(arr) => {
            nillable_float32_element_array_to_json(arr)
        }
        NormalValue::NillableStringElementArray(arr) => Ok(JsonValue::Array(
            arr.iter()
                .map(|opt| {
                    opt.as_ref()
                        .map(|s| JsonValue::String(s.clone()))
                        .unwrap_or(JsonValue::Null)
                })
                .collect(),
        )),
        NormalValue::NillableBytesElementArray(arr) => nillable_bytes_element_array_to_json(arr),
        NormalValue::NillableTimeElementArray(arr) => Ok(JsonValue::Array(
            arr.iter()
                .map(|opt| {
                    opt.as_ref()
                        .map(|t| JsonValue::String(format_time_rfc3339_nano(t)))
                        .unwrap_or(JsonValue::Null)
                })
                .collect(),
        )),
        NormalValue::NillableDocumentElementArray(arr) => Ok(JsonValue::Array(
            arr.iter()
                .map(|opt| {
                    opt.as_ref()
                        .map(|d| JsonValue::String(format!("<document:{:?}>", d.id())))
                        .unwrap_or(JsonValue::Null)
                })
                .collect(),
        )),
        // JsonLeaf is an internal indexing type, not expected in query results
        NormalValue::JsonLeaf(leaf) => Err(QueryError::execution(format!(
            "JsonLeaf values should not appear in query results: {:?}",
            leaf
        ))),
        _ => Err(QueryError::execution(
            "unexpected NormalValue variant in query results",
        )),
    }
}

/// Go's `encoding/json` error for a NaN or an infinity in a result.
pub(crate) fn non_finite(f: f64) -> QueryError {
    QueryError::execution(
        document::Error::NonFiniteFloat(document::encoding::go_non_finite(f).to_owned())
            .to_string(),
    )
}

fn float64_to_json(f: f64) -> Result<JsonValue> {
    document::encoding::float64_to_json(f).map_err(|err| QueryError::execution(err.to_string()))
}

fn float32_to_json(f: f32) -> Result<JsonValue> {
    float64_to_json(document::encoding::widen_f32(f))
}

fn nillable_float64_to_json(opt: Option<f64>) -> Result<JsonValue> {
    match opt {
        Some(f) => float64_to_json(f),
        None => Ok(JsonValue::Null),
    }
}

fn nillable_float32_to_json(opt: Option<f32>) -> Result<JsonValue> {
    match opt {
        Some(f) => float32_to_json(f),
        None => Ok(JsonValue::Null),
    }
}

fn float64_array_to_json(arr: &[f64]) -> Result<JsonValue> {
    let values: Result<Vec<_>> = arr.iter().map(|f| float64_to_json(*f)).collect();
    Ok(JsonValue::Array(values?))
}

fn float32_array_to_json(arr: &[f32]) -> Result<JsonValue> {
    let values: Result<Vec<_>> = arr.iter().map(|f| float32_to_json(*f)).collect();
    Ok(JsonValue::Array(values?))
}

/// A `Float32` array at the values it stores. [`normal_value_to_json`] widens
/// each to the `f64` nearest its shortest decimal form so a render shows
/// `0.1`; a value no render shows is read as it is stored, which is how the
/// reference reads a `float32` it scores, and costs no decimal round trip per
/// element.
pub(crate) fn float32_array_exact_to_json(arr: &[f32]) -> Result<JsonValue> {
    let values: Result<Vec<_>> = arr.iter().map(|f| float64_to_json(f64::from(*f))).collect();
    Ok(JsonValue::Array(values?))
}

fn nillable_float64_array_to_json(opt: Option<&Vec<f64>>) -> Result<JsonValue> {
    match opt {
        Some(arr) => float64_array_to_json(arr),
        None => Ok(JsonValue::Null),
    }
}

fn nillable_float32_array_to_json(opt: Option<&Vec<f32>>) -> Result<JsonValue> {
    match opt {
        Some(arr) => float32_array_to_json(arr),
        None => Ok(JsonValue::Null),
    }
}

fn nillable_float64_element_array_to_json(arr: &[Option<f64>]) -> Result<JsonValue> {
    let values: Result<Vec<_>> = arr
        .iter()
        .map(|opt| match opt {
            Some(f) => float64_to_json(*f),
            None => Ok(JsonValue::Null),
        })
        .collect();
    Ok(JsonValue::Array(values?))
}

fn nillable_float32_element_array_to_json(arr: &[Option<f32>]) -> Result<JsonValue> {
    let values: Result<Vec<_>> = arr
        .iter()
        .map(|opt| match opt {
            Some(f) => float32_to_json(*f),
            None => Ok(JsonValue::Null),
        })
        .collect();
    Ok(JsonValue::Array(values?))
}

/// A `NillableFloat32ElementArray` at the values it stores, preserving null
/// elements; see [`float32_array_exact_to_json`].
pub(crate) fn nillable_float32_element_array_exact_to_json(
    arr: &[Option<f32>],
) -> Result<JsonValue> {
    let values: Result<Vec<_>> = arr
        .iter()
        .map(|opt| match opt {
            Some(f) => float64_to_json(f64::from(*f)),
            None => Ok(JsonValue::Null),
        })
        .collect();
    Ok(JsonValue::Array(values?))
}

fn bytes_to_json(b: &[u8]) -> Result<JsonValue> {
    Ok(document::encoding::bytes_to_json(b))
}

fn nillable_bytes_to_json(opt: Option<&Vec<u8>>) -> Result<JsonValue> {
    match opt {
        Some(b) => bytes_to_json(b),
        None => Ok(JsonValue::Null),
    }
}

fn bytes_array_to_json(arr: &[Vec<u8>]) -> Result<JsonValue> {
    let values: Result<Vec<_>> = arr.iter().map(|b| bytes_to_json(b)).collect();
    Ok(JsonValue::Array(values?))
}

fn nillable_bytes_array_to_json(opt: Option<&Vec<Vec<u8>>>) -> Result<JsonValue> {
    match opt {
        Some(arr) => bytes_array_to_json(arr),
        None => Ok(JsonValue::Null),
    }
}

fn nillable_bytes_element_array_to_json(arr: &[Option<Vec<u8>>]) -> Result<JsonValue> {
    let values: Result<Vec<_>> = arr
        .iter()
        .map(|opt| match opt {
            Some(b) => bytes_to_json(b),
            None => Ok(JsonValue::Null),
        })
        .collect();
    Ok(JsonValue::Array(values?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_float64_to_json_valid() {
        assert_eq!(float64_to_json(3.15).unwrap(), serde_json::json!(3.15));
        // Whole-number floats are serialized as integers to match Go's json.Marshal
        assert_eq!(float64_to_json(0.0).unwrap(), serde_json::json!(0));
        assert_eq!(float64_to_json(-0.0).unwrap().to_string(), "-0.0");
        assert_eq!(float64_to_json(-42.5).unwrap(), serde_json::json!(-42.5));
        assert_eq!(float64_to_json(21.0).unwrap(), serde_json::json!(21));
        assert_eq!(float64_to_json(21.5).unwrap(), serde_json::json!(21.5));
    }

    #[test]
    fn query_float64_boundary_is_an_exact_json_integer() {
        let two_pow_63 = (1_u64 << 63) as f64;
        let json = normal_value_to_json(&NormalValue::Float64(two_pow_63)).unwrap();
        assert_eq!(json.as_u64(), Some(1_u64 << 63));
    }

    #[test]
    fn test_float32_to_json_preserves_negative_zero() {
        assert_eq!(float32_to_json(-0.0).unwrap().to_string(), "-0.0");
    }

    #[test]
    fn float32_array_exact_to_json_reads_stored_float32_values() {
        assert_eq!(
            float32_array_exact_to_json(&[0.1, 0.0]).unwrap(),
            serde_json::json!([0.100_000_001_490_116_12, 0])
        );
        assert_eq!(
            normal_value_to_json(&NormalValue::Float32Array(vec![0.1, 0.0])).unwrap(),
            serde_json::json!([0.1, 0])
        );
        assert_eq!(
            float32_array_exact_to_json(&[f32::NAN])
                .unwrap_err()
                .to_string(),
            "json: unsupported value: NaN"
        );
    }

    #[test]
    fn nillable_float32_element_array_exact_keeps_null_and_stored_values() {
        assert_eq!(
            nillable_float32_element_array_exact_to_json(&[None, Some(0.1)]).unwrap(),
            serde_json::json!([null, 0.100_000_001_490_116_12])
        );
        assert_eq!(
            normal_value_to_json(&NormalValue::NillableFloat32ElementArray(vec![
                None,
                Some(0.1)
            ]))
            .unwrap(),
            serde_json::json!([null, 0.1])
        );
    }

    #[test]
    fn test_float64_to_json_nan_returns_error() {
        let result = float64_to_json(f64::NAN);
        assert_eq!(
            result.unwrap_err().to_string(),
            "json: unsupported value: NaN"
        );
    }

    #[test]
    fn test_float64_to_json_infinity_returns_error() {
        let result = float64_to_json(f64::INFINITY);
        assert_eq!(
            result.unwrap_err().to_string(),
            "json: unsupported value: +Inf"
        );
    }

    #[test]
    fn test_float64_to_json_neg_infinity_returns_error() {
        let result = float64_to_json(f64::NEG_INFINITY);
        assert_eq!(
            result.unwrap_err().to_string(),
            "json: unsupported value: -Inf"
        );
    }

    #[test]
    fn test_float64_array_with_nan_returns_error() {
        let arr = vec![1.0, f64::NAN, 3.0];
        let result = float64_array_to_json(&arr);
        assert!(result.is_err());
    }

    #[test]
    fn test_bytes_to_json() {
        let bytes = vec![0xde, 0xad, 0xbe, 0xef];
        let result = bytes_to_json(&bytes).unwrap();
        assert_eq!(result, JsonValue::String("deadbeef".to_string()));
    }

    #[test]
    fn test_normal_value_null() {
        assert_eq!(
            normal_value_to_json(&NormalValue::Null).unwrap(),
            JsonValue::Null
        );
    }

    #[test]
    fn test_normal_value_bool() {
        assert_eq!(
            normal_value_to_json(&NormalValue::Bool(true)).unwrap(),
            JsonValue::Bool(true)
        );
    }

    #[test]
    fn test_normal_value_int() {
        assert_eq!(
            normal_value_to_json(&NormalValue::Int(42)).unwrap(),
            serde_json::json!(42)
        );
    }

    #[test]
    fn test_normal_value_string() {
        assert_eq!(
            normal_value_to_json(&NormalValue::String("hello".to_string())).unwrap(),
            JsonValue::String("hello".to_string())
        );
    }

    /// A Blob reads as its identity and base64 bytes, the object `defra.blob.read` names.
    #[test]
    fn test_normal_value_blob_is_its_identity_and_base64_bytes() {
        let blob = NormalValue::Blob(defra_core::BlobValue::inline(b"hello".to_vec()));
        assert_eq!(
            normal_value_to_json(&blob).unwrap(),
            serde_json::json!({
                "hash": defra_core::BlobValue::inline(b"hello".to_vec())
                    .id()
                    .to_cid()
                    .to_string(),
                "size": 5,
                "bytes": "aGVsbG8=",
            })
        );
    }

    /// A Blob whose bytes the node does not hold reports its identity alone,
    /// never bytes it has not read.
    #[test]
    fn test_normal_value_blob_without_bytes_is_its_identity() {
        let inline = defra_core::BlobValue::inline(b"hello".to_vec());
        let identity = NormalValue::Blob(inline.identity_only());
        let json = normal_value_to_json(&identity).unwrap();
        assert_eq!(json["size"], serde_json::json!(5));
        assert_eq!(
            json["hash"],
            JsonValue::String(inline.id().to_cid().to_string())
        );
        assert!(json.get("bytes").is_none(), "{json:?}");
    }
}
