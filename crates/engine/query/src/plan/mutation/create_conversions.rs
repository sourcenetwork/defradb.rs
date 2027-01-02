//! JSON-to-NormalValue conversion utilities for document mutations.

use chrono::{DateTime, FixedOffset, Utc};
use schema::{CType, FieldDescription, FieldKind, ScalarArrayKind, ScalarKind};
use serde_json::Value as JsonValue;

use crate::error::{QueryError, Result};

/// Convert a JSON value to a document NormalValue.
pub fn json_to_normal_value(value: &JsonValue) -> Result<document::NormalValue> {
    use document::NormalValue;

    match value {
        JsonValue::Null => Ok(NormalValue::Null),
        JsonValue::Bool(b) => Ok(NormalValue::Bool(*b)),
        JsonValue::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(NormalValue::Int(i))
            } else if let Some(f) = n.as_f64() {
                Ok(NormalValue::Float64(f))
            } else {
                Err(QueryError::execution("Invalid number value"))
            }
        }
        JsonValue::String(s) => Ok(NormalValue::String(s.clone())),
        JsonValue::Array(arr) => {
            // Empty arrays default to empty string array
            if arr.is_empty() {
                return Ok(NormalValue::StringArray(Vec::new()));
            }

            // Determine array type from first non-null element
            let first_non_null = arr.iter().find(|v| !v.is_null());

            match first_non_null {
                Some(JsonValue::Bool(_)) => {
                    let mut bools = Vec::with_capacity(arr.len());
                    for (i, v) in arr.iter().enumerate() {
                        match v {
                            JsonValue::Bool(b) => bools.push(*b),
                            JsonValue::Null => bools.push(false),
                            _ => {
                                return Err(QueryError::execution(format!(
                                    "Array element at index {} is not a boolean (found {:?})",
                                    i, v
                                )))
                            }
                        }
                    }
                    Ok(NormalValue::BoolArray(bools))
                }
                Some(JsonValue::Number(n)) if n.is_i64() => {
                    let mut ints = Vec::with_capacity(arr.len());
                    for (i, v) in arr.iter().enumerate() {
                        match v {
                            JsonValue::Number(n) if n.as_i64().is_some() => {
                                ints.push(n.as_i64().unwrap())
                            }
                            JsonValue::Null => ints.push(0),
                            _ => {
                                return Err(QueryError::execution(format!(
                                    "Array element at index {} is not an integer (found {:?})",
                                    i, v
                                )))
                            }
                        }
                    }
                    Ok(NormalValue::IntArray(ints))
                }
                Some(JsonValue::Number(_)) => {
                    let mut floats = Vec::with_capacity(arr.len());
                    for (i, v) in arr.iter().enumerate() {
                        match v {
                            JsonValue::Number(n) => floats.push(n.as_f64().unwrap_or(0.0)),
                            JsonValue::Null => floats.push(0.0),
                            _ => {
                                return Err(QueryError::execution(format!(
                                    "Array element at index {} is not a number (found {:?})",
                                    i, v
                                )))
                            }
                        }
                    }
                    Ok(NormalValue::Float64Array(floats))
                }
                Some(JsonValue::String(_)) => {
                    let mut strings = Vec::with_capacity(arr.len());
                    for (i, v) in arr.iter().enumerate() {
                        match v {
                            JsonValue::String(s) => strings.push(s.clone()),
                            JsonValue::Null => strings.push(String::new()),
                            _ => {
                                return Err(QueryError::execution(format!(
                                    "Array element at index {} is not a string (found {:?})",
                                    i, v
                                )))
                            }
                        }
                    }
                    Ok(NormalValue::StringArray(strings))
                }
                // Array contains only nulls - default to empty strings
                None => {
                    let strings: Vec<String> = arr.iter().map(|_| String::new()).collect();
                    Ok(NormalValue::StringArray(strings))
                }
                // Nested arrays or objects - store as JSON
                Some(_) => Ok(NormalValue::Json(JsonValue::Array(arr.clone()))),
            }
        }
        JsonValue::Object(_) => {
            // Nested objects could be sub-documents - for now, store as JSON
            Ok(NormalValue::Json(value.clone()))
        }
    }
}

