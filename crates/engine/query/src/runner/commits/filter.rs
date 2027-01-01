use regolith::sync::Lazy;
use serde_json::{Map, Value as JsonValue};

use super::field_name::filter_for_commit;
use crate::document::DocumentMapping;
use crate::mapper::Filter;

/// The commit fields a filter is evaluated over.
const FIELDS: [&str; 6] = [
    "cid",
    "height",
    "fieldName",
    "docID",
    "delta",
    "collectionVersionId",
];

static MAPPING: Lazy<DocumentMapping> = Lazy::new(|| {
    let mut mapping = DocumentMapping::new();
    for (index, name) in FIELDS.into_iter().enumerate() {
        mapping.add(index, name);
    }
    mapping
});

/// Whether `filter` keeps the commit whose fields `value` reads, which is
/// called only for the fields `filter` names, and which `carries` the fields of
/// its Immutable block. Listed and nested commits are both decided here; a
/// filter that cannot be evaluated keeps the commit.
pub(super) fn commit_matches<V, C>(filter: &Filter, mut value: V, carries: C) -> bool
where
    V: FnMut(&str) -> Option<JsonValue>,
    C: Fn(&str) -> bool,
{
    let filter = filter_for_commit(filter, carries);
    let fields = FIELDS.map(|field| {
        names(filter.conditions(), field)
            .then(|| value(field))
            .flatten()
    });
    filter.matches(&fields, &MAPPING).unwrap_or(true)
}

/// Whether `conditions` compare `field`, under any logical operator.
fn names(conditions: &Map<String, JsonValue>, field: &str) -> bool {
    conditions
        .iter()
        .any(|(key, operand)| match (key.as_str(), operand) {
            ("_and" | "_or", JsonValue::Array(items)) => items
                .iter()
                .any(|item| item.as_object().is_some_and(|item| names(item, field))),
            ("_not", JsonValue::Object(inner)) => names(inner, field),
            _ => key == field,
        })
}
