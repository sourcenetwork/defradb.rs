//! Encoding helpers for JSON and CBOR conversion

use chrono::{DateTime, FixedOffset, SecondsFormat, Timelike};

use crate::error::{Error, Result};
use crate::NormalValue;

// Re-export CBOR encoding functions
pub use crate::encoding_cbor::{
    cbor_to_normal_value, lossless_float_json_to_cbor, normal_value_to_cbor, register_json_to_cbor,
};

/// Format a DateTime to RFC3339 matching Go's time.RFC3339Nano behavior.
///
/// Go's RFC3339Nano format omits fractional seconds when nanoseconds are zero,
/// but includes all 9 digits when non-zero. This is critical for docID compatibility
/// since the time string is embedded in the CBOR encoding used to compute the hash.
///
/// Examples:
/// - No nanoseconds: "2017-07-23T03:46:56-05:00"
/// - With nanoseconds: "2017-07-23T03:46:56.123456789-05:00"
pub fn format_time_rfc3339_nano(t: &DateTime<FixedOffset>) -> String {
    if t.nanosecond() == 0 {
        // No fractional seconds - use Secs format
        t.to_rfc3339_opts(SecondsFormat::Secs, true)
    } else {
        // Has fractional seconds - format with nanos then trim trailing zeros
        // to match Go's time.RFC3339Nano which omits unnecessary trailing zeros.
        // e.g., ".123000000" becomes ".123"
        let s = t.to_rfc3339_opts(SecondsFormat::Nanos, true);
        trim_rfc3339_trailing_zeros(&s)
    }
}

/// A non-finite float as Go's `strconv.FormatFloat(f, 'g', -1, 64)` writes
/// it, the text Go's `encoding/json` puts in its unsupported-value error.
pub fn go_non_finite(f: f64) -> &'static str {
    match f {
        f if f.is_nan() => "NaN",
        f if f > 0.0 => "+Inf",
        _ => "-Inf",
    }
}

/// Trim trailing zeros from the fractional seconds portion of an RFC3339 string.
/// "2024-01-01T00:00:00.123000000Z" -> "2024-01-01T00:00:00.123Z"
/// "2024-01-01T00:00:00.100000000Z" -> "2024-01-01T00:00:00.1Z"
pub fn trim_rfc3339_trailing_zeros(s: &str) -> String {
    // Find the '.' that starts fractional seconds
    if let Some(dot_pos) = s.rfind('.') {
        // Find where the fractional digits end (before timezone Z or +/-)
        let tz_start = s[dot_pos..].find(['Z', '+', '-']);
        if let Some(tz_offset) = tz_start {
            let tz_pos = dot_pos + tz_offset;
            let frac = &s[dot_pos + 1..tz_pos];
            let trimmed = frac.trim_end_matches('0');
            if trimmed.is_empty() {
                // All zeros — drop the dot entirely
                format!("{}{}", &s[..dot_pos], &s[tz_pos..])
            } else {
                format!("{}.{}{}", &s[..dot_pos], trimmed, &s[tz_pos..])
            }
        } else {
            s.to_string()
        }
    } else {
        s.to_string()
    }
}

/// Infer a value without a field definition. Commit rows and encrypted
/// equality queries use Float64 for numbers outside the signed integer range.
pub fn json_to_normal_value(value: serde_json::Value) -> Result<NormalValue> {
    infer_json_value(value, None)
}

pub(crate) fn infer_json_value(
    value: serde_json::Value,
    kind: Option<&schema::FieldKind>,
) -> Result<NormalValue> {
    match value {
        serde_json::Value::Null => Ok(NormalValue::Null),
        serde_json::Value::Bool(b) => Ok(NormalValue::Bool(b)),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(NormalValue::Int(i))
            } else if n.is_u64() && kind.is_some_and(|kind| !kind.is_float()) {
                Ok(NormalValue::Json(serde_json::Value::Number(n)))
            } else if let Some(f) = n.as_f64() {
                Ok(NormalValue::Float64(f))
            } else {
                Err(Error::JsonNumberOutOfRange(n.to_string()))
            }
        }
        serde_json::Value::String(s) => Ok(NormalValue::String(s)),
        serde_json::Value::Array(arr) => {
            // Try to infer array type from first element
            if arr.is_empty() {
                return Ok(NormalValue::JsonArray(vec![]));
            }

            match &arr[0] {
                serde_json::Value::Bool(_) => {
                    let mut bools = Vec::with_capacity(arr.len());
                    for v in &arr {
                        match v {
                            serde_json::Value::Bool(b) => bools.push(*b),
                            _ => return Ok(NormalValue::JsonArray(arr)), // Mixed types, preserve full array
                        }
                    }
                    Ok(NormalValue::BoolArray(bools))
                }
                serde_json::Value::Number(n) if n.is_i64() => {
                    let mut ints = Vec::with_capacity(arr.len());
                    for v in &arr {
                        if let Some(i) = v.as_i64() {
                            ints.push(i);
                        } else {
                            // Mixed types or out of range, preserve full array
                            return Ok(NormalValue::JsonArray(arr));
                        }
                    }
                    Ok(NormalValue::IntArray(ints))
                }
                serde_json::Value::Number(first) => {
                    let preserve_integers = match kind {
                        None => false,
                        Some(schema::FieldKind::ScalarArray(array)) => {
                            !array.element_kind().is_float()
                        }
                        Some(_) => true,
                    };
                    if preserve_integers && first.is_u64() {
                        return Ok(NormalValue::JsonArray(arr));
                    }
                    let mut floats = Vec::with_capacity(arr.len());
                    for v in &arr {
                        let Some(n) = v.as_number() else {
                            return Ok(NormalValue::JsonArray(arr));
                        };
                        let Some(f) = n.as_f64() else {
                            return Ok(NormalValue::JsonArray(arr));
                        };
                        if preserve_integers && rounded_integer(n, f).is_some() {
                            return Ok(NormalValue::JsonArray(arr));
                        }
                        floats.push(f);
                    }
                    Ok(NormalValue::Float64Array(floats))
                }
                serde_json::Value::String(_) => {
                    let mut strings = Vec::with_capacity(arr.len());
                    for v in &arr {
                        if let Some(s) = v.as_str() {
                            strings.push(s.to_string());
                        } else {
                            return Ok(NormalValue::JsonArray(arr));
                        }
                    }
                    Ok(NormalValue::StringArray(strings))
                }
                _ => {
                    // Complex types, keep as JSON array
                    Ok(NormalValue::JsonArray(arr))
                }
            }
        }
        serde_json::Value::Object(_) => {
            // Store complex objects as JSON
            Ok(NormalValue::Json(value))
        }
    }
}