/// Convert a JSON value to a document NormalValue with schema-aware type coercion.
pub fn json_to_normal_value_with_kind(
    value: &JsonValue,
    field_kind: Option<&FieldKind>,
) -> Result<document::NormalValue> {
    json_to_normal_value_with_kind_and_time(value, field_kind, None, None)
}

/// Convert a mutation's JSON value for `field` of the collection named
/// `owner`, with schema-aware type coercion.
///
/// A Blob field is written as the base64 of its bytes or a `{hash, size, bytes}`
/// map whose bytes match its identity; a value that carries no bytes, or that
/// names bytes behind a pieces root, is refused with an error naming the field.
pub fn json_to_normal_value_for_field(
    value: &JsonValue,
    owner: &str,
    field: Option<&FieldDescription>,
    request_time: Option<DateTime<FixedOffset>>,
) -> Result<document::NormalValue> {
    let Some(field) = field else {
        return json_to_normal_value_with_kind_and_time(value, None, None, request_time);
    };
    if value.is_null() {
        return Ok(document::NormalValue::Null);
    }
    if let FieldKind::Scalar(kind) = &field.kind {
        if kind.base_kind() == ScalarKind::NillableBlob {
            return blob_to_normal_value(value, kind)
                .ok_or_else(|| blob_input_error(value, Some((owner, &field.name))));
        }
    }
    let set_field = field.crdt_type == CType::Set;
    match json_to_normal_value_with_kind_and_time_inner(
        value,
        Some(&field.kind),
        Some(field.name.as_str()),
        request_time,
        set_field,
    ) {
        Ok(value) => Ok(value),
        Err(_)
            if set_field
                && matches!(
                    field.kind,
                    FieldKind::ScalarArray(
                        ScalarArrayKind::Float32Array | ScalarArrayKind::NillableFloat32Array
                    )
                )
                && value.as_array().is_some_and(|items| {
                    items
                        .iter()
                        .filter_map(JsonValue::as_f64)
                        .any(|number| !(number as f32).is_finite())
                }) =>
        {
            Err(QueryError::execution(format!(
                "{} cannot hold a non-finite number",
                field.name
            )))
        }
        Err(_) if set_field => document::encoding::json_to_normal_value(value.clone())
            .map_err(|error| QueryError::execution(error.to_string())),
        Err(error) => Err(error),
    }
}

/// The value a Blob write names: the base64 of its bytes, or the
/// `{hash, size, bytes}` map. A map without bytes, or naming a pieces root,
/// carries no bytes this node checked, so it names no accepted write value.
fn blob_to_normal_value(value: &JsonValue, kind: &ScalarKind) -> Option<document::NormalValue> {
    let parsed = document::encoding::json_to_normal_value_for_kind(value, kind)?;
    match &parsed {
        document::NormalValue::Blob(blob) if blob.inline_bytes().is_some() => Some(parsed),
        _ => None,
    }
}

/// Why `value` names no Blob value, ready to name the field when one is known.
fn blob_input_error(value: &JsonValue, named: Option<(&str, &str)>) -> QueryError {
    let reason = match value {
        JsonValue::Object(_) => "Blob map names no value it holds",
        _ => "invalid base64 in Blob value",
    };
    match named {
        Some((owner, field)) => QueryError::execution(format!("{reason}. Field: {owner}.{field}")),
        None => QueryError::execution(reason),
    }
}

/// Convert a JSON value to a document NormalValue with schema-aware type coercion
/// and an optional pre-computed request time for UTC_NOW resolution.
pub(super) fn json_to_normal_value_with_kind_and_time(
    value: &JsonValue,
    field_kind: Option<&FieldKind>,
    field_name: Option<&str>,
    request_time: Option<DateTime<FixedOffset>>,
) -> Result<document::NormalValue> {
    json_to_normal_value_with_kind_and_time_inner(
        value,
        field_kind,
        field_name,
        request_time,
        false,
    )
}

