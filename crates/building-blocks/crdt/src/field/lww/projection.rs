//! Read either the block serializer's spelling or the canonical stored spelling.
//! Only the declared kind can distinguish a Blob from an array of small integers.

use ciborium::Value;
use document::encoding::{cbor_to_normal_value, stored_blob};
use document::NormalValue;
use schema::{FieldDescription, FieldKind, ScalarArrayKind, ScalarKind};

use super::FieldCrdtError;

pub(super) fn project(field: &FieldDescription, item: Value) -> crate::Result<NormalValue> {
    if matches!(item, Value::Null) {
        return Ok(NormalValue::Null);
    }
    let value = match &field.kind {
        FieldKind::Scalar(kind) => match (kind.base_kind(), item) {
            (ScalarKind::NillableBlob, Value::Array(items)) => items
                .into_iter()
                .map(|item| u8::try_from(i128::from(item.as_integer()?)).ok())
                .collect::<Option<Vec<_>>>()
                .map(NormalValue::Bytes)
                .map(stored_blob),
            (ScalarKind::NillableBlob, item) => cbor_to_normal_value(item).ok().map(stored_blob),
            (ScalarKind::NillableDateTime, Value::Text(text)) => time(&text),
            (ScalarKind::NillableFloat64, item) => float(item).map(NormalValue::Float64),
            (ScalarKind::NillableFloat32, item) => {
                float(item).map(|n| NormalValue::Float32(n as f32))
            }
            (ScalarKind::NillableJson, item) => json(item).map(NormalValue::Json),
            (_, item) => cbor_to_normal_value(item).ok(),
        },
        FieldKind::ScalarArray(kind) => array(*kind, item),
        _ => cbor_to_normal_value(item).ok(),
    };
    value.ok_or_else(|| FieldCrdtError::Decode {
        field: field.name.clone(),
        message: "invalid LWW state".into(),
    })
}

fn is_field_value(entry: &Value) -> bool {
    let Some(pair) = entry.as_map() else {
        return false;
    };
    let [(first, a), (second, b)] = pair.as_slice() else {
        return false;
    };
    let kind = match (first.as_text(), second.as_text()) {
        (Some("crdt_type"), Some("value")) => a,
        (Some("value"), Some("crdt_type")) => b,
        _ => return false,
    };
    match kind {
        Value::Integer(n) => u8::try_from(i128::from(*n)).is_ok(),
        Value::Map(m) => {
            matches!(m.as_slice(), [(key, Value::Text(_))] if key.as_text() == Some("custom"))
        }
        _ => false,
    }
}

// Serde writes a Document as an optional id and a map of FieldValue wrappers.
// A canonical field map or JSON object may itself have a field named `values`.
// Even `{"values": {}}` is a complete wire envelope. Stored maps must
// bypass this step because a real field can have exactly the same spelling.
pub(super) fn document_fields(item: Value) -> Value {
    match item {
        Value::Array(mut items) => {
            for child in &mut items {
                *child = document_fields(std::mem::replace(child, Value::Null));
            }
            Value::Array(items)
        }
        Value::Map(mut entries) => {
            let Some(index) = entries
                .iter()
                .position(|(key, _)| key.as_text() == Some("values"))
            else {
                return Value::Map(entries);
            };
            match entries.len() {
                1 => {}
                2 => {
                    let (key, id) = &entries[1 - index];
                    if key.as_text() != Some("id") || id.deserialized::<document::DocID>().is_err()
                    {
                        return Value::Map(entries);
                    }
                }
                _ => return Value::Map(entries),
            }
            let Value::Map(fields) = &mut entries[index].1 else {
                return Value::Map(entries);
            };
            if !fields.iter().all(|(_, entry)| is_field_value(entry)) {
                return Value::Map(entries);
            }
            for (_, entry) in fields.iter_mut() {
                let pair = entry.as_map_mut().expect("checked field wrapper");
                let index = usize::from(pair[0].0.as_text() != Some("value"));
                let value = pair.swap_remove(index).1;
                // Only these tags require a document. In particular, an LWW
                // child may be JSON with exactly the same envelope shape.
                let kind = pair[0]
                    .1
                    .as_integer()
                    .and_then(|n| u8::try_from(i128::from(n)).ok())
                    .map(schema::CType::from_u8);
                *entry = match kind {
                    Some(schema::CType::Object | schema::CType::Composite) => {
                        document_fields(value)
                    }
                    _ => value,
                };
            }
            Value::Map(std::mem::take(fields))
        }
        other => other,
    }
}

