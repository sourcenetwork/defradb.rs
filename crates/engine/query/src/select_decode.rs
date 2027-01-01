//! Go's `request.Select` JSON, as a view definition stores its query, read
//! back as a Rust `Select`: the inverse of `select_to_go_json`
//! (`defra.view.stored_query`). Every clause of every nested selection and
//! aggregate target is read, from a definition this node wrote or one a Go
//! node or a peer sent.

use serde_json::Value;

use crate::error::{QueryError, Result};
use crate::mapper::{
    Aggregate, AggregateTarget, AggregateType, Field, Filter, GroupBy, Limit, OrderBy,
    OrderCondition, OrderDirection, Requestable, Select,
};

/// The `Select` a stored select JSON describes. A nested selection's `Name`
/// is the relation field it selects.
pub(crate) fn select_from_go_json(json: &Value) -> Result<Select> {
    let name = name_of(json);
    let mut select = Select::new(name).with_field_name(name);
    select.field.alias = string_of(json.get("Alias"));
    for field in fields_of(json) {
        if let Some(requestable) = requestable_from_json(field)? {
            select.fields.push(requestable);
        }
    }
    select.filter = filter_from_json(json.get("Filter"));
    select.limit = limit_from_json(json);
    select.order_by = order_from_json(json.get("OrderBy"))?;
    select.group_by = group_from_json(json.get("GroupBy"));
    select.doc_ids = strings_of(json.get("DocIDs"));
    select.cid = strings_of(json.get("CIDs"));
    select.show_deleted = json
        .get("ShowDeleted")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    select.is_encrypted = json
        .get("IsEncrypted")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(select)
}

/// The fields a selection holds, empty when it holds none.
pub(crate) fn fields_of(json: &Value) -> &[Value] {
    json.get("Fields")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// A selection's `Name`, empty when it has none.
pub(crate) fn name_of(json: &Value) -> &str {
    json.get("Name").and_then(Value::as_str).unwrap_or_default()
}

/// Whether a stored field is read back at all.
pub(crate) fn is_read(json: &Value) -> bool {
    json.is_object() && json.get("Vector").is_none()
}

/// One stored field: a nested selection holds `Fields`, an aggregate
/// `Targets`, and a field neither. A similarity or a full-text search, which
/// a view query cannot hold, is skipped.
fn requestable_from_json(json: &Value) -> Result<Option<Requestable>> {
    if !is_read(json) {
        return Ok(None);
    }
    if json.get("Fields").is_some() {
        return Ok(Some(Requestable::Select(Box::new(select_from_go_json(
            json,
        )?))));
    }
    if json.get("Targets").is_some() {
        return Ok(Some(Requestable::Aggregate(aggregate_from_json(json)?)));
    }
    let mut field = Field::new(name_of(json));
    field.alias = string_of(json.get("Alias"));
    Ok(Some(Requestable::Field(field)))
}

pub(crate) fn aggregate_from_json(json: &Value) -> Result<Aggregate> {
    let name = name_of(json);
    let aggregate_type = AggregateType::parse(name).ok_or_else(|| {
        QueryError::execution(format!("view query names an unknown aggregate {name}"))
    })?;
    let targets = json
        .get("Targets")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(target_from_json)
        .collect::<Result<_>>()?;
    Ok(Aggregate {
        aggregate_type,
        targets,
        filter: None,
        alias: string_of(json.get("Alias")),
    })
}

/// An aggregate target. Go writes `ChildName` empty for a target with no
/// `field`, which is a target with no child field.
fn target_from_json(json: &Value) -> Result<AggregateTarget> {
    let mut target = AggregateTarget::new(
        json.get("HostName")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    );
    target.field_name = string_of(json.get("ChildName")).filter(|child| !child.is_empty());
    target.filter = filter_from_json(json.get("Filter"));
    target.limit = limit_from_json(json);
    target.order = order_from_json(json.get("OrderBy"))?;
    target.group_by = group_from_json(json.get("GroupBy"));
    Ok(target)
}

fn string_of(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::to_string)
}

fn strings_of(value: Option<&Value>) -> Option<Vec<String>> {
    value.and_then(Value::as_array).map(|values| {
        values
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect()
    })
}

fn filter_from_json(value: Option<&Value>) -> Option<Filter> {
    let conditions = value?.get("Conditions")?.as_object()?;
    Some(Filter::from_conditions(conditions.clone()))
}

fn limit_from_json(json: &Value) -> Option<Limit> {
    let limit = json.get("Limit").and_then(Value::as_u64);
    let offset = json.get("Offset").and_then(Value::as_u64).unwrap_or(0);
    (limit.is_some() || offset > 0).then(|| Limit::new(limit, offset))
}

/// An order condition with no `Fields` is an inline array's own order.
fn order_from_json(value: Option<&Value>) -> Result<Option<OrderBy>> {
    let Some(conditions) = value
        .and_then(|order| order.get("Conditions"))
        .and_then(Value::as_array)
    else {
        return Ok(None);
    };
    let mut order = OrderBy::new();
    for condition in conditions {
        let written = condition
            .get("Direction")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let direction = OrderDirection::parse(written).ok_or_else(|| {
            QueryError::execution(format!(
                "view query has an order direction {written:?}, expected ASC or DESC"
            ))
        })?;
        let fields = strings_of(condition.get("Fields"))
            .filter(|fields| !fields.is_empty())
            .unwrap_or_else(|| vec![String::new()]);
        order = order.with_condition(OrderCondition::with_path(fields, direction));
    }
    Ok(Some(order))
}

fn group_from_json(value: Option<&Value>) -> Option<GroupBy> {
    strings_of(value?.get("Fields")).map(GroupBy::new)
}

#[cfg(test)]
#[path = "select_decode_tests.rs"]
mod tests;
