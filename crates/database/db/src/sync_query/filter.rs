//! The filters a sync query takes: the collection's own scalar fields, the
//! comparison operators, and `_and`, `_or` and `_not`.

use rapidhash::{HashSetExt, RapidHashSet};
use schema::CollectionVersion;
use serde_json::{Map, Value};

use super::error::{Error, Result};

/// The operators a field takes.
const FIELD_OPERATORS: [&str; 8] = ["_eq", "_ne", "_gt", "_gte", "_lt", "_lte", "_in", "_nin"];

/// The operators that order values, which compare numbers and strings only.
const ORDERING_OPERATORS: [&str; 4] = ["_gt", "_gte", "_lt", "_lte"];

/// Refuses `filter` unless every part of it is a supported shape on `version`.
pub(crate) fn validate(filter: &Value, version: &CollectionVersion) -> Result<()> {
    object(filter, version, 0).map_err(Error::InvalidFilter)
}

/// The first field `filter` names, in name order, that `version` lacks or
/// holds with a kind the filter's values do not fit.
pub(crate) fn unfit_field(filter: &Value, version: &CollectionVersion) -> Option<String> {
    let mut named: Vec<String> = fields(filter).into_iter().collect();
    named.sort_unstable();
    named
        .into_iter()
        .find(|name| !fits_field(filter, name, version))
}

/// Whether every condition `filter` puts on `name` fits `version`.
fn fits_field(filter: &Value, name: &str, version: &CollectionVersion) -> bool {
    let Value::Object(map) = filter else {
        return true;
    };
    map.iter().all(|(key, value)| match key.as_str() {
        "_and" | "_or" => value
            .as_array()
            .into_iter()
            .flatten()
            .all(|item| fits_field(item, name, version)),
        "_not" => fits_field(value, name, version),
        field_name if field_name == name => field(name, value, version).is_ok(),
        _ => true,
    })
}

/// Every field `filter` names.
pub(crate) fn fields(filter: &Value) -> RapidHashSet<String> {
    let mut named = RapidHashSet::new();
    collect(filter, &mut named);
    named
}

/// `filter` as the condition map the query engine matches documents with.
pub(crate) fn conditions(filter: &Value) -> Map<String, Value> {
    match filter {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    }
}

fn collect(filter: &Value, named: &mut RapidHashSet<String>) {
    let Value::Object(map) = filter else {
        return;
    };
    for (key, value) in map {
        match key.as_str() {
            "_and" | "_or" => {
                for item in value.as_array().into_iter().flatten() {
                    collect(item, named);
                }
            }
            "_not" => collect(value, named),
            field => {
                named.insert(field.to_string());
            }
        }
    }
}

fn object(
    filter: &Value,
    version: &CollectionVersion,
    depth: usize,
) -> std::result::Result<(), String> {
    // The engine reads a field's operators one level below the field, and
    // refuses a filter whose operators sit deeper than its limit.
    if depth + 1 > query::DEFAULT_MAX_FILTER_DEPTH {
        return Err(format!(
            "the filter nests deeper than {} levels",
            query::DEFAULT_MAX_FILTER_DEPTH - 1
        ));
    }
    let Value::Object(map) = filter else {
        return Err("the filter must be an object".to_string());
    };
    for (key, value) in map {
        match key.as_str() {
            "_and" | "_or" => {
                let Value::Array(items) = value else {
                    return Err(format!("{key} takes an array"));
                };
                for item in items {
                    object(item, version, depth + 1)?;
                }
            }
            "_not" => object(value, version, depth + 1)?,
            name => field(name, value, version)?,
        }
    }
    Ok(())
}

fn field(
    name: &str,
    value: &Value,
    version: &CollectionVersion,
) -> std::result::Result<(), String> {
    let description = version
        .field_by_name(name)
        .ok_or_else(|| format!("unknown field {name}"))?;
    let kind = &description.kind;
    if !kind.is_scalar() {
        return Err(format!("field {name} is not a scalar"));
    }
    let Value::Object(operators) = value else {
        return Err(format!("field {name} takes an object of operators"));
    };
    for (op, operand) in operators {
        if !FIELD_OPERATORS.contains(&op.as_str()) {
            return Err(format!("unsupported operator {op} on field {name}"));
        }
        let fits = |item: &Value| item.is_null() || kind.accepts_filter_value(item);
        let fit = match (op.as_str(), operand) {
            ("_in" | "_nin", Value::Array(items)) => items.iter().all(fits),
            ("_in" | "_nin", _) => return Err(format!("{op} takes an array")),
            (_, operand) => fits(operand),
        };
        if !fit {
            return Err(format!(
                "the value of {op} on field {name} does not fit its kind"
            ));
        }
        // The engine orders a number against anything and a string against a
        // string; a JSON field can hold a number a string would fail on.
        let orders = operand.is_null()
            || operand.is_number()
            || (operand.is_string()
                && kind.as_scalar().map(schema::ScalarKind::base_kind)
                    != Some(schema::ScalarKind::NillableJson));
        if ORDERING_OPERATORS.contains(&op.as_str()) && !orders {
            return Err(format!("{op} on field {name} takes a number or a string"));
        }
    }
    Ok(())
}
