//! The fields a Single view reads: those its query selects and those its
//! filter compares. A member's leaf hashes their heads.

use std::collections::BTreeSet;

use query::mapper::FilterOp;
use serde_json::Value;

use crate::error::{Error, Result};

/// The fields of the source collection a Single view's stored select reads,
/// by name, in name order. System fields (`_docID`, `_version`) are left
/// out: they read no field's heads.
pub fn read_fields(select: &Value) -> Result<Vec<String>> {
    let mut fields = BTreeSet::new();
    let selected = select
        .get("Fields")
        .and_then(Value::as_array)
        .ok_or(Error::MissingSourceFields)?;
    for field in selected {
        if let Some(name) = field.get("Name").and_then(Value::as_str) {
            add_field(&mut fields, name);
        }
    }
    if let Some(conditions) = select
        .get("Filter")
        .and_then(|filter| filter.get("Conditions"))
        .and_then(Value::as_object)
    {
        filter_fields(&mut fields, conditions);
    }
    Ok(fields.into_iter().collect())
}

fn add_field(fields: &mut BTreeSet<String>, name: &str) {
    if !name.starts_with('_') {
        fields.insert(name.to_string());
    }
}

/// The fields `conditions` compare: each key that is not a logical
/// operator names one; a logical operator's operands hold more.
fn filter_fields(fields: &mut BTreeSet<String>, conditions: &serde_json::Map<String, Value>) {
    for (key, value) in conditions {
        match FilterOp::parse(key) {
            Some(op) if op.is_logical() => {
                let operands: &[Value] = match value {
                    Value::Array(items) => items,
                    other => std::slice::from_ref(other),
                };
                for operand in operands.iter().filter_map(Value::as_object) {
                    filter_fields(fields, operand);
                }
            }
            Some(_) => {}
            None => add_field(fields, key),
        }
    }
}