fn json_to_normal_value_with_kind_and_time_inner(
    value: &JsonValue,
    field_kind: Option<&FieldKind>,
    field_name: Option<&str>,
    request_time: Option<DateTime<FixedOffset>>,
    set_field: bool,
) -> Result<document::NormalValue> {
    use document::NormalValue;

    // Handle null regardless of expected type
    if value.is_null() {
        return Ok(NormalValue::Null);
    }

    // If we have schema information, use it for type coercion
    if let Some(kind) = field_kind {
        match kind {
            FieldKind::Scalar(scalar) => match scalar.base_kind() {
                // JSON fields: wrap ALL values as JSON
                ScalarKind::NillableJson => Ok(NormalValue::Json(value.clone())),
                // DateTime fields: parse RFC 3339 strings or special values like UTC_NOW.
                // The string/number → Time mapping is delegated to the shared `document`
                // converter so the create and reindex paths cannot drift.
                ScalarKind::NillableDateTime => {
                    if let JsonValue::String(s) = value {
                        if s == UTC_NOW {
                            return Ok(NormalValue::Time(utc_now(request_time)));
                        }
                    }
                    document::encoding::json_to_normal_value_for_kind(value, scalar).ok_or_else(
                        || match value {
                            JsonValue::String(s) => QueryError::execution(format!(
                                "Invalid DateTime format '{}': expected RFC 3339 (e.g., '2024-01-15T10:30:00Z')",
                                s
                            )),
                            JsonValue::Number(_) => QueryError::execution(format!(
                                "Expected DateTime string or Unix timestamp, got: {:?}",
                                value
                            )),
                            _ => QueryError::execution(format!(
                                "Expected DateTime string, got: {:?}",
                                value
                            )),
                        },
                    )
                }
                // Float fields: convert integers to the declared float representation.
                ScalarKind::NillableFloat32 => {
                    let number = value.as_f64().ok_or_else(|| {
                        QueryError::execution(format!(
                            "Expected number for Float32 field, got: {value:?}"
                        ))
                    })?;
                    checked_float32(number, field_name, None).map(NormalValue::Float32)
                }
                ScalarKind::NillableFloat64 => document::encoding::json_to_normal_value_for_kind(
                    value, scalar,
                )
                .ok_or_else(|| {
                    QueryError::execution(format!(
                        "Expected number for Float64 field, got: {value:?}"
                    ))
                }),
                // A Blob write carries its bytes: base64 text, or the
                // `{hash, size, bytes}` map, shared with the mutation path.
                ScalarKind::NillableBlob => {
                    blob_to_normal_value(value, scalar).ok_or_else(|| blob_input_error(value, None))
                }
                // A relation ID must parse as a DocID, as Go's
                // `NewDocIDFromString` checks on set.
                ScalarKind::DocID => {
                    if let JsonValue::String(s) = value {
                        document::DocID::from_string(s)
                            .map_err(|e| QueryError::execution(e.to_string()))?;
                    }
                    json_to_normal_value(value)
                }
                // For other scalar types, fall through to default conversion.
                _ => json_to_normal_value(value),
            },
            // ScalarArray fields
            FieldKind::ScalarArray(array_kind) => match value {
                JsonValue::Array(arr) => json_array_to_normal_value_with_kind(
                    arr,
                    *array_kind,
                    field_name,
                    request_time,
                    set_field,
                ),
                _ => Err(QueryError::execution(format!(
                    "Expected array, got: {:?}",
                    value
                ))),
            },
            _ => json_to_normal_value(value),
        }
    } else {
        // No schema info - use default conversion
        json_to_normal_value(value)
    }
}

const UTC_NOW: &str = "UTC_NOW";

