//! Value conversion and normalization for index selection.

use document::{JsonLeafValue, JsonPath, JsonScalarValue, NormalValue};
use schema::{FieldDescription, FieldKind, ScalarKind};
use serde_json::Value as JsonValue;
use storage::index::Bound;

use crate::mapper::FilterOp;

/// Convert JSON value to NormalValue.
///
/// A string stays a string: whether it denotes a `DateTime` depends on the
/// field it is compared with, which `normalize_for_index_field` decides.
pub(crate) fn json_to_normal_value(value: &JsonValue) -> Option<NormalValue> {
    match value {
        JsonValue::Null => Some(NormalValue::Null),
        JsonValue::Bool(b) => Some(NormalValue::Bool(*b)),
        JsonValue::Number(n) => n
            .as_i64()
            .map(NormalValue::Int)
            .or_else(|| n.as_f64().map(NormalValue::Float64)),
        JsonValue::String(s) => Some(NormalValue::String(s.clone())),
        _ => None,
    }
}

/// Convert a cursor/index JSON value using the declared schema kind when known.
///
/// Cursor tokens are JSON, so shape-based inference is ambiguous: the same JSON
/// string can be either a `String` or a `DateTime`. Use schema metadata before
/// falling back to legacy inference so seek-key bytes match index write bytes.
pub(crate) fn json_to_normal_value_for_index_field(
    value: &JsonValue,
    field_name: &str,
    collection_fields: &[FieldDescription],
) -> Option<NormalValue> {
    if value.is_null() {
        return Some(NormalValue::Null);
    }

    match collection_fields
        .iter()
        .find(|field| field.name == field_name)
        .map(|field| &field.kind)
    {
        Some(FieldKind::Scalar(kind)) => match kind.base_kind() {
            ScalarKind::NillableJson | ScalarKind::None => json_to_normal_value(value),
            _ => document::encoding::json_to_normal_value_for_kind(value, kind),
        },
        _ => {
            let raw = json_to_normal_value(value)?;
            Some(normalize_for_index_field(
                raw,
                field_name,
                collection_fields,
            ))
        }
    }
}

/// Convert NormalValue to JsonScalarValue for use in JsonLeafValue.
pub(super) fn normal_value_to_json_scalar(value: &NormalValue) -> Option<JsonScalarValue> {
    match value {
        NormalValue::Null => Some(JsonScalarValue::Null),
        NormalValue::Bool(b) => Some(JsonScalarValue::Bool(*b)),
        NormalValue::Int(i) => Some(JsonScalarValue::Number(*i as f64)),
        NormalValue::Float64(f) => Some(JsonScalarValue::Number(*f)),
        NormalValue::Float32(f) => Some(JsonScalarValue::Number(*f as f64)),
        NormalValue::String(s) => Some(JsonScalarValue::String(s.clone())),
        _ => None,
    }
}

/// Wrap a NormalValue in JsonLeafValue if a JSON path is present.
pub(super) fn wrap_value_for_json_path(
    value: NormalValue,
    json_path: Option<&JsonPath>,
) -> NormalValue {
    match json_path {
        Some(path) => {
            // Top-level null JSON values (empty path) are stored as plain NormalValue::Null
            // in the index (see NormalValue::json_leaves()). Null with non-empty path IS
            // stored as JsonLeafValue { path, value: Null }.
            if matches!(value, NormalValue::Null) && path.is_empty() {
                return value;
            }
            if let Some(scalar) = normal_value_to_json_scalar(&value) {
                NormalValue::JsonLeaf(JsonLeafValue {
                    path: path.clone(),
                    value: scalar,
                })
            } else {
                value
            }
        }
        None => value,
    }
}

/// Wrap multiple values for JSON path (for _in operator).
pub(super) fn wrap_values_for_json_path(
    values: Vec<NormalValue>,
    json_path: Option<&JsonPath>,
) -> Vec<NormalValue> {
    values
        .into_iter()
        .filter(|v| json_path.is_none() || normal_value_to_json_scalar(v).is_some())
        .map(|v| wrap_value_for_json_path(v, json_path))
        .collect()
}

