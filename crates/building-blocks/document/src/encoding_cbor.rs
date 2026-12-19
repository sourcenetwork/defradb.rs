//! CBOR encoding/decoding helpers for NormalValue conversion.

use crate::encoding::{base64_encode, format_time_rfc3339_nano};
use crate::error::{Error, Result};
use crate::NormalValue;

/// Convert a NormalValue to a ciborium::Value for CBOR encoding.
///
/// Returns an error if nested document encoding fails.
pub fn normal_value_to_cbor(value: &NormalValue) -> Result<ciborium::Value> {
    match value {
        NormalValue::Null => Ok(ciborium::Value::Null),
        NormalValue::Bool(b) => Ok(ciborium::Value::Bool(*b)),
        NormalValue::Int(i) => Ok(ciborium::Value::Integer((*i).into())),
        NormalValue::Float64(f) => Ok(ciborium::Value::Float(*f)),
        NormalValue::Float32(f) => Ok(ciborium::Value::Float(*f as f64)),
        NormalValue::String(s) => Ok(ciborium::Value::Text(s.clone())),
        NormalValue::Bytes(b) => Ok(ciborium::Value::Bytes(b.clone())),
        // A stored Blob keeps its bytes: the `{hash, size, bytes}` or
        // `{hash, size, pieces}` map, or the identity alone when it has none.
        NormalValue::Blob(blob) => {
            let bytes = blob.to_cbor()?;
            ciborium::from_reader(&bytes[..])
                .map_err(|e| Error::CborDecode(format!("blob value: {}", e)))
        }
        NormalValue::Time(t) => Ok(ciborium::Value::Text(format_time_rfc3339_nano(t))),
        NormalValue::Json(v) => json_to_cbor_value(v),
        NormalValue::IntArray(arr) => Ok(ciborium::Value::Array(
            arr.iter()
                .map(|i| ciborium::Value::Integer((*i).into()))
                .collect(),
        )),
        NormalValue::StringArray(arr) => Ok(ciborium::Value::Array(
            arr.iter()
                .map(|s| ciborium::Value::Text(s.clone()))
                .collect(),
        )),
        NormalValue::BoolArray(arr) => Ok(ciborium::Value::Array(
            arr.iter().map(|b| ciborium::Value::Bool(*b)).collect(),
        )),
        NormalValue::Float64Array(arr) => Ok(ciborium::Value::Array(
            arr.iter().map(|f| ciborium::Value::Float(*f)).collect(),
        )),
        NormalValue::Float32Array(arr) => Ok(ciborium::Value::Array(
            arr.iter()
                .map(|f| ciborium::Value::Float(*f as f64))
                .collect(),
        )),
        NormalValue::JsonArray(arr) => {
            let cbor_values: Result<Vec<ciborium::Value>> =
                arr.iter().map(json_to_cbor_value).collect();
            Ok(ciborium::Value::Array(cbor_values?))
        }
        // Nillable variants - encode as value or null
        NormalValue::NillableBool(opt) => Ok(opt
            .map(ciborium::Value::Bool)
            .unwrap_or(ciborium::Value::Null)),
        NormalValue::NillableInt(opt) => Ok(opt
            .map(|i| ciborium::Value::Integer(i.into()))
            .unwrap_or(ciborium::Value::Null)),
        NormalValue::NillableFloat64(opt) => Ok(opt
            .map(ciborium::Value::Float)
            .unwrap_or(ciborium::Value::Null)),
        NormalValue::NillableFloat32(opt) => Ok(opt
            .map(|f| ciborium::Value::Float(f as f64))
            .unwrap_or(ciborium::Value::Null)),
        NormalValue::NillableString(opt) => Ok(opt
            .as_ref()
            .map(|s| ciborium::Value::Text(s.clone()))
            .unwrap_or(ciborium::Value::Null)),
        NormalValue::NillableBytes(opt) => Ok(opt
            .as_ref()
            .map(|b| ciborium::Value::Bytes(b.clone()))
            .unwrap_or(ciborium::Value::Null)),
        NormalValue::NillableTime(opt) => Ok(opt
            .map(|t| ciborium::Value::Text(format_time_rfc3339_nano(&t)))
            .unwrap_or(ciborium::Value::Null)),
        // Document value - propagate errors instead of silently converting to null
        NormalValue::Document(doc) => {
            let bytes = doc.to_cbor()?;
            ciborium::from_reader(&mut bytes.as_slice())
                .map_err(|e| Error::CborDecode(format!("nested document: {}", e)))
        }
        NormalValue::NillableDocument(opt) => match opt {
            Some(doc) => {
                let bytes = doc.to_cbor()?;
                ciborium::from_reader(&mut bytes.as_slice())
                    .map_err(|e| Error::CborDecode(format!("nested document: {}", e)))
            }
            None => Ok(ciborium::Value::Null),
        },
        // Additional array types
        NormalValue::BytesArray(arr) => Ok(ciborium::Value::Array(
            arr.iter()
                .map(|b| ciborium::Value::Bytes(b.clone()))
                .collect(),
        )),
        NormalValue::TimeArray(arr) => Ok(ciborium::Value::Array(
            arr.iter()
                .map(|t| ciborium::Value::Text(format_time_rfc3339_nano(t)))
                .collect(),
        )),
        NormalValue::DocumentArray(arr) => {
            let mut result = Vec::with_capacity(arr.len());
            for doc in arr {
                let bytes = doc.to_cbor()?;
                let cbor_val: ciborium::Value = ciborium::from_reader(&mut bytes.as_slice())
                    .map_err(|e| Error::CborDecode(format!("document array element: {}", e)))?;
                result.push(cbor_val);
            }
            Ok(ciborium::Value::Array(result))
        }
        // Nillable array types
        NormalValue::NillableBoolArray(opt) => Ok(opt
            .as_ref()
            .map(|arr| {
                ciborium::Value::Array(arr.iter().map(|b| ciborium::Value::Bool(*b)).collect())
            })
            .unwrap_or(ciborium::Value::Null)),
        NormalValue::NillableIntArray(opt) => Ok(opt
            .as_ref()
            .map(|arr| {
                ciborium::Value::Array(
                    arr.iter()
                        .map(|i| ciborium::Value::Integer((*i).into()))
                        .collect(),
                )
            })
            .unwrap_or(ciborium::Value::Null)),
        NormalValue::NillableFloat64Array(opt) => Ok(opt
            .as_ref()
            .map(|arr| {
                ciborium::Value::Array(arr.iter().map(|f| ciborium::Value::Float(*f)).collect())
            })
            .unwrap_or(ciborium::Value::Null)),
        NormalValue::NillableFloat32Array(opt) => Ok(opt
            .as_ref()
            .map(|arr| {
                ciborium::Value::Array(
                    arr.iter()
                        .map(|f| ciborium::Value::Float(*f as f64))
                        .collect(),
                )
            })
            .unwrap_or(ciborium::Value::Null)),
        NormalValue::NillableStringArray(opt) => Ok(opt
            .as_ref()
            .map(|arr: &Vec<String>| {
                ciborium::Value::Array(
                    arr.iter()
                        .map(|s| ciborium::Value::Text(s.clone()))
                        .collect(),
                )
            })
            .unwrap_or(ciborium::Value::Null)),
        NormalValue::NillableBytesArray(opt) => Ok(opt
            .as_ref()
            .map(|arr| {
                ciborium::Value::Array(
                    arr.iter()
                        .map(|b| ciborium::Value::Bytes(b.clone()))
                        .collect(),
                )
            })
            .unwrap_or(ciborium::Value::Null)),
        NormalValue::NillableTimeArray(opt) => Ok(opt
            .as_ref()
            .map(|arr| {
                ciborium::Value::Array(
                    arr.iter()
                        .map(|t| ciborium::Value::Text(format_time_rfc3339_nano(t)))
                        .collect(),
                )
            })
            .unwrap_or(ciborium::Value::Null)),
        // Arrays with nillable elements
        NormalValue::NillableBoolElementArray(arr) => Ok(ciborium::Value::Array(
            arr.iter()
                .map(|opt| {
                    opt.map(ciborium::Value::Bool)
                        .unwrap_or(ciborium::Value::Null)
                })
                .collect(),
        )),
        NormalValue::NillableIntElementArray(arr) => Ok(ciborium::Value::Array(
            arr.iter()
                .map(|opt| {
                    opt.map(|i| ciborium::Value::Integer(i.into()))
                        .unwrap_or(ciborium::Value::Null)
                })
                .collect(),
        )),
        NormalValue::NillableFloat64ElementArray(arr) => Ok(ciborium::Value::Array(
            arr.iter()
                .map(|opt| {
                    opt.map(ciborium::Value::Float)
                        .unwrap_or(ciborium::Value::Null)
                })
                .collect(),
        )),
        NormalValue::NillableFloat32ElementArray(arr) => Ok(ciborium::Value::Array(
            arr.iter()
                .map(|opt| {
                    opt.map(|f| ciborium::Value::Float(f as f64))
                        .unwrap_or(ciborium::Value::Null)
                })
                .collect(),
        )),
        NormalValue::NillableStringElementArray(arr) => Ok(ciborium::Value::Array(
            arr.iter()
                .map(|opt| {
                    opt.as_ref()
                        .map(|s| ciborium::Value::Text(s.clone()))
                        .unwrap_or(ciborium::Value::Null)
                })
                .collect(),
        )),
        NormalValue::NillableBytesElementArray(arr) => Ok(ciborium::Value::Array(
            arr.iter()
                .map(|opt| {
                    opt.as_ref()
                        .map(|b| ciborium::Value::Bytes(b.clone()))
                        .unwrap_or(ciborium::Value::Null)
                })
                .collect(),
        )),
        NormalValue::NillableTimeElementArray(arr) => Ok(ciborium::Value::Array(
            arr.iter()
                .map(|opt: &Option<chrono::DateTime<chrono::FixedOffset>>| {
                    opt.map(|t| ciborium::Value::Text(format_time_rfc3339_nano(&t)))
                        .unwrap_or(ciborium::Value::Null)
                })
                .collect(),
        )),
        NormalValue::NillableDocumentElementArray(arr) => {
            let mut result = Vec::with_capacity(arr.len());
            for opt in arr {
                let cbor_val = match opt {
                    Some(doc) => {
                        let bytes = doc.to_cbor()?;
                        ciborium::from_reader(&mut bytes.as_slice()).map_err(|e| {
                            Error::CborDecode(format!("document array element: {}", e))
                        })?
                    }
                    None => ciborium::Value::Null,
                };
                result.push(cbor_val);
            }
            Ok(ciborium::Value::Array(result))
        }
        NormalValue::NillableDocumentArray(opt) => match opt {
            Some(arr) => {
                let mut result = Vec::with_capacity(arr.len());
                for doc in arr {
                    let bytes = doc.to_cbor()?;
                    let cbor_val: ciborium::Value = ciborium::from_reader(&mut bytes.as_slice())
                        .map_err(|e| Error::CborDecode(format!("document array element: {}", e)))?;
                    result.push(cbor_val);
                }
                Ok(ciborium::Value::Array(result))
            }
            None => Ok(ciborium::Value::Null),
        },
        NormalValue::UnrenderableJson(_) => Err(Error::StoredJsonTooDeep),
        // JsonLeaf is an internal type for index key generation, not for CBOR encoding
        NormalValue::JsonLeaf(_) => Err(Error::CborEncode(
            "JsonLeaf is an internal indexing type and cannot be encoded to CBOR".to_string(),
        )),
    }
}