/// The request's time, or now in UTC, as Go resolves `UTC_NOW`.
fn utc_now(request_time: Option<DateTime<FixedOffset>>) -> DateTime<FixedOffset> {
    request_time.unwrap_or_else(|| Utc::now().with_timezone(&FixedOffset::east_opt(0).unwrap()))
}

/// One `[DateTime]` element: `UTC_NOW` or RFC 3339. As in Go, the error names
/// the value it could not parse. A set field admits a leap second so the set
/// CRDT refuses it with the field's name.
fn array_date_time(
    value: &str,
    request_time: Option<DateTime<FixedOffset>>,
    allow_leap_second: bool,
) -> Result<DateTime<FixedOffset>> {
    if value == UTC_NOW {
        return Ok(utc_now(request_time));
    }
    if let Some(time) = document::rfc3339::parse_rfc3339_or_signed_year_utc(value) {
        return Ok(time);
    }
    if allow_leap_second {
        let leap = DateTime::parse_from_rfc3339(value)
            .ok()
            .filter(document::rfc3339::is_leap_second);
        if let Some(time) = leap {
            return Ok(time);
        }
    }
    Err(QueryError::execution(format!(
        "Invalid DateTime format '{}': expected RFC 3339 (e.g., '2024-01-15T10:30:00Z')",
        value
    )))
}

