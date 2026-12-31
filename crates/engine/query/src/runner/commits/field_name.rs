//! A `fieldName` filter over the commit of a document's Immutable block,
//! which also answers to the name of every field it carries.

use std::borrow::Cow;

use defra_core::block::IMMUTABLE_LINK_NAME;
use document::{CommitRow, NormalValue};
use serde_json::{Map, Value as JsonValue};

use crate::mapper::Filter;

/// `filter` as it applies to one commit: every `fieldName` operand naming a
/// field the commit `carries` stands for the commit's own `_immutable`. So
/// `_eq` and `_in` keep the commit for a carried name, and `_neq` and `_nin`
/// stay their exact complements under every logical operator. A commit that
/// carries nothing the filter names is checked against `filter` itself.
pub(super) fn filter_for_commit<F>(filter: &Filter, carries: F) -> Cow<'_, Filter>
where
    F: Fn(&str) -> bool,
{
    match rename_conditions(filter.conditions(), &carries) {
        Some(renamed) => Cow::Owned(Filter::from_conditions_with_max_depth(
            renamed,
            filter.max_depth(),
        )),
        None => Cow::Borrowed(filter),
    }
}

/// Whether the listed commit `row` carries the field `name`.
pub(super) fn row_carries(row: &CommitRow, name: &str) -> bool {
    matches!(row.get("fields"), Some(NormalValue::StringArray(fields)) if fields.iter().any(|field| field == name))
}

/// Whether the nested commit `item` carries the field `name`.
pub(super) fn item_carries(item: &JsonValue, name: &str) -> bool {
    item.get("fields")
        .and_then(JsonValue::as_array)
        .is_some_and(|fields| fields.iter().any(|field| field.as_str() == Some(name)))
}

/// `conditions` with the carried names replaced, or `None` when they name
/// none.
fn rename_conditions<F>(
    conditions: &Map<String, JsonValue>,
    carries: &F,
) -> Option<Map<String, JsonValue>>
where
    F: Fn(&str) -> bool,
{
    let mut renamed: Option<Map<String, JsonValue>> = None;
    for (key, value) in conditions {
        let value = match key.as_str() {
            "fieldName" => rename_operand(value, carries),
            "_and" | "_or" | "_not" => rename_logical(value, carries),
            _ => None,
        };
        if let Some(value) = value {
            renamed
                .get_or_insert_with(|| conditions.clone())
                .insert(key.clone(), value);
        }
    }
    renamed
}

/// The operand of a logical operator: one conditions object, or a list of
/// them.
fn rename_logical<F>(value: &JsonValue, carries: &F) -> Option<JsonValue>
where
    F: Fn(&str) -> bool,
{
    match value {
        JsonValue::Object(conditions) => {
            rename_conditions(conditions, carries).map(JsonValue::Object)
        }
        JsonValue::Array(items) => {
            rename_items(items, |item| rename_logical(item, carries)).map(JsonValue::Array)
        }
        _ => None,
    }
}

/// What a `fieldName` condition compares with: a name, a list of names, or
/// the operators holding either.
fn rename_operand<F>(value: &JsonValue, carries: &F) -> Option<JsonValue>
where
    F: Fn(&str) -> bool,
{
    match value {
        JsonValue::String(name) => {
            carries(name).then(|| JsonValue::String(IMMUTABLE_LINK_NAME.to_string()))
        }
        JsonValue::Array(names) => {
            rename_items(names, |name| rename_operand(name, carries)).map(JsonValue::Array)
        }
        JsonValue::Object(operators) => {
            let mut renamed: Option<Map<String, JsonValue>> = None;
            for (operator, operand) in operators {
                if let Some(operand) = rename_operand(operand, carries) {
                    renamed
                        .get_or_insert_with(|| operators.clone())
                        .insert(operator.clone(), operand);
                }
            }
            renamed.map(JsonValue::Object)
        }
        _ => None,
    }
}

fn rename_items<F>(items: &[JsonValue], rename: F) -> Option<Vec<JsonValue>>
where
    F: Fn(&JsonValue) -> Option<JsonValue>,
{
    let mut renamed: Option<Vec<JsonValue>> = None;
    for (index, item) in items.iter().enumerate() {
        if let Some(item) = rename(item) {
            renamed.get_or_insert_with(|| items.to_vec())[index] = item;
        }
    }
    renamed
}
