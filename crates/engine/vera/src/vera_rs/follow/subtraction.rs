//! Whether a policy lets a relationship take access away.
//!
//! An added relationship only gives access unless an expression the policy
//! evaluates subtracts a relation (`a - b`): then adding to `b` takes access
//! away. acp evaluates several kinds of expression on a processed policy,
//! and any may subtract: each permission's effective expression, each
//! resource's create rule (`collection.create`, checked on every gated
//! create), and each relation's management rule. The policy record stores
//! every one of them as text under its resources, so the record is read as
//! stored and every text there is looked at, apart from the free-text docs.
//! An expression kind a later acp adds is looked at too; a text that is not
//! an expression holds no ` - ` but in a doc, so it never hides one.

/// Whether an expression of the policy whose record is `record` (the JSON
/// Vera stores) subtracts a relation. `true` when the record cannot be read.
pub(crate) fn record_subtracts(record: &[u8]) -> bool {
    let Ok(record) = serde_json::from_slice::<serde_json::Value>(record) else {
        return true;
    };
    match &record["policy"]["resources"] {
        serde_json::Value::Array(resources) => resources.iter().any(subtracting),
        _ => true,
    }
}

/// Whether a text in `value`, other than a doc, subtracts. acp prints a
/// subtraction as `left - right`, with a space on each side, and a relation
/// followed to another object as `tupleset->computed`, with none; names
/// hold no `-`.
fn subtracting(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::String(text) => text.contains(" - "),
        serde_json::Value::Array(items) => items.iter().any(subtracting),
        serde_json::Value::Object(fields) => fields
            .iter()
            .any(|(key, value)| key != "doc" && subtracting(value)),
        serde_json::Value::Null | serde_json::Value::Bool(_) | serde_json::Value::Number(_) => {
            false
        }
    }
}

#[cfg(test)]
#[path = "subtraction_tests.rs"]
mod tests;