/// Coerce a JSON value to a `NormalValue` according to a declared scalar field
/// kind. This is the single source of truth shared by the mutation-create path
/// and the migration/reindex path so the two cannot drift on scalar encoding.
///
/// Critically, a `DateTime` field becomes `NormalValue::Time` (not a raw
/// RFC3339 string) so that secondary-index entries are byte-identical whether a
/// document is freshly written or rebuilt by a reindex. Divergence here
/// silently corrupts index-seek pagination and range filters on the field: the
/// index stores `encode_time_*` on the write path but would store
/// `encode_string_*` (UTF-8) on the reindex path, so seeks land in the wrong
/// place.
///
/// Returns `None` when `value` cannot be represented in `kind`; callers decide
/// whether that is a hard error (strict create path) or a best-effort fallback
/// (reindex path). Request-time sentinels (e.g. `UTC_NOW`) are resolved upstream
/// and are not handled here.
pub fn json_to_normal_value_for_kind(
    value: &serde_json::Value,
    kind: &schema::ScalarKind,
) -> Option<NormalValue> {
    use schema::ScalarKind;
    use serde_json::Value as JsonValue;

    match kind.base_kind() {
        ScalarKind::NillableInt => value.as_i64().map(NormalValue::Int),
        ScalarKind::NillableFloat64 => value.as_f64().map(NormalValue::Float64),
        ScalarKind::NillableFloat32 => value.as_f64().map(|f| NormalValue::Float32(f as f32)),
        ScalarKind::NillableBool => value.as_bool().map(NormalValue::Bool),
        ScalarKind::NillableString | ScalarKind::DocID => {
            value.as_str().map(|s| NormalValue::String(s.to_string()))
        }
        // A Blob's JSON view is `{hash, size, bytes?}`; a bare base64 text is
        // still the mutation input form.
        ScalarKind::NillableBlob => match value {
            JsonValue::String(_) => value
                .as_str()
                .and_then(base64_decode)
                .map(|bytes| NormalValue::Blob(defra_core::BlobValue::inline(bytes))),
            JsonValue::Object(obj) => blob_from_json(obj).map(NormalValue::Blob),
            _ => None,
        },
        ScalarKind::NillableDateTime => match value {
            JsonValue::String(s) => crate::rfc3339::parse_rfc3339(s).map(NormalValue::Time),
            JsonValue::Number(n) => n.as_i64().and_then(|ts| {
                DateTime::from_timestamp(ts, 0).map(|dt| {
                    NormalValue::Time(dt.with_timezone(&FixedOffset::east_opt(0).unwrap()))
                })
            }),
            _ => None,
        },
        ScalarKind::NillableJson | ScalarKind::None => None,
        _ => None,
    }
}