#[derive(Clone, Copy)]
enum JsonNumbers {
    GoFloat,
    LosslessFloat,
    Register,
}

/// Convert a JSON value to a ciborium::Value.
pub(crate) fn json_to_cbor_value(value: &serde_json::Value) -> Result<ciborium::Value> {
    encode_json(value, JsonNumbers::GoFloat)
}

/// Scalar and relation votes retain their float spelling except where it
/// would round an integer, including inside child maps and arrays.
pub fn lossless_float_json_to_cbor(value: &serde_json::Value) -> Result<ciborium::Value> {
    encode_json(value, JsonNumbers::LosslessFloat)
}

/// Register containers retain exact integers and encode integral floats
/// the same way they materialize, so reading and restating a value cannot
/// change its vote. Document IDs keep the Go-compatible float representation.
pub fn register_json_to_cbor(value: &serde_json::Value) -> Result<ciborium::Value> {
    encode_json(value, JsonNumbers::Register)
}

fn encode_json(value: &serde_json::Value, numbers: JsonNumbers) -> Result<ciborium::Value> {
    match value {
        serde_json::Value::Null => Ok(ciborium::Value::Null),
        serde_json::Value::Bool(b) => Ok(ciborium::Value::Bool(*b)),
        serde_json::Value::Number(n) => {
            if matches!(numbers, JsonNumbers::Register) {
                use crate::encoding::{register_number, RegisterNumber};
                return match register_number(n) {
                    Some(RegisterNumber::Integer(i)) => Ok(ciborium::Value::Integer(i.into())),
                    Some(RegisterNumber::Unsigned(u)) => Ok(ciborium::Value::Integer(u.into())),
                    Some(RegisterNumber::Float(bits)) => {
                        Ok(ciborium::Value::Float(f64::from_bits(bits)))
                    }
                    None => Err(Error::JsonNumberOutOfRange(n.to_string())),
                };
            }
            // Go's JSON type stores ALL numbers as float64 (via GetFloat64()).
            // CBOR canonical encoding with ShortestFloat16 then encodes them
            // as the smallest float representation. We must match this to
            // produce identical CBOR bytes and thus identical docIDs.
            let f = n
                .as_f64()
                .ok_or_else(|| Error::JsonNumberOutOfRange(n.to_string()))?;
            if matches!(numbers, JsonNumbers::LosslessFloat) {
                if let Some(i) = crate::encoding::rounded_integer(n, f) {
                    let integer = i
                        .try_into()
                        .map_err(|_| Error::JsonNumberOutOfRange(n.to_string()))?;
                    return Ok(ciborium::Value::Integer(integer));
                }
            }
            Ok(ciborium::Value::Float(f))
        }
        serde_json::Value::String(s) => Ok(ciborium::Value::Text(s.clone())),
        serde_json::Value::Array(arr) => {
            let mut result = Vec::with_capacity(arr.len());
            for v in arr {
                result.push(encode_json(v, numbers)?);
            }
            Ok(ciborium::Value::Array(result))
        }
        serde_json::Value::Object(obj) => {
            // Sort keys using canonical CBOR ordering for Go compatibility
            let mut keys: Vec<&String> = obj.keys().collect();
            keys.sort_by(|a, b| {
                crate::encoding::canonical_cbor_key_order(&a.as_str(), &b.as_str())
            });

            let mut entries = Vec::with_capacity(obj.len());
            for k in keys {
                let v = obj.get(k).unwrap();
                entries.push((ciborium::Value::Text(k.clone()), encode_json(v, numbers)?));
            }
            Ok(ciborium::Value::Map(entries))
        }
    }
}

