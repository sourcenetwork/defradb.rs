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
use crate::json_crdt::value_depth;
use crate::Result;

/// The most containers (objects and arrays) an output document may hold one
/// inside the other, the document's own map included.
///
/// 126 is the deepest output every node can read back, whatever it holds.
/// `serde_ipld_dagcbor` decodes with a budget of 256 steps (`cbor4ii`'s
/// recursion limit, which it gives no way to raise) and spends:
///
/// - 2 steps on the view item's own map;
/// - 2 steps on each container of the output, one to see what the value is
///   and one to enter it: 252 for 126 of them;
/// - 1 step on the value inside the innermost container.
///
/// That is 255 of 256; a 127th container makes it 257. Writing has no such
/// limit, so without this one a node could store and send a view item that no
/// node, backup or standard DAG-CBOR tool could decode.
///
/// The limit decides which blocks are valid, so every node must use the same
/// one: a node that raised it would write blocks its peers refuse. The
/// arithmetic is proved in `proofs/lean/ViewOutputDepth.lean`.
pub const MAX_OUTPUT_DEPTH: usize = 126;

/// The most values an output document a peer sends may hold
/// (`defra.view.sync.admission.item_values`): the document itself, each object
/// and array in it at any depth, and each value in those.
///
/// A null is one byte in an item and about a hundred once a query reads it, so
/// without a limit an item of 16 MiB could cost over a gigabyte. This one
/// refuses no list of floats an item of 16 MiB can carry, each being 9 bytes
/// (`proofs/lean/ViewItemCheck.lean`). It decides which blocks are valid, so
/// every node must use the same one.
pub const MAX_OUTPUT_VALUES: usize = 2_000_000;

/// Refuses an output document nested deeper than [`MAX_OUTPUT_DEPTH`]. It
/// walks `output` without recursion, so any depth is safe to check.
pub fn check_output_depth(output: &Value) -> Result<()> {
    check_depth(value_depth(output))
}

pub(crate) fn check_depth(depth: usize) -> Result<()> {
    if depth > MAX_OUTPUT_DEPTH {
        return Err(ViewBlockError::OutputTooDeep {
            depth,
            limit: MAX_OUTPUT_DEPTH,
        }
        .into());
    }
    Ok(())
}

/// The output document a view item holds: a DAG-CBOR map.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OutputDocument {
    entries: BTreeMap<String, Ipld>,
}

impl OutputDocument {
    /// Takes a decoded map, unless it nests deeper than [`MAX_OUTPUT_DEPTH`]
    /// or holds what JSON cannot carry, which no writer writes.
    pub(crate) fn from_entries(entries: BTreeMap<String, Ipld>) -> Result<Self> {
        check_depth(1 + deepest(entries.values()))?;
        entries.values().try_for_each(check_json)?;
        Ok(Self { entries })
    }

    /// The map's entries.
    pub fn entries(&self) -> &BTreeMap<String, Ipld> {
        &self.entries
    }

    /// Maps a JSON object, one to one. Anything but an object is refused, and
    /// so is one nested deeper than [`MAX_OUTPUT_DEPTH`].
    pub fn from_json(json: &Value) -> Result<Self> {
        check_output_depth(json)?;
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

/// The depth of the deepest of `values`. The decoder has bounded it already,
/// so recursion is safe.
fn deepest<'values, V>(values: V) -> usize
where
    V: Iterator<Item = &'values Ipld>,
{
    values
        .map(|value| match value {
            Ipld::List(items) => 1 + deepest(items.iter()),
            Ipld::Map(entries) => 1 + deepest(entries.values()),
            _ => 0,
        })
        .max()
        .unwrap_or(0)
}

/// Refuses a byte string and a link, at any depth: JSON has neither. The
/// decoder has bounded the depth, so recursion is safe.
fn check_json(value: &Ipld) -> Result<()> {
    match value {
        Ipld::Bytes(_) => Err(ViewBlockError::OutputNotJson("a byte string").into()),
        Ipld::Link(_) => Err(ViewBlockError::OutputNotJson("a CID link").into()),
        Ipld::List(items) => items.iter().try_for_each(check_json),
        Ipld::Map(entries) => entries.values().try_for_each(check_json),
        _ => Ok(()),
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
