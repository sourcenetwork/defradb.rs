//! Whether a policy lets a relationship take access away.
//!
//! An added relationship only gives access unless an expression the policy
//! evaluates subtracts a relation (`a - b`): then adding to `b` takes access
//! away. A stored policy holds expressions in two places: each permission's
//! authored and effective expression, and each resource's create rule
//! (`collection.create`, checked on every gated create). Only those are
//! read, so a declared name holding ` - ` is no subtraction. A resource,
//! permission or create-rule key the walk does not know counts as
//! subtracting, and so does a policy stored in a format other than the one
//! this walk reads, so an expression kind a later acp adds errs toward
//! keeping a grant owed.

use serde_json::{Map, Value};

/// The stored policy format the walk reads (acp's `format`).
const POLICY_FORMAT: u64 = 2;

/// The keys of a stored resource that hold no expression.
const RESOURCE_PLAIN: [&str; 5] = ["name", "doc", "owner", "relations", "management"];
/// The keys of a stored permission that hold no expression.
const PERMISSION_PLAIN: [&str; 2] = ["name", "doc"];
/// The keys of a stored permission that hold an expression.
const PERMISSION_EXPRESSIONS: [&str; 2] = ["expression", "effective"];

/// Whether an expression of the policy whose record is `record` (the JSON
/// Vera stores) subtracts a relation. `true` when the record cannot be read
/// or is in another format.
pub(crate) fn record_subtracts(record: &[u8]) -> bool {
    let Ok(record) = serde_json::from_slice::<Value>(record) else {
        return true;
    };
    if record["policy"]["format"].as_u64() != Some(POLICY_FORMAT) {
        return true;
    }
    match &record["policy"]["resources"] {
        Value::Array(resources) => resources.iter().any(resource_subtracts),
        _ => true,
    }
}

fn resource_subtracts(resource: &Value) -> bool {
    let Value::Object(fields) = resource else {
        return true;
    };
    fields.iter().any(|(key, value)| match key.as_str() {
        "permissions" => match value {
            Value::Array(permissions) => permissions.iter().any(permission_subtracts),
            _ => true,
        },
        "collection" => match value {
            Value::Object(collection) => expressions_subtract(collection, &["create"], &[]),
            _ => true,
        },
        other => !RESOURCE_PLAIN.contains(&other),
    })
}

fn permission_subtracts(permission: &Value) -> bool {
    match permission {
        Value::Object(fields) => {
            expressions_subtract(fields, &PERMISSION_EXPRESSIONS, &PERMISSION_PLAIN)
        }
        _ => true,
    }
}

/// Whether an expression under one of `expressions` in `fields` subtracts,
/// or a key there is neither an expression nor one of `plain`.
fn expressions_subtract(fields: &Map<String, Value>, expressions: &[&str], plain: &[&str]) -> bool {
    fields.iter().any(|(key, value)| {
        if expressions.contains(&key.as_str()) {
            expression_subtracts(value)
        } else {
            !plain.contains(&key.as_str())
        }
    })
}

/// Whether a stored expression subtracts. acp prints a subtraction as
/// `left - right`, with a space on each side, and a relation followed to
/// another object as `tupleset->computed`, with none; the names an
/// expression uses hold no `-`. An absent authored expression is `null`.
fn expression_subtracts(value: &Value) -> bool {
    match value {
        Value::String(text) => text.contains(" - "),
        Value::Null => false,
        _ => true,
    }
}

#[cfg(test)]
#[path = "subtraction_tests.rs"]
mod tests;