/// Equality on integers compares numerically, but a floating key has a
/// different encoding. Decline the entire seek if any member is not exact.
pub(super) fn equality_key(value: &NormalValue, kind: Option<&FieldKind>) -> Option<NormalValue> {
    let Some(kind) = kind else {
        return Some(value.clone());
    };
    if let NormalValue::Float64(f) = value {
        if indexed_scalar_kind(kind) == Some(ScalarKind::NillableInt) {
            // i64::MAX rounds up to 2^63 as f64. Both signs of zero match 0.
            const END: f64 = (1_u64 << 63) as f64;
            return ((-END..END).contains(f) && f.fract() == 0.0)
                .then(|| NormalValue::Int(*f as i64));
        }
    }
    Some(normalize_value_for_field(value.clone(), kind))
}

/// Normalize a NormalValue to match the schema field's encoding type.
/// This ensures filter values use the same encoding as stored index values.
/// For example, a Float32 field stores values with `encode_float32_ascending`,
/// so lookup values must also be Float32 (not Float64 or Int).
fn normalize_value_for_field(value: NormalValue, field_kind: &FieldKind) -> NormalValue {
    match (&value, indexed_scalar_kind(field_kind)) {
        // Float64 → Float32 when schema says Float32
        (NormalValue::Float64(f), Some(ScalarKind::NillableFloat32)) => {
            NormalValue::Float32(*f as f32)
        }
        // Int → Float32 when schema says Float32
        (NormalValue::Int(i), Some(ScalarKind::NillableFloat32)) => NormalValue::Float32(*i as f32),
        // Int → Float64 when schema says Float64
        (NormalValue::Int(i), Some(ScalarKind::NillableFloat64)) => NormalValue::Float64(*i as f64),
        // RFC3339 string → Time when the field, or its array's elements, is
        // DateTime; a String field indexes the string itself, whatever it
        // looks like
        (NormalValue::String(s), Some(ScalarKind::NillableDateTime)) => {
            chrono::DateTime::parse_from_rfc3339(s).map_or(value, NormalValue::Time)
        }
        _ => value,
    }
}

/// An array field indexes each element, so its element kind decides the encoding.
fn indexed_scalar_kind(field_kind: &FieldKind) -> Option<ScalarKind> {
    field_kind
        .as_scalar()
        .or_else(|| field_kind.as_scalar_array().map(|kind| kind.element_kind()))
        .map(ScalarKind::base_kind)
}

/// Choose inclusivity in value order, before a descending index swaps the bounds.
/// Compare the stored binary value, not its shortest JSON display decimal.
pub(super) fn range_bound(
    value: &NormalValue,
    op: FilterOp,
    field_name: &str,
    collection_fields: &[FieldDescription],
) -> Bound {
    let key = normalize_for_index_field(value.clone(), field_name, collection_fields);
    let comparison = match (&key, value) {
        (NormalValue::Float32(f), NormalValue::Float64(cut)) => f64::from(*f).partial_cmp(cut),
        (NormalValue::Float32(f), NormalValue::Int(cut)) => {
            serde_json::Number::from_f64(f64::from(*f))
                .map(|row| crate::plan::aggregate::compare_numbers(&row, &(*cut).into()))
        }
        _ => None,
    };
    let include = match comparison {
        Some(std::cmp::Ordering::Greater) => matches!(op, FilterOp::Gt | FilterOp::Gte),
        Some(std::cmp::Ordering::Less) => matches!(op, FilterOp::Lt | FilterOp::Lte),
        _ => matches!(op, FilterOp::Gte | FilterOp::Lte),
    };
    if include {
        Bound::Inclusive(key)
    } else {
        Bound::Exclusive(key)
    }
}

/// Normalize a NormalValue for a named index field using collection field metadata.
pub(crate) fn normalize_for_index_field(
    value: NormalValue,
    field_name: &str,
    collection_fields: &[schema::FieldDescription],
) -> NormalValue {
    if let Some(field) = collection_fields.iter().find(|f| f.name == field_name) {
        normalize_value_for_field(value, &field.kind)
    } else {
        value
    }
}