/// Convert a ciborium::Value to a NormalValue.
///
/// This is used for decoding CBOR bytes back into document values.
pub fn cbor_to_normal_value(value: ciborium::Value) -> Result<NormalValue> {
    // A Blob is the one map a field stores that is not JSON: it names bytes by
    // a CID and a length. A map that is no Blob's falls through to the JSON arm.
    match defra_core::BlobValue::from_value(&value) {
        Some(Ok(blob)) => return Ok(NormalValue::Blob(blob)),
        Some(Err(error)) => return Err(Error::Blob(error)),
        None => {}
    }

    match value {
        ciborium::Value::Null => Ok(NormalValue::Null),
        ciborium::Value::Bool(b) => Ok(NormalValue::Bool(b)),
        ciborium::Value::Integer(i) => {
            let val = i128::from(i);
            match i64::try_from(val) {
                Ok(i) => Ok(NormalValue::Int(i)),
                Err(_) => cbor_integer_to_json(val).map(NormalValue::Json),
            }
        }
        ciborium::Value::Float(f) => Ok(NormalValue::Float64(f)),
        ciborium::Value::Text(s) => Ok(NormalValue::String(s)),
        ciborium::Value::Bytes(b) => Ok(NormalValue::Bytes(b)),
        ciborium::Value::Array(arr) => {
            if arr.is_empty() {
                return Ok(NormalValue::JsonArray(vec![]));
            }
            // Try to infer array type from first element
            match &arr[0] {
                ciborium::Value::Bool(_) => {
                    let mut bools = Vec::with_capacity(arr.len());
                    let mut has_null = false;
                    for v in &arr {
                        match v {
                            ciborium::Value::Bool(b) => bools.push(Some(*b)),
                            ciborium::Value::Null => {
                                has_null = true;
                                bools.push(None);
                            }
                            _ => {
                                return cbor_array_to_json_array(arr.into_iter());
                            }
                        }
                    }
                    if has_null {
                        Ok(NormalValue::NillableBoolElementArray(bools))
                    } else {
                        Ok(NormalValue::BoolArray(
                            bools
                                .into_iter()
                                .map(|opt| {
                                    opt.ok_or_else(|| {
                                        Error::CborDecode("unexpected null in typed array".into())
                                    })
                                })
                                .collect::<Result<Vec<_>>>()?,
                        ))
                    }
                }
                ciborium::Value::Integer(first) if i64::try_from(i128::from(*first)).is_ok() => {
                    let mut ints = Vec::with_capacity(arr.len());
                    let mut has_null = false;
                    for v in &arr {
                        match v {
                            ciborium::Value::Integer(i) => {
                                let Ok(i) = i64::try_from(i128::from(*i)) else {
                                    return cbor_array_to_json_array(arr.into_iter());
                                };
                                ints.push(Some(i));
                            }
                            ciborium::Value::Null => {
                                has_null = true;
                                ints.push(None);
                            }
                            _ => {
                                return cbor_array_to_json_array(arr.into_iter());
                            }
                        }
                    }
                    if has_null {
                        Ok(NormalValue::NillableIntElementArray(ints))
                    } else {
                        Ok(NormalValue::IntArray(
                            ints.into_iter()
                                .map(|opt| {
                                    opt.ok_or_else(|| {
                                        Error::CborDecode("unexpected null in typed array".into())
                                    })
                                })
                                .collect::<Result<Vec<_>>>()?,
                        ))
                    }
                }
                ciborium::Value::Float(_) => {
                    let mut floats = Vec::with_capacity(arr.len());
                    let mut has_null = false;
                    for v in &arr {
                        match v {
                            ciborium::Value::Float(f) => floats.push(Some(*f)),
                            ciborium::Value::Null => {
                                has_null = true;
                                floats.push(None);
                            }
                            _ => {
                                return cbor_array_to_json_array(arr.into_iter());
                            }
                        }
                    }
                    if has_null {
                        Ok(NormalValue::NillableFloat64ElementArray(floats))
                    } else {
                        Ok(NormalValue::Float64Array(
                            floats
                                .into_iter()
                                .map(|opt| {
                                    opt.ok_or_else(|| {
                                        Error::CborDecode("unexpected null in typed array".into())
                                    })
                                })
                                .collect::<Result<Vec<_>>>()?,
                        ))
                    }
                }
                ciborium::Value::Text(_) => {
                    let mut strings: Vec<Option<String>> = Vec::with_capacity(arr.len());
                    let mut has_null = false;
                    for v in &arr {
                        match v {
                            ciborium::Value::Text(s) => strings.push(Some(s.clone())),
                            ciborium::Value::Null => {
                                has_null = true;
                                strings.push(None);
                            }
                            _ => {
                                return cbor_array_to_json_array(arr.into_iter());
                            }
                        }
                    }
                    if has_null {
                        Ok(NormalValue::NillableStringElementArray(strings))
                    } else {
                        Ok(NormalValue::StringArray(
                            strings
                                .into_iter()
                                .map(|opt| {
                                    opt.ok_or_else(|| {
                                        Error::CborDecode("unexpected null in typed array".into())
                                    })
                                })
                                .collect::<Result<Vec<_>>>()?,
                        ))
                    }
                }
                _ => {
                    // Complex array - convert to JSON array
                    let mut json_arr = Vec::with_capacity(arr.len());
                    for v in arr {
                        json_arr.push(cbor_value_to_json(&v)?);
                    }
                    Ok(NormalValue::JsonArray(json_arr))
                }
            }
        }
        ciborium::Value::Map(map) => {
            // Convert map to JSON object
            let mut json_obj = serde_json::Map::new();
            for (k, v) in map {
                let key = match k {
                    ciborium::Value::Text(s) => s,
                    _ => return Err(Error::CborDecode("map key must be text".into())),
                };
                json_obj.insert(key, cbor_value_to_json(&v)?);
            }
            Ok(NormalValue::Json(serde_json::Value::Object(json_obj)))
        }
        ciborium::Value::Tag(_, _) => Err(Error::CborDecode("CBOR tags not supported".into())),
        _ => Err(Error::CborDecode("unsupported CBOR value type".into())),
    }
}