fn checked_float32(number: f64, field: Option<&str>, index: Option<usize>) -> Result<f32> {
    let narrowed = number as f32;
    if narrowed.is_finite() {
        return Ok(narrowed);
    }

    use std::fmt::Write;
    let mut message = String::new();
    if let Some(name) = field {
        let _ = write!(message, r#"In field "{name}": "#);
    }
    if let Some(i) = index {
        let _ = write!(message, "In element #{i}: ");
    }
    let _ = write!(message, r#"Expected type "Float32", found {number:e}."#);
    Err(QueryError::invalid_argument(message))
}

/// Convert a JSON array to NormalValue using schema-aware type coercion.
fn json_array_to_normal_value_with_kind(
    arr: &[JsonValue],
    array_kind: ScalarArrayKind,
    field_name: Option<&str>,
    request_time: Option<DateTime<FixedOffset>>,
    set_field: bool,
) -> Result<document::NormalValue> {
    use document::NormalValue;

    if !array_kind.has_nillable_elements() && arr.iter().any(JsonValue::is_null) {
        return Err(QueryError::execution(
            "null value provided for non-nillable field",
        ));
    }

    match array_kind {
        ScalarArrayKind::BoolArray => {
            let mut bools = Vec::with_capacity(arr.len());
            for (i, v) in arr.iter().enumerate() {
                match v {
                    JsonValue::Bool(b) => bools.push(*b),
                    _ => {
                        return Err(QueryError::execution(format!(
                            "Array element at index {} is not a boolean (found {:?})",
                            i, v
                        )))
                    }
                }
            }
            Ok(NormalValue::BoolArray(bools))
        }
        ScalarArrayKind::NillableBoolArray => {
            let mut bools = Vec::with_capacity(arr.len());
            for (i, v) in arr.iter().enumerate() {
                match v {
                    JsonValue::Bool(b) => bools.push(Some(*b)),
                    JsonValue::Null => bools.push(None),
                    _ => {
                        return Err(QueryError::execution(format!(
                            "Array element at index {} is not a boolean (found {:?})",
                            i, v
                        )))
                    }
                }
            }
            Ok(NormalValue::NillableBoolElementArray(bools))
        }
        ScalarArrayKind::IntArray => {
            let mut ints = Vec::with_capacity(arr.len());
            for (i, v) in arr.iter().enumerate() {
                match v {
                    JsonValue::Number(n) if n.as_i64().is_some() => ints.push(n.as_i64().unwrap()),
                    _ => {
                        return Err(QueryError::execution(format!(
                            "Array element at index {} is not an integer (found {:?})",
                            i, v
                        )))
                    }
                }
            }
            Ok(NormalValue::IntArray(ints))
        }
        ScalarArrayKind::NillableIntArray => {
            let mut ints = Vec::with_capacity(arr.len());
            for (i, v) in arr.iter().enumerate() {
                match v {
                    JsonValue::Number(n) if n.as_i64().is_some() => {
                        ints.push(Some(n.as_i64().unwrap()))
                    }
                    JsonValue::Null => ints.push(None),
                    _ => {
                        return Err(QueryError::execution(format!(
                            "Array element at index {} is not an integer (found {:?})",
                            i, v
                        )))
                    }
                }
            }
            Ok(NormalValue::NillableIntElementArray(ints))
        }
        ScalarArrayKind::Float64Array => {
            let mut floats = Vec::with_capacity(arr.len());
            for (i, v) in arr.iter().enumerate() {
                match v {
                    JsonValue::Number(n) => floats.push(n.as_f64().unwrap_or(0.0)),
                    _ => {
                        return Err(QueryError::execution(format!(
                            "Array element at index {} is not a number (found {:?})",
                            i, v
                        )))
                    }
                }
            }
            Ok(NormalValue::Float64Array(floats))
        }
        ScalarArrayKind::NillableFloat64Array => {
            let mut floats = Vec::with_capacity(arr.len());
            for (i, v) in arr.iter().enumerate() {
                match v {
                    JsonValue::Number(n) => floats.push(Some(n.as_f64().unwrap_or(0.0))),
                    JsonValue::Null => floats.push(None),
                    _ => {
                        return Err(QueryError::execution(format!(
                            "Array element at index {} is not a number (found {:?})",
                            i, v
                        )))
                    }
                }
            }
            Ok(NormalValue::NillableFloat64ElementArray(floats))
        }
        ScalarArrayKind::Float32Array => {
            let mut floats = Vec::with_capacity(arr.len());
            for (i, v) in arr.iter().enumerate() {
                match v.as_f64() {
                    Some(number) => floats.push(checked_float32(number, field_name, Some(i))?),
                    _ => {
                        return Err(QueryError::execution(format!(
                            "Array element at index {} is not a number (found {:?})",
                            i, v
                        )))
                    }
                }
            }
            Ok(NormalValue::Float32Array(floats))
        }
        ScalarArrayKind::NillableFloat32Array => {
            let mut floats = Vec::with_capacity(arr.len());
            for (i, v) in arr.iter().enumerate() {
                match v.as_f64() {
                    Some(number) => {
                        floats.push(Some(checked_float32(number, field_name, Some(i))?))
                    }
                    None if v.is_null() => floats.push(None),
                    _ => {
                        return Err(QueryError::execution(format!(
                            "Array element at index {} is not a number (found {:?})",
                            i, v
                        )))
                    }
                }
            }
            Ok(NormalValue::NillableFloat32ElementArray(floats))
        }
        ScalarArrayKind::StringArray => {
            let mut strings = Vec::with_capacity(arr.len());
            for (i, v) in arr.iter().enumerate() {
                match v {
                    JsonValue::String(s) => strings.push(s.clone()),
                    _ => {
                        return Err(QueryError::execution(format!(
                            "Array element at index {} is not a string (found {:?})",
                            i, v
                        )))
                    }
                }
            }
            Ok(NormalValue::StringArray(strings))
        }
        ScalarArrayKind::NillableStringArray => {
            let mut strings = Vec::with_capacity(arr.len());
            for (i, v) in arr.iter().enumerate() {
                match v {
                    JsonValue::String(s) => strings.push(Some(s.clone())),
                    JsonValue::Null => strings.push(None),
                    _ => {
                        return Err(QueryError::execution(format!(
                            "Array element at index {} is not a string (found {:?})",
                            i, v
                        )))
                    }
                }
            }
            Ok(NormalValue::NillableStringElementArray(strings))
        }
        ScalarArrayKind::DateTimeArray => {
            let times = arr
                .iter()
                .enumerate()
                .map(|(i, value)| match value {
                    JsonValue::String(value) => array_date_time(value, request_time, set_field),
                    _ => Err(QueryError::execution(format!(
                        "Array element at index {} is not a DateTime string (found {:?})",
                        i, value
                    ))),
                })
                .collect::<Result<Vec<_>>>()?;
            Ok(NormalValue::TimeArray(times))
        }
        ScalarArrayKind::NillableDateTimeArray => {
            let times = arr
                .iter()
                .enumerate()
                .map(|(i, value)| match value {
                    JsonValue::String(value) => {
                        array_date_time(value, request_time, set_field).map(Some)
                    }
                    JsonValue::Null => Ok(None),
                    _ => Err(QueryError::execution(format!(
                        "Array element at index {} is not a DateTime string (found {:?})",
                        i, value
                    ))),
                })
                .collect::<Result<Vec<_>>>()?;
            Ok(NormalValue::NillableTimeElementArray(times))
        }
        _ => Err(QueryError::Execution(format!(
            "unsupported array kind: {:?}",
            array_kind
        ))),
    }
}

/// Convert a NormalValue to JsonValue for plan Doc storage.
pub fn normal_value_to_json(value: &document::NormalValue) -> Result<JsonValue> {
    use document::NormalValue;

    Ok(match value {
        NormalValue::UnrenderableJson(_) => return Err(document::Error::StoredJsonTooDeep.into()),
        NormalValue::Null => JsonValue::Null,
        NormalValue::Bool(b) => JsonValue::Bool(*b),
        NormalValue::Int(i) => JsonValue::Number((*i).into()),
        NormalValue::Float64(f) => {
            if f.is_nan() || f.is_infinite() {
                tracing::warn!(value = %f, "Float64 value cannot be represented in JSON, using null");
                JsonValue::Null
            } else {
                serde_json::Number::from_f64(*f)
                    .map(JsonValue::Number)
                    .unwrap_or(JsonValue::Null)
            }
        }
        NormalValue::Float32(f) => {
            if f.is_nan() || f.is_infinite() {
                tracing::warn!(value = %f, "Float32 value cannot be represented in JSON, using null");
                JsonValue::Null
            } else {
                serde_json::Number::from_f64(document::encoding::widen_f32(*f))
                    .map(JsonValue::Number)
                    .unwrap_or(JsonValue::Null)
            }
        }
        NormalValue::String(s) => JsonValue::String(s.clone()),
        NormalValue::Bytes(b) => document::encoding::bytes_to_json(b),
        NormalValue::Blob(blob) => document::encoding::blob_to_json(blob),
        NormalValue::Json(j) => j.clone(),
        NormalValue::BoolArray(arr) => {
            JsonValue::Array(arr.iter().map(|b| JsonValue::Bool(*b)).collect())
        }
        NormalValue::IntArray(arr) => {
            JsonValue::Array(arr.iter().map(|i| JsonValue::Number((*i).into())).collect())
        }
        NormalValue::Float64Array(arr) => JsonValue::Array(
            arr.iter()
                .map(|f| {
                    if f.is_nan() || f.is_infinite() {
                        tracing::warn!(value = %f, "Float64 array element cannot be represented in JSON, using null");
                        JsonValue::Null
                    } else {
                        serde_json::Number::from_f64(*f)
                            .map(JsonValue::Number)
                            .unwrap_or(JsonValue::Null)
                    }
                })
                .collect(),
        ),
        NormalValue::StringArray(arr) => {
            JsonValue::Array(arr.iter().map(|s| JsonValue::String(s.clone())).collect())
        }
        NormalValue::Float32Array(arr) => JsonValue::Array(
            arr.iter()
                .map(|f| {
                    if f.is_nan() || f.is_infinite() {
                        tracing::warn!(value = %f, "Float32 array element cannot be represented in JSON, using null");
                        JsonValue::Null
                    } else {
                        serde_json::Number::from_f64(document::encoding::widen_f32(*f))
                            .map(JsonValue::Number)
                            .unwrap_or(JsonValue::Null)
                    }
                })
                .collect(),
        ),
        NormalValue::BytesArray(arr) => JsonValue::Array(
            arr.iter()
                .map(|bytes| document::encoding::bytes_to_json(bytes))
                .collect(),
        ),
        NormalValue::Time(t) => {
            JsonValue::String(document::encoding::format_time_rfc3339_nano(t))
        }
        NormalValue::NillableTime(Some(t)) => {
            JsonValue::String(document::encoding::format_time_rfc3339_nano(t))
        }
        NormalValue::NillableTime(None) => JsonValue::Null,
        NormalValue::TimeArray(arr) => JsonValue::Array(
            arr.iter()
                .map(|t| JsonValue::String(document::encoding::format_time_rfc3339_nano(t)))
                .collect(),
        ),
        NormalValue::NillableTimeArray(arr) => arr
            .as_ref()
            .map(|arr| {
                JsonValue::Array(
                    arr.iter()
                        .map(|time| {
                            JsonValue::String(
                                document::encoding::format_time_rfc3339_nano(time),
                            )
                        })
                        .collect(),
                )
            })
            .unwrap_or(JsonValue::Null),
        NormalValue::NillableBoolElementArray(arr) => JsonValue::Array(
            arr.iter()
                .map(|opt| match opt {
                    Some(b) => JsonValue::Bool(*b),
                    None => JsonValue::Null,
                })
                .collect(),
        ),
        NormalValue::NillableIntElementArray(arr) => JsonValue::Array(
            arr.iter()
                .map(|opt| match opt {
                    Some(i) => JsonValue::Number((*i).into()),
                    None => JsonValue::Null,
                })
                .collect(),
        ),
        NormalValue::NillableFloat64ElementArray(arr) => JsonValue::Array(
            arr.iter()
                .map(|opt| match opt {
                    Some(f) => {
                        if f.is_nan() || f.is_infinite() {
                            JsonValue::Null
                        } else {
                            serde_json::Number::from_f64(*f)
                                .map(JsonValue::Number)
                                .unwrap_or(JsonValue::Null)
                        }
                    }
                    None => JsonValue::Null,
                })
                .collect(),
        ),
        NormalValue::NillableFloat32ElementArray(arr) => JsonValue::Array(
            arr.iter()
                .map(|opt| match opt {
                    Some(f) => {
                        if f.is_nan() || f.is_infinite() {
                            JsonValue::Null
                        } else {
                            serde_json::Number::from_f64(document::encoding::widen_f32(*f))
                                .map(JsonValue::Number)
                                .unwrap_or(JsonValue::Null)
                        }
                    }
                    None => JsonValue::Null,
                })
                .collect(),
        ),
        NormalValue::NillableStringElementArray(arr) => JsonValue::Array(
            arr.iter()
                .map(|opt| match opt {
                    Some(s) => JsonValue::String(s.clone()),
                    None => JsonValue::Null,
                })
                .collect(),
        ),
        NormalValue::NillableTimeElementArray(arr) => JsonValue::Array(
            arr.iter()
                .map(|time| {
                    time.as_ref()
                        .map(|time| {
                            JsonValue::String(
                                document::encoding::format_time_rfc3339_nano(time),
                            )
                        })
                        .unwrap_or(JsonValue::Null)
                })
                .collect(),
        ),
        other => {
            tracing::warn!("Unexpected NormalValue variant encountered, converting to null: {:?}", other);
            JsonValue::Null
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_time_array_accepts_the_signed_year_utc_spelling() {
        let early = document::rfc3339::parse_rfc3339("0000-01-01T00:00:00+01:00").unwrap();
        let text = document::encoding::format_time_rfc3339_nano(&early.to_utc().fixed_offset());
        assert_eq!(array_date_time(&text, None, false).unwrap(), early);
    }
}
