//! A Rust `Select` as Go's `request.Select` JSON, the form a view definition
//! stores its query in (`defra.view.stored_query`).
//!
//! Go's `request.Select` uses PascalCase keys and `immutable.Option[T]`,
//! which serializes as `null` when empty or the bare value when present.
//! `schema::query_select_json_bytes` writes the keys in Go's field order.

use serde_json::{Map, Value};

use crate::mapper::{
    Aggregate, AggregateTarget, Filter, GroupBy, Limit, OrderBy, OrderDirection, Requestable,
    Select,
};

/// Convert a Rust `Select` into a Go-compatible `request.Select` JSON object,
/// every clause of every nested selection and aggregate target included.
pub fn select_to_go_json(select: &Select) -> Value {
    let fields: Vec<Value> = select.fields.iter().map(requestable_json).collect();

    let mut m = Map::new();
    m.insert("Name".into(), Value::String(select.collection_name.clone()));
    m.insert("Alias".into(), optional_string(select.field.alias.as_ref()));
    m.insert("Fields".into(), Value::Array(fields));
    m.insert("Limit".into(), limit_json(select.limit.as_ref()));
    m.insert("Offset".into(), offset_json(select.limit.as_ref()));
    m.insert("OrderBy".into(), order_json(select.order_by.as_ref()));
    m.insert("Filter".into(), filter_json(select.filter.as_ref()));
    m.insert("DocIDs".into(), strings_json(select.doc_ids.as_deref()));
    m.insert("CIDs".into(), strings_json(select.cid.as_deref()));
    m.insert("GroupBy".into(), group_json(select.group_by.as_ref()));
    m.insert("ShowDeleted".into(), Value::Bool(select.show_deleted));
    m.insert("IsEncrypted".into(), Value::Bool(select.is_encrypted));
    Value::Object(m)
}

fn requestable_json(requestable: &Requestable) -> Value {
    match requestable {
        Requestable::Field(field) => {
            let mut m = Map::new();
            m.insert("Name".into(), Value::String(field.name.clone()));
            m.insert("Alias".into(), optional_string(field.alias.as_ref()));
            Value::Object(m)
        }
        Requestable::Select(sub) => select_to_go_json(sub),
        Requestable::Similarity(_) | Requestable::FullTextSearch(_) => Value::Null,
        Requestable::Aggregate(aggregate) => aggregate_json(aggregate),
    }
}

fn aggregate_json(aggregate: &Aggregate) -> Value {
    let mut m = Map::new();
    m.insert(
        "Name".into(),
        Value::String(aggregate.aggregate_type.as_str().to_string()),
    );
    m.insert("Alias".into(), optional_string(aggregate.alias.as_ref()));
    let targets = aggregate.targets.iter().map(target_json).collect();
    m.insert("Targets".into(), Value::Array(targets));
    Value::Object(m)
}

/// Go parses a target written as an object (`COUNT(books: {})`), the only
/// form an aggregate takes, with `ChildName` set, empty when no `field` is
/// given.
fn target_json(target: &AggregateTarget) -> Value {
    let mut m = Map::new();
    m.insert("Limit".into(), limit_json(target.limit.as_ref()));
    m.insert("Offset".into(), offset_json(target.limit.as_ref()));
    m.insert("OrderBy".into(), order_json(target.order.as_ref()));
    m.insert("Filter".into(), filter_json(target.filter.as_ref()));
    m.insert("GroupBy".into(), group_json(target.group_by.as_ref()));
    m.insert("HostName".into(), Value::String(target.host_name.clone()));
    m.insert(
        "ChildName".into(),
        Value::String(target.field_name.clone().unwrap_or_default()),
    );
    Value::Object(m)
}

fn optional_string(value: Option<&String>) -> Value {
    value.map_or(Value::Null, |value| Value::String(value.clone()))
}

fn strings_json(values: Option<&[String]>) -> Value {
    values.map_or(Value::Null, |values| {
        Value::Array(values.iter().cloned().map(Value::String).collect())
    })
}

fn limit_json(limit: Option<&Limit>) -> Value {
    limit
        .and_then(|limit| limit.limit)
        .map_or(Value::Null, |limit| Value::Number(limit.into()))
}

/// The parser keeps no difference between `offset: 0` and no offset.
fn offset_json(limit: Option<&Limit>) -> Value {
    limit
        .map(|limit| limit.offset)
        .filter(|offset| *offset > 0)
        .map_or(Value::Null, |offset| Value::Number(offset.into()))
}

/// Go's `OrderBy`: each condition's field path, then its direction. An inline
/// array's order (`order: ASC`) names no field, which Go writes as `null`.
fn order_json(order: Option<&OrderBy>) -> Value {
    let Some(order) = order else {
        return Value::Null;
    };
    let conditions = order
        .conditions
        .iter()
        .map(|condition| {
            let unnamed = condition.fields.iter().all(String::is_empty);
            let fields = if unnamed {
                Value::Null
            } else {
                Value::Array(
                    condition
                        .fields
                        .iter()
                        .cloned()
                        .map(Value::String)
                        .collect(),
                )
            };
            let direction = match condition.direction {
                OrderDirection::Asc => "ASC",
                OrderDirection::Desc => "DESC",
            };
            let mut m = Map::new();
            m.insert("Fields".into(), fields);
            m.insert("Direction".into(), Value::String(direction.into()));
            Value::Object(m)
        })
        .collect();
    let mut m = Map::new();
    m.insert("Conditions".into(), Value::Array(conditions));
    Value::Object(m)
}

fn filter_json(filter: Option<&Filter>) -> Value {
    let Some(filter) = filter else {
        return Value::Null;
    };
    let mut m = Map::new();
    m.insert(
        "Conditions".into(),
        Value::Object(filter.conditions().clone()),
    );
    Value::Object(m)
}

fn group_json(group: Option<&GroupBy>) -> Value {
    let Some(group) = group else {
        return Value::Null;
    };
    let mut m = Map::new();
    m.insert(
        "Fields".into(),
        Value::Array(group.fields.iter().cloned().map(Value::String).collect()),
    );
    Value::Object(m)
}