/// Coerce a JSON array to a `NormalValue` according to its declared scalar-array kind.
///
/// This mirrors the mutation write path's array representation so materialized documents and
/// rebuilt indexes do not fall back to `NormalValue::Json` and encode differently from fresh
/// writes.
pub fn json_to_normal_value_for_array_kind(
    value: &serde_json::Value,
    kind: &schema::ScalarArrayKind,
) -> Option<NormalValue> {
    use schema::ScalarArrayKind;
    use serde_json::Value as JsonValue;

    let values = value.as_array()?;

    match kind {
        ScalarArrayKind::BoolArray => values
            .iter()
            .map(|value| match value {
                JsonValue::Bool(value) => Some(*value),
                JsonValue::Null => None,
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
            .map(NormalValue::BoolArray),
        ScalarArrayKind::NillableBoolArray => values
            .iter()
            .map(|value| match value {
                JsonValue::Bool(value) => Some(Some(*value)),
                JsonValue::Null => Some(None),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
            .map(NormalValue::NillableBoolElementArray),
        ScalarArrayKind::IntArray => values
            .iter()
            .map(|value| match value {
                JsonValue::Number(value) => value.as_i64(),
                JsonValue::Null => None,
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
            .map(NormalValue::IntArray),
        ScalarArrayKind::NillableIntArray => values
            .iter()
            .map(|value| match value {
                JsonValue::Number(value) => value.as_i64().map(Some),
                JsonValue::Null => Some(None),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
            .map(NormalValue::NillableIntElementArray),
        ScalarArrayKind::Float64Array => values
            .iter()
            .map(|value| match value {
                JsonValue::Number(value) => value.as_f64(),
                JsonValue::Null => None,
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
            .map(NormalValue::Float64Array),
        ScalarArrayKind::NillableFloat64Array => values
            .iter()
            .map(|value| match value {
                JsonValue::Number(value) => value.as_f64().map(Some),
                JsonValue::Null => Some(None),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
            .map(NormalValue::NillableFloat64ElementArray),
        ScalarArrayKind::Float32Array => values
            .iter()
            .map(|value| match value {
                JsonValue::Number(value) => value.as_f64().map(|value| value as f32),
                JsonValue::Null => None,
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
            .map(NormalValue::Float32Array),
        ScalarArrayKind::NillableFloat32Array => values
            .iter()
            .map(|value| match value {
                JsonValue::Number(value) => value.as_f64().map(|value| Some(value as f32)),
                JsonValue::Null => Some(None),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
            .map(NormalValue::NillableFloat32ElementArray),
        ScalarArrayKind::StringArray => values
            .iter()
            .map(|value| match value {
                JsonValue::String(value) => Some(value.clone()),
                JsonValue::Null => None,
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
            .map(NormalValue::StringArray),
        ScalarArrayKind::NillableStringArray => values
            .iter()
            .map(|value| match value {
                JsonValue::String(value) => Some(Some(value.clone())),
                JsonValue::Null => Some(None),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
            .map(NormalValue::NillableStringElementArray),
        ScalarArrayKind::DateTimeArray => values
            .iter()
            .map(|value| match value {
                JsonValue::String(value) => DateTime::parse_from_rfc3339(value).ok(),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
            .map(NormalValue::TimeArray),
        ScalarArrayKind::NillableDateTimeArray => values
            .iter()
            .map(|value| match value {
                JsonValue::String(value) => DateTime::parse_from_rfc3339(value).ok().map(Some),
                JsonValue::Null => Some(None),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
            .map(NormalValue::NillableTimeElementArray),
        _ => None,
    }
}

/// Re-type a value read back from document storage against its declared scalar
/// kind, repairing the schema-blind CBOR round-trip.
///
/// Document storage encodes a `DateTime` as an *untagged* CBOR text string
/// (`encoding_cbor`: `Time` → `Text`) and decodes every text back to
/// `NormalValue::String` — the schema is not consulted. So any value loaded via
/// `Document::from_cbor` carries a `DateTime` field as a `String`. Fed to the
/// secondary-index encoder, that `String` is `encode_string_*` instead of
/// `encode_time_*`: a different type marker and byte magnitude, landing in a
/// disjoint range from live-written `Time` entries — so the rows silently
/// vanish from `DateTime` cursor/range queries (the "#72" hidden-rows bug, and
/// why a plain reindex re-encodes the whole index as String).
///
/// Coercing here makes index entries identical whether a document came from a
/// live write (`Time`) or a storage round-trip (`String`). It is a no-op for
/// already-correct values and for every non-`DateTime` kind (`Int`, `Float`,
/// `Bytes`, etc. survive the CBOR round-trip losslessly; only `Time` downgrades).
pub fn coerce_stored_value_for_kind(value: NormalValue, kind: &schema::ScalarKind) -> NormalValue {
    use schema::ScalarKind;
    match (kind.base_kind(), &value) {
        (ScalarKind::NillableDateTime, NormalValue::String(s)) => {
            match DateTime::parse_from_rfc3339(s) {
                Ok(dt) => NormalValue::Time(dt),
                Err(_) => value,
            }
        }
        _ => value,
    }
}

/// Widen an `f32` to the `f64` nearest its shortest decimal form, so `1.2f32`
/// renders as `1.2`, as Go's `json.Marshal` renders a `float32`, and not as
/// `1.2000000476837158`. Narrowing the result back gives the same `f32`.
pub fn widen_f32(value: f32) -> f64 {
    value.to_string().parse().unwrap_or(f64::from(value))
}

/// Narrow the values of a `Float32` field to `f32`, on write and on read.
///
/// A write arrives with `f64` values (`Float64`, `Float64Array`,
/// `NillableFloat64ElementArray`, or a `JsonArray`), and CBOR decodes every
/// stored float as `f64`, so a `Float32` field reads back the same way. Narrowing
/// them makes a write store, and a read document carry, exact `f32` values, and
/// renders them as `f32`. Other kinds and values pass unchanged.
pub fn retype_float32(value: NormalValue, kind: &schema::FieldKind) -> NormalValue {
    use schema::{FieldKind, ScalarArrayKind, ScalarKind};
    let narrow = |value: f64| value as f32;
    match (kind, value) {
        (FieldKind::Scalar(scalar), NormalValue::Float64(value))
            if scalar.base_kind() == ScalarKind::NillableFloat32 =>
        {
            NormalValue::Float32(narrow(value))
        }
        (
            FieldKind::ScalarArray(ScalarArrayKind::Float32Array),
            NormalValue::Float64Array(values),
        ) => NormalValue::Float32Array(values.into_iter().map(narrow).collect()),
        (
            FieldKind::ScalarArray(ScalarArrayKind::NillableFloat32Array),
            NormalValue::Float64Array(values),
        ) => NormalValue::NillableFloat32ElementArray(
            values
                .into_iter()
                .map(|value| Some(narrow(value)))
                .collect(),
        ),
        (
            FieldKind::ScalarArray(ScalarArrayKind::NillableFloat32Array),
            NormalValue::NillableFloat64ElementArray(values),
        ) => NormalValue::NillableFloat32ElementArray(
            values.into_iter().map(|value| value.map(narrow)).collect(),
        ),
        (
            FieldKind::ScalarArray(ScalarArrayKind::NillableFloat32Array),
            NormalValue::JsonArray(values),
        ) => {
            let floats = values
                .iter()
                .map(|value| match value {
                    serde_json::Value::Null => Some(None),
                    value => value.as_f64().map(|value| Some(narrow(value))),
                })
                .collect::<Option<Vec<_>>>();
            match floats {
                Some(floats) if !floats.is_empty() => {
                    NormalValue::NillableFloat32ElementArray(floats)
                }
                _ => NormalValue::JsonArray(values),
            }
        }
        (_, value) => value,
    }
}

/// Re-type a value read back from document storage against its declared field
/// kind: [`retype_float32`] for every kind, plus the DateTime arrays.
///
/// The storage encoder writes times as untagged text, so a `[DateTime]` field's
/// `TimeArray` or `NillableTimeElementArray` round-trips through storage as
/// RFC3339 text and decodes back as `StringArray`,
/// `NillableStringElementArray`, or (null first,
/// all null, or empty) `JsonArray`. Restoring the declared variants keeps a
/// read document in the schema's vocabulary, so a whole-document validation
/// accepts it and its index entries are time keys, as a live write's are.
///
/// Conversion is all-or-nothing: a single element that is not RFC3339 leaves
/// the value exactly as stored, so a malformed array stays visible to the
/// validator instead of becoming valid.
pub fn retype_stored_value(value: NormalValue, kind: &schema::FieldKind) -> NormalValue {
    use schema::{FieldKind, ScalarArrayKind};
    use serde_json::Value;

    let nullable_elements = match kind {
        FieldKind::ScalarArray(ScalarArrayKind::DateTimeArray) => false,
        FieldKind::ScalarArray(ScalarArrayKind::NillableDateTimeArray) => true,
        _ => return retype_float32(value, kind),
    };

    let parse = |s: &str| DateTime::parse_from_rfc3339(s).ok();
    let retyped = match &value {
        NormalValue::StringArray(items) => items
            .iter()
            .map(|s| parse(s))
            .collect::<Option<Vec<_>>>()
            .map(NormalValue::TimeArray),
        NormalValue::NillableStringElementArray(items) if nullable_elements => items
            .iter()
            .map(|item| match item {
                Some(s) => parse(s).map(Some),
                None => Some(None),
            })
            .collect::<Option<Vec<_>>>()
            .map(NormalValue::NillableTimeElementArray),
        NormalValue::JsonArray(items) if items.is_empty() => {
            Some(NormalValue::TimeArray(Vec::new()))
        }
        NormalValue::JsonArray(items) if nullable_elements => items
            .iter()
            .map(|item| match item {
                Value::String(s) => parse(s).map(Some),
                Value::Null => Some(None),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
            .map(NormalValue::NillableTimeElementArray),
        _ => None,
    };
    retyped.unwrap_or(value)
}

/// The deepest JSON container a value becomes once encoded.
///
/// A document serializes as `{"values": {field: {"crdt_type": …, "value": v}}}`:
/// the document and its `values` map, then a wrapper per field, then the field's
/// value. An array of documents adds its own container, and an element array is
/// one of those. The walk keeps open documents on a stack, so a deeply nested
/// native document is measured without recursing.
pub fn normal_value_depth(value: &NormalValue) -> usize {
    use defra_core::json_crdt;

    enum Node<'a> {
        Value(&'a NormalValue, usize, bool),
        Document(&'a crate::Document, usize),
    }

    let mut deepest = 0;
    let mut stack = vec![Node::Value(value, 0, false)];
    while let Some(node) = stack.pop() {
        match node {
            Node::Value(value, above, nested) => match value {
                NormalValue::Json(json) => {
                    deepest = deepest.max(above + json_crdt::value_depth(json));
                }
                // At the root a byte string is a hex string; inside a
                // serialized document it is an array of numbers.
                NormalValue::Bytes(_) => {
                    if nested {
                        deepest = deepest.max(above + 1);
                    }
                }
                // A nillable byte string has no conversion arm of its own, so
                // Serde renders it as an array wherever it appears.
                NormalValue::NillableBytes(Some(_)) => {
                    deepest = deepest.max(above + 1);
                }
                // An index leaf serializes as a struct holding its path: a
                // `Property` part is an externally tagged object, an `Index`
                // one a bare string.
                NormalValue::JsonLeaf(leaf) => {
                    let tagged =
                        leaf.path.0.iter().any(|part| {
                            matches!(part, crate::json_path::JsonPathPart::Property(_))
                        });
                    deepest = deepest.max(above + 2 + usize::from(tagged));
                }
                NormalValue::JsonArray(items) => {
                    deepest = deepest.max(above + json_crdt::array_depth(items));
                }
                NormalValue::Document(document) | NormalValue::NillableDocument(Some(document)) => {
                    stack.push(Node::Document(document, above));
                }
                NormalValue::DocumentArray(documents)
                | NormalValue::NillableDocumentArray(Some(documents)) => {
                    deepest = deepest.max(above + 1);
                    stack.extend(
                        documents
                            .iter()
                            .map(|document| Node::Document(document, above + 1)),
                    );
                }
                NormalValue::NillableDocumentElementArray(documents) => {
                    deepest = deepest.max(above + 1);
                    stack.extend(
                        documents
                            .iter()
                            .flatten()
                            .map(|document| Node::Document(document, above + 1)),
                    );
                }
                // A scalar array is one JSON array; a null nillable array is
                // nothing; an array of byte strings is an array of arrays.
                NormalValue::BoolArray(_)
                | NormalValue::IntArray(_)
                | NormalValue::Float64Array(_)
                | NormalValue::Float32Array(_)
                | NormalValue::StringArray(_)
                | NormalValue::TimeArray(_)
                | NormalValue::NillableBoolElementArray(_)
                | NormalValue::NillableIntElementArray(_)
                | NormalValue::NillableFloat64ElementArray(_)
                | NormalValue::NillableFloat32ElementArray(_)
                | NormalValue::NillableStringElementArray(_)
                | NormalValue::NillableTimeElementArray(_) => {
                    deepest = deepest.max(above + 1);
                }
                NormalValue::BytesArray(bytes) => {
                    deepest = deepest.max(above + if bytes.is_empty() { 1 } else { 2 });
                }
                NormalValue::NillableBytesArray(Some(bytes)) => {
                    deepest = deepest.max(above + if bytes.is_empty() { 1 } else { 2 });
                }
                NormalValue::NillableBytesArray(None) => {}
                NormalValue::NillableBytesElementArray(bytes) => {
                    deepest = deepest
                        .max(above + 1 + usize::from(bytes.iter().flatten().next().is_some()));
                }
                NormalValue::NillableBoolArray(values) => {
                    deepest = deepest.max(above + usize::from(values.is_some()));
                }
                NormalValue::NillableIntArray(values) => {
                    deepest = deepest.max(above + usize::from(values.is_some()));
                }
                NormalValue::NillableFloat64Array(values) => {
                    deepest = deepest.max(above + usize::from(values.is_some()));
                }
                NormalValue::NillableFloat32Array(values) => {
                    deepest = deepest.max(above + usize::from(values.is_some()));
                }
                NormalValue::NillableStringArray(values) => {
                    deepest = deepest.max(above + usize::from(values.is_some()));
                }
                NormalValue::NillableTimeArray(values) => {
                    deepest = deepest.max(above + usize::from(values.is_some()));
                }
                _ => {}
            },
            Node::Document(document, above) => {
                // The document object and its `values` map.
                deepest = deepest.max(above + 2);
                for field in document.values().values() {
                    // Every field serializes its wrapper, a nil or scalar
                    // value included, so the wrapper alone is a container. A
                    // custom CRDT names itself as an object in that wrapper.
                    deepest = deepest.max(above + 3);
                    if matches!(field.crdt_type(), schema::CType::Custom(_)) {
                        deepest = deepest.max(above + 4);
                    }
                    stack.push(Node::Value(field.value(), above + 3, true));
                }
            }
        }
    }
    deepest
}

/// Refuse an edit whose paths build more containers than the JSON CRDT
/// admits. A path edit is stored, then copied by every write that carries it,
/// so it is bounded where it is taken.
pub fn check_edit_depths(op: &crate::FieldOp) -> Result<()> {
    let crate::FieldOp::Paths(ops) = op else {
        return Ok(());
    };
    // The depth the refusal names is the path's own, so the caller is told how
    // deep the edit it sent was.
    if let Some(depth) = ops
        .iter()
        .map(|op| defra_core::json_crdt::edit_depth(&op.path, &op.edit))
        .find(|depth| *depth > defra_core::json_crdt::MAX_JSON_PATH_DEPTH)
    {
        return Err(Error::JsonDepthTooDeep {
            depth,
            limit: defra_core::json_crdt::MAX_JSON_PATH_DEPTH,
        });
    }
    Ok(())
}

/// Refuse `value` when the containers it encodes are deeper than the JSON CRDT
/// admits, so a write never stores what a read could not materialize.
pub fn check_value_depth(value: &NormalValue) -> Result<()> {
    if matches!(value, NormalValue::UnrenderableJson(_)) {
        return Err(Error::StoredJsonTooDeep);
    }
    let depth = normal_value_depth(value);
    if depth > defra_core::json_crdt::MAX_JSON_PATH_DEPTH {
        return Err(Error::JsonDepthTooDeep {
            depth,
            limit: defra_core::json_crdt::MAX_JSON_PATH_DEPTH,
        });
    }
    Ok(())
}

/// Convert a NormalValue to a JSON value.
///
/// Returns an error if the value contains non-finite floats (NaN, Infinity),
/// matching Go's encoding/json behavior which rejects these values.
pub fn normal_value_to_json(value: &NormalValue) -> Result<serde_json::Value> {
    match value {
        NormalValue::Null => Ok(serde_json::Value::Null),
        NormalValue::Bool(b) => Ok(serde_json::Value::Bool(*b)),
        NormalValue::Int(i) => Ok(serde_json::Value::Number((*i).into())),
        NormalValue::Float64(f) => float64_to_json(*f),
        NormalValue::Float32(f) => float64_to_json(widen_f32(*f)),
        NormalValue::String(s) => Ok(serde_json::Value::String(s.clone())),
        NormalValue::Bytes(b) => Ok(bytes_to_json(b)),
        NormalValue::Blob(blob) => Ok(blob_to_json(blob)),
        NormalValue::Time(t) => Ok(serde_json::Value::String(format_time_rfc3339_nano(t))),
        NormalValue::Json(v) => Ok(v.clone()),
        NormalValue::UnrenderableJson(_) => Err(Error::StoredJsonTooDeep),
        NormalValue::IntArray(arr) => Ok(serde_json::Value::Array(
            arr.iter()
                .map(|i| serde_json::Value::Number((*i).into()))
                .collect(),
        )),
        NormalValue::StringArray(arr) => Ok(serde_json::Value::Array(
            arr.iter()
                .map(|s| serde_json::Value::String(s.clone()))
                .collect(),
        )),
        NormalValue::BoolArray(arr) => Ok(serde_json::Value::Array(
            arr.iter().map(|b| serde_json::Value::Bool(*b)).collect(),
        )),
        NormalValue::NillableFloat64Array(None) | NormalValue::NillableFloat32Array(None) => {
            Ok(serde_json::Value::Null)
        }
        NormalValue::Float64Array(arr) | NormalValue::NillableFloat64Array(Some(arr)) => {
            let mut result = Vec::with_capacity(arr.len());
            for f in arr {
                result.push(float64_to_json(*f)?);
            }
            Ok(serde_json::Value::Array(result))
        }
        NormalValue::Float32Array(arr) | NormalValue::NillableFloat32Array(Some(arr)) => {
            let mut result = Vec::with_capacity(arr.len());
            for f in arr {
                result.push(float64_to_json(widen_f32(*f))?);
            }
            Ok(serde_json::Value::Array(result))
        }
        NormalValue::NillableFloat64ElementArray(arr) => arr
            .iter()
            .map(|value| {
                value
                    .map(float64_to_json)
                    .unwrap_or(Ok(serde_json::Value::Null))
            })
            .collect::<Result<Vec<_>>>()
            .map(serde_json::Value::Array),
        NormalValue::NillableFloat32ElementArray(arr) => arr
            .iter()
            .map(|value| {
                value
                    .map(|value| float64_to_json(widen_f32(value)))
                    .unwrap_or(Ok(serde_json::Value::Null))
            })
            .collect::<Result<Vec<_>>>()
            .map(serde_json::Value::Array),
        NormalValue::JsonArray(arr) => Ok(serde_json::Value::Array(arr.clone())),
        NormalValue::TimeArray(items) => Ok(serde_json::Value::Array(
            items
                .iter()
                .map(|t| format_time_rfc3339_nano(t).into())
                .collect(),
        )),
        NormalValue::NillableTimeElementArray(items) => Ok(serde_json::Value::Array(
            items
                .iter()
                .map(|t| match t {
                    Some(t) => format_time_rfc3339_nano(t).into(),
                    None => serde_json::Value::Null,
                })
                .collect(),
        )),
        // Nillable variants
        NormalValue::NillableBool(opt) => Ok(opt
            .map(serde_json::Value::Bool)
            .unwrap_or(serde_json::Value::Null)),
        NormalValue::NillableInt(opt) => Ok(opt
            .map(|i| serde_json::Value::Number(i.into()))
            .unwrap_or(serde_json::Value::Null)),
        NormalValue::NillableFloat64(opt) => match opt {
            Some(f) => float64_to_json(*f),
            None => Ok(serde_json::Value::Null),
        },
        NormalValue::NillableFloat32(opt) => match opt {
            Some(f) => float64_to_json(widen_f32(*f)),
            None => Ok(serde_json::Value::Null),
        },
        NormalValue::NillableString(opt) => Ok(opt
            .as_ref()
            .map(|s| serde_json::Value::String(s.clone()))
            .unwrap_or(serde_json::Value::Null)),
        // For other types, use JSON serialization
        _ => serde_json::to_value(value).map_err(|e| Error::CborEncode(e.to_string())),
    }
}

/// Encode bytes as standard, padded base64: how a Blob value is written and
/// read.
pub fn base64_encode(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// The bytes a standard, padded base64 text holds, or `None` when it is not
/// one: a Blob input is refused rather than approximated.
pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.decode(text).ok()
}

/// The Blob an older version stored as bytes, as a list of them or as their hex text.
/// The text was not checked then, so one that is not hex is kept as its own bytes.
pub fn stored_blob(value: NormalValue) -> NormalValue {
    let bytes = match value {
        NormalValue::Bytes(bytes) | NormalValue::NillableBytes(Some(bytes)) => bytes,
        NormalValue::String(text) | NormalValue::NillableString(Some(text)) => {
            decode_hex_blob(&text).unwrap_or_else(|| text.into_bytes())
        }
        NormalValue::JsonArray(items) if items.is_empty() => Vec::new(),
        NormalValue::IntArray(items) => {
            let bytes: Option<Vec<u8>> = items.iter().map(|&n| u8::try_from(n).ok()).collect();
            match bytes {
                Some(bytes) => bytes,
                None => return NormalValue::IntArray(items),
            }
        }
        other => return other,
    };
    NormalValue::Blob(defra_core::BlobValue::inline(bytes))
}

/// The JSON of a Blob an older version answered as text.
pub fn blob_text_to_json(text: &str) -> serde_json::Value {
    match stored_blob(NormalValue::String(text.to_owned())) {
        NormalValue::Blob(blob) => blob_to_json(&blob),
        _ => serde_json::Value::Null,
    }
}

fn decode_hex_blob(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let (pairs, _) = text.as_bytes().as_chunks::<2>();
    pairs
        .iter()
        .map(|[high, low]| Some((from_hex_digit(*high)? << 4) | from_hex_digit(*low)?))
        .collect()
}

fn from_hex_digit(digit: u8) -> Option<u8> {
    char::from(digit)
        .to_digit(16)
        .and_then(|value| u8::try_from(value).ok())
}

/// JSON for a Blob value: its identity, the base64 of the bytes it holds inline
/// or the root its pieces lie behind.
pub fn blob_to_json(blob: &defra_core::BlobValue) -> serde_json::Value {
    let mut obj = serde_json::Map::new();
    obj.insert(
        "hash".to_string(),
        serde_json::Value::String(blob.id().to_cid().to_string()),
    );
    obj.insert("size".to_string(), serde_json::Value::from(blob.size()));
    if blob.is_sealed() {
        if let Some(seal) = blob.seal() {
            obj.insert(
                "sealed".to_string(),
                serde_json::Value::String(seal.to_string()),
            );
        }
    } else {
        if let Some(bytes) = blob.inline_bytes() {
            obj.insert(
                "bytes".to_string(),
                serde_json::Value::String(base64_encode(bytes)),
            );
        }
        if let Some(root) = blob.pieces_root() {
            obj.insert(
                "pieces".to_string(),
                serde_json::Value::String(root.to_cid().to_string()),
            );
        }
    }
    serde_json::Value::Object(obj)
}

/// The Blob a JSON map `{hash, size, bytes?}`, `{hash, size, pieces?}` or
/// `{hash, size, sealed?}` names, or `None` when the map is no Blob's: a hash
/// that names no value, a size it does not match, a pieces CID that names no
/// piece list, or members beyond the Blob's own.
fn blob_from_json(
    obj: &serde_json::Map<String, serde_json::Value>,
) -> Option<defra_core::BlobValue> {
    let blob_keys = ["hash", "size", "bytes", "pieces", "sealed"];
    if !obj.keys().all(|key| blob_keys.contains(&key.as_str())) {
        return None;
    }
    let hash = obj.get("hash")?.as_str()?;
    let size = obj.get("size")?.as_u64()?;
    let bytes = match obj.get("bytes") {
        Some(bytes) => Some(bytes.as_str().and_then(base64_decode)?),
        None => None,
    };
    let pieces = match obj.get("pieces") {
        Some(pieces) => Some(pieces.as_str()?),
        None => None,
    };
    let sealed = match obj.get("sealed") {
        Some(sealed) => Some(sealed.as_str()?),
        None => None,
    };
    if [bytes.is_some(), pieces.is_some(), sealed.is_some()]
        .into_iter()
        .filter(|present| *present)
        .count()
        > 1
    {
        return None;
    }
    let (sealed, root) = match (pieces, sealed) {
        (Some(pieces), None) => (None, Some(pieces)),
        (None, Some(sealed)) => (Some(sealed.parse::<defra_core::SealRef>().ok()?), None),
        (None, None) => return defra_core::BlobValue::from_identity(hash, size, bytes),
        _ => return None,
    };
    let identity = defra_core::BlobValue::from_identity(hash, size, None)?;
    let body = match (sealed, root) {
        (Some(seal), None) => defra_core::BlobBody::sealed_ref(seal),
        (None, Some(root)) => {
            // A pieces value keeps its root, so the bytes stay findable behind it.
            let root = cid::Cid::try_from(root).ok()?;
            let root = defra_core::ListRoot::from_cid(&root).ok()?;
            defra_core::BlobBody::Pieces(root)
        }
        _ => return None,
    };
    defra_core::BlobValue::with_body(identity.id(), body).ok()
}

const TWO_POW_63: u64 = 1_u64 << 63;

/// The signed integer a JSON float materializes as, if any. `i64::MAX as f64`
/// rounds up to 2^63, so the upper bound is exclusive. Preserve negative zero.
pub(crate) fn json_i64_from_float(f: f64) -> Option<i64> {
    const END: f64 = TWO_POW_63 as f64;
    if (-END..END).contains(&f) && f.fract() == 0.0 && !(f == 0.0 && f.is_sign_negative()) {
        Some(f as i64)
    } else {
        None
    }
}

/// Compare in i128: a cast back to i64 or u64 would saturate at the maximum
/// and hide rounding to 2^63 or 2^64.
pub(crate) fn rounded_integer(n: &serde_json::Number, f: f64) -> Option<i128> {
    n.as_i128().filter(|&i| f as i128 != i)
}

/// The numeric identity shared by register encoding and unchanged-field
/// checks. Never round an integer through f64.
#[derive(PartialEq)]
pub(crate) enum RegisterNumber {
    Integer(i64),
    Unsigned(u64),
    Float(u64),
}

pub(crate) fn register_number(n: &serde_json::Number) -> Option<RegisterNumber> {
    if let Some(i) = n.as_i64() {
        return Some(RegisterNumber::Integer(i));
    }
    if let Some(u) = n.as_u64() {
        return Some(RegisterNumber::Unsigned(u));
    }
    let f = n.as_f64()?;
    // Every binary64 in [2^63, 2^64) is an exact unsigned integer.
    const START: f64 = TWO_POW_63 as f64;
    if (START..2.0 * START).contains(&f) {
        return Some(RegisterNumber::Unsigned(f as u64));
    }
    Some(match json_i64_from_float(f) {
        Some(i) => RegisterNumber::Integer(i),
        None => RegisterNumber::Float(f.to_bits()),
    })
}

/// Compare JSON register values without allocating CBOR trees or sorting
/// object keys. A failed conversion must not equate two invalid numbers.
pub fn same_register_json(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    use serde_json::Value;
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => match (register_number(x), register_number(y)) {
            (Some(x), Some(y)) => x == y,
            _ => x == y,
        },
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(key, value)| y.get(key).is_some_and(|v| same_register_json(value, v)))
        }
        (Value::Array(x), Value::Array(y)) => same_register_json_array(x, y),
        _ => a == b,
    }
}

/// Compare array elements in register order, including nested numbers.
pub fn same_register_json_array(a: &[serde_json::Value], b: &[serde_json::Value]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same_register_json(x, y))
}

/// Convert an f64 to JSON, rejecting NaN and infinity in Go's error wording.
/// The first float above the signed range, 2^63, is an unsigned integer.
pub fn float64_to_json(f: f64) -> Result<serde_json::Value> {
    if f == TWO_POW_63 as f64 {
        return Ok(serde_json::Value::from(TWO_POW_63));
    }
    if let Some(i) = json_i64_from_float(f) {
        return Ok(serde_json::Value::from(i));
    }
    serde_json::Number::from_f64(f)
        .map(serde_json::Value::Number)
        .ok_or_else(|| Error::NonFiniteFloat(go_non_finite(f).to_owned()))
}

/// Encode raw bytes as a lowercase hex JSON string.
///
/// Canonical wire form for [`NormalValue::Bytes`] (#1294). Matches Go's GraphQL
/// Blob scalar when values are raw bytes, and aligns document / query-types /
/// mutation converters on one representation.
pub fn bytes_to_hex_string(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut buf = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(buf, "{:02x}", byte);
    }
    buf
}

/// JSON value for raw bytes: lowercase hex string.
pub fn bytes_to_json(bytes: &[u8]) -> serde_json::Value {
    serde_json::Value::String(bytes_to_hex_string(bytes))
}

/// Canonical CBOR key ordering (RFC 7049 Section 3.9, RFC 8949).
/// Keys are sorted by:
/// 1. Length first (shorter keys come first)
/// 2. Lexicographically (bytewise) within same length
pub fn canonical_cbor_key_order(a: &&str, b: &&str) -> std::cmp::Ordering {
    match a.len().cmp(&b.len()) {
        std::cmp::Ordering::Equal => a.cmp(b),
        other => other,
    }
}