/// Helper to convert CBOR array to JSON array when types are mixed.
fn cbor_array_to_json_array<I>(iter: I) -> Result<NormalValue>
where
    I: Iterator<Item = ciborium::Value>,
{
    let mut json_arr = Vec::new();
    for v in iter {
        json_arr.push(cbor_value_to_json(&v)?);
    }
    Ok(NormalValue::JsonArray(json_arr))
}

fn cbor_integer_to_json(value: i128) -> Result<serde_json::Value> {
    serde_json::Number::from_i128(value)
        .map(serde_json::Value::Number)
        .ok_or_else(|| Error::CborDecode(format!("integer out of JSON range: {value}")))
}

/// Convert a ciborium::Value to a serde_json::Value.
fn cbor_value_to_json(value: &ciborium::Value) -> Result<serde_json::Value> {
    match value {
        ciborium::Value::Null => Ok(serde_json::Value::Null),
        ciborium::Value::Bool(b) => Ok(serde_json::Value::Bool(*b)),
        ciborium::Value::Integer(i) => cbor_integer_to_json(i128::from(*i)),
        ciborium::Value::Float(f) => crate::encoding::float64_to_json(*f),
        ciborium::Value::Text(s) => Ok(serde_json::Value::String(s.clone())),
        ciborium::Value::Bytes(b) => Ok(serde_json::Value::String(base64_encode(b))),
        ciborium::Value::Array(arr) => {
            let mut json_arr = Vec::with_capacity(arr.len());
            for v in arr {
                json_arr.push(cbor_value_to_json(v)?);
            }
            Ok(serde_json::Value::Array(json_arr))
        }
        ciborium::Value::Map(map) => {
            let mut json_obj = serde_json::Map::new();
            for (k, v) in map {
                let key = match k {
                    ciborium::Value::Text(s) => s.clone(),
                    _ => return Err(Error::CborDecode("map key must be text".into())),
                };
                json_obj.insert(key, cbor_value_to_json(v)?);
            }
            Ok(serde_json::Value::Object(json_obj))
        }
        _ => Err(Error::CborDecode(
            "unsupported CBOR value type for JSON conversion".into(),
        )),
    }
}