// Keep integer wire values intact; canonical storage performs its own conversion.
// A single unrepresentable element rejects its containing array or object.
fn json(item: Value) -> Option<serde_json::Value> {
    use serde_json::Value as Json;
    Some(match item {
        Value::Null => Json::Null,
        Value::Bool(flag) => Json::Bool(flag),
        Value::Integer(n) => {
            let n = i128::from(n);
            if let Ok(signed) = i64::try_from(n) {
                Json::from(signed)
            } else {
                Json::from(u64::try_from(n).ok()?)
            }
        }
        Value::Float(n) => Json::Number(serde_json::Number::from_f64(n)?),
        Value::Text(text) => Json::String(text),
        Value::Bytes(bytes) => Json::Array(bytes.into_iter().map(Json::from).collect()),
        Value::Array(items) => Json::Array(items.into_iter().map(json).collect::<Option<_>>()?),
        Value::Map(entries) => {
            let mut map = serde_json::Map::new();
            for (key, item) in entries {
                map.insert(key.into_text().ok()?, json(item)?);
            }
            Json::Object(map)
        }
        _ => return None,
    })
}

fn parse_rfc3339_time(text: &str) -> Option<NormalValue> {
    document::rfc3339::parse_rfc3339(text).map(NormalValue::Time)
}

fn parse_signed_year_time(text: &str) -> Option<NormalValue> {
    document::rfc3339::parse_rfc3339_or_signed_year_utc(text).map(NormalValue::Time)
}

fn time(text: &str) -> Option<NormalValue> {
    time_with(text, parse_rfc3339_time)
}

fn array_time(text: &str) -> Option<NormalValue> {
    time_with(text, parse_signed_year_time)
}

type TimeParser = fn(&str) -> Option<NormalValue>;

fn time_with(text: &str, parse: TimeParser) -> Option<NormalValue> {
    if let Some(time) = parse(text) {
        return Some(time);
    }
    // Legacy leap seconds read as the last representable second, preserving
    // the original fraction and offset. Do not rewrite an offset or minute.
    if text.get(16..19) != Some(":60") {
        return None;
    }
    parse(&format!("{}:59{}", &text[..16], &text[19..]))
}

type Convert<T> = fn(Value) -> Option<T>;

fn nullable<T>(items: std::vec::IntoIter<Value>, convert: Convert<T>) -> Option<Vec<Option<T>>> {
    items
        .map(|item| match item {
            Value::Null => Some(None),
            other => convert(other).map(Some),
        })
        .collect()
}

// The untyped reader decodes null-first arrays as JSON. Non-finite
// elements cannot be read back in that representation.
fn readable_floats<T>(values: Vec<Option<T>>) -> Option<Vec<Option<T>>>
where
    T: Copy + Into<f64>,
{
    if matches!(values.first(), Some(None))
        && values.iter().flatten().any(|n| !(*n).into().is_finite())
    {
        return None;
    }
    Some(values)
}

fn float(item: Value) -> Option<f64> {
    match item {
        Value::Float(n) => Some(n),
        Value::Integer(n) => Some(i128::from(n) as f64),
        _ => None,
    }
}

fn array(kind: ScalarArrayKind, item: Value) -> Option<NormalValue> {
    use ScalarArrayKind as Kind;
    let Value::Array(items) = item else {
        return cbor_to_normal_value(item).ok();
    };
    let boolean = |item: Value| item.as_bool();
    let int = |item: Value| i64::try_from(i128::from(item.as_integer()?)).ok();
    let single = |item: Value| float(item).map(|n| n as f32);
    let string = |item: Value| item.into_text().ok();
    let date = |item: Value| array_time(item.as_text()?)?.as_time().copied();
    let items = items.into_iter();
    Some(match kind {
        Kind::BoolArray => NormalValue::BoolArray(items.map(boolean).collect::<Option<_>>()?),
        Kind::IntArray => NormalValue::IntArray(items.map(int).collect::<Option<_>>()?),
        Kind::Float64Array => NormalValue::Float64Array(items.map(float).collect::<Option<_>>()?),
        Kind::Float32Array => NormalValue::Float32Array(items.map(single).collect::<Option<_>>()?),
        Kind::StringArray => NormalValue::StringArray(items.map(string).collect::<Option<_>>()?),
        Kind::DateTimeArray => NormalValue::TimeArray(items.map(date).collect::<Option<_>>()?),
        Kind::NillableBoolArray => NormalValue::NillableBoolElementArray(nullable(items, boolean)?),
        Kind::NillableIntArray => NormalValue::NillableIntElementArray(nullable(items, int)?),
        Kind::NillableFloat64Array => {
            NormalValue::NillableFloat64ElementArray(readable_floats(nullable(items, float)?)?)
        }
        Kind::NillableFloat32Array => {
            NormalValue::NillableFloat32ElementArray(readable_floats(nullable(items, single)?)?)
        }
        Kind::NillableStringArray => {
            NormalValue::NillableStringElementArray(nullable(items, string)?)
        }
        Kind::NillableDateTimeArray => {
            NormalValue::NillableTimeElementArray(nullable(items, date)?)
        }
        _ => return None,
    })
}
