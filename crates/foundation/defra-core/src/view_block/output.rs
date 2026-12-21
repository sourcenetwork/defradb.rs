//! A view's JSON output document as a DAG-CBOR map, and back.
//!
//! Objects become maps, whose keys DAG-CBOR orders canonically, so the key
//! order never depends on `serde_json`'s `preserve_order`. A JSON integer
//! fitting `u64` or `i64` becomes a CBOR integer and any other number a
//! 64-bit float, so `1` and `1.0` stay apart. `-0.0` becomes `0.0`: DAG-CBOR,
//! as `serde_ipld_dagcbor` decodes it, has no negative zero.

use std::collections::BTreeMap;

use ipld_core::ipld::Ipld;
use serde_json::{Map, Number, Value};

use super::error::ViewBlockError;
use crate::Result;

/// The output document a view item holds: a DAG-CBOR map.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OutputDocument {
    entries: BTreeMap<String, Ipld>,
}

impl OutputDocument {
    pub(crate) fn from_entries(entries: BTreeMap<String, Ipld>) -> Self {
        Self { entries }
    }

    /// The map's entries.
    pub fn entries(&self) -> &BTreeMap<String, Ipld> {
        &self.entries
    }

    /// Maps a JSON object, one to one. Anything but an object is refused.
    pub fn from_json(json: &Value) -> Result<Self> {
        match json {
            Value::Object(object) => Ok(Self {
                entries: object_to_map(object),
            }),
            _ => Err(ViewBlockError::OutputNotObject.into()),
        }
    }

    /// Maps the document back to the JSON it was made from. Its keys come
    /// out in byte order.
    pub fn to_json(&self) -> Result<Value> {
        map_to_object(&self.entries).map(Value::Object)
    }
}

fn object_to_map(object: &Map<String, Value>) -> BTreeMap<String, Ipld> {
    object
        .iter()
        .map(|(key, value)| (key.clone(), to_ipld(value)))
        .collect()
}

fn to_ipld(value: &Value) -> Ipld {
    match value {
        Value::Null => Ipld::Null,
        Value::Bool(flag) => Ipld::Bool(*flag),
        Value::Number(number) => number_to_ipld(number),
        Value::String(string) => Ipld::String(string.clone()),
        Value::Array(items) => Ipld::List(items.iter().map(to_ipld).collect()),
        Value::Object(object) => Ipld::Map(object_to_map(object)),
    }
}

fn number_to_ipld(number: &Number) -> Ipld {
    if let Some(unsigned) = number.as_u64() {
        Ipld::Integer(i128::from(unsigned))
    } else if let Some(signed) = number.as_i64() {
        Ipld::Integer(i128::from(signed))
    } else {
        // serde_json holds no NaN or infinity, so every other number is a finite f64.
        let float = number.as_f64().unwrap_or_default();
        Ipld::Float(if float == 0.0 { 0.0 } else { float })
    }
}

fn map_to_object(entries: &BTreeMap<String, Ipld>) -> Result<Map<String, Value>> {
    entries
        .iter()
        .map(|(key, value)| Ok((key.clone(), to_json(value)?)))
        .collect()
}

fn to_json(value: &Ipld) -> Result<Value> {
    Ok(match value {
        Ipld::Null => Value::Null,
        Ipld::Bool(flag) => Value::Bool(*flag),
        Ipld::Integer(int) => match u64::try_from(*int) {
            Ok(unsigned) => Value::Number(unsigned.into()),
            Err(_) => Value::Number(
                i64::try_from(*int)
                    .map_err(|_| ViewBlockError::IntegerOutOfRange(*int))?
                    .into(),
            ),
        },
        Ipld::Float(float) => {
            Value::Number(Number::from_f64(*float).ok_or(ViewBlockError::NonFiniteFloat(*float))?)
        }
        Ipld::String(string) => Value::String(string.clone()),
        Ipld::List(items) => Value::Array(items.iter().map(to_json).collect::<Result<_>>()?),
        Ipld::Map(entries) => Value::Object(map_to_object(entries)?),
        Ipld::Bytes(_) => return Err(ViewBlockError::OutputNotJson("a byte string").into()),
        Ipld::Link(_) => return Err(ViewBlockError::OutputNotJson("a CID link").into()),
    })
}
