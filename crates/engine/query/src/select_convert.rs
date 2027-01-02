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
        Requestable::Blob(blob) => {
            let mut m = Map::new();
            m.insert("Name".into(), Value::String(blob.field.name.clone()));
            m.insert("Alias".into(), optional_string(blob.field.alias.as_ref()));
            m.insert("Fields".into(), Value::Array(blob_members(blob)));
            Value::Object(m)
        }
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

/// A Blob's members and their arguments, as a stored source query keeps them.
fn blob_members(blob: &crate::mapper::BlobSelection) -> Vec<serde_json::Value> {
    let mut members = Vec::new();
    let member = |name: &str| {
        let mut m = serde_json::Map::new();
        m.insert("Name".into(), serde_json::Value::String(name.to_string()));
        m.insert("Alias".into(), serde_json::Value::Null);
        m
    };
    if blob.hash {
        members.push(serde_json::Value::Object(member("hash")));
    }
    if blob.size {
        members.push(serde_json::Value::Object(member("size")));
    }
    if blob.local {
        members.push(serde_json::Value::Object(member("local")));
    }
    if blob.bytes || blob.slice.is_some() {
        let mut bytes = member("bytes");
        if let Some(slice) = blob.slice {
            let mut arguments = serde_json::Map::new();
            arguments.insert(
                "offset".into(),
                serde_json::Value::Number(slice.offset.into()),
            );
            arguments.insert(
                "length".into(),
                slice
                    .length
                    .map(|length| serde_json::Value::Number(length.into()))
                    .unwrap_or(serde_json::Value::Null),
            );
            bytes.insert("Arguments".into(), serde_json::Value::Object(arguments));
        }
        members.push(serde_json::Value::Object(bytes));
    }
    members
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stored(query: &str) -> serde_json::Value {
        let select = crate::query_parse::parse_query_with_limits(
            query,
            None,
            crate::limits::QueryLimits::default(),
        )
        .unwrap()
        .remove(0);
        select_to_go_json(&select)
    }

    #[test]
    fn a_stored_blob_keeps_the_members_its_query_names() {
        let stored = stored("query { Recording { audio { hash size bytes } } }");

        assert_eq!(
            stored["Fields"][0]["Fields"],
            serde_json::json!([
                { "Name": "hash", "Alias": null },
                { "Name": "size", "Alias": null },
                { "Name": "bytes", "Alias": null },
            ])
        );
    }

    #[test]
    fn a_stored_blob_slice_keeps_its_arguments() {
        let stored = stored("query { Recording { audio { bytes(offset: 1, length: 2) } } }");

        assert_eq!(
            stored["Fields"][0]["Fields"][0]["Arguments"],
            serde_json::json!({ "offset": 1, "length": 2 })
        );
    }

    #[test]
    fn a_stored_open_ended_slice_keeps_a_null_length() {
        let stored = stored("query { Recording { audio { bytes(offset: 1) } } }");

        assert_eq!(
            stored["Fields"][0]["Fields"][0]["Arguments"],
            serde_json::json!({ "offset": 1, "length": null })
        );
    }

    /// Every view source query the parser makes holds names only where the
    /// conversion writes one, and no more.
    mod view_source_names {
        use serde_json::Value;

        use crate::{parse_query_with_limits, QueryLimits};

        use super::*;

        const BAD: &str = "a } b { c";

        const VIEW_QUERIES: &[&str] = &[
            "Users { name }",
            "Users { n: name age }",
            "Users(order: {name: ASC}) { name }",
            "Users(groupBy: [age]) { age }",
            "Users(groupBy: [age], limit: 2, offset: 1) { age }",
            "Users { name books { title } }",
            "Users { name b: books(order: {rating: DESC}) { t: title } }",
            "Users { name total: COUNT(books: {}) }",
            "Users { name COUNT(books: {filter: {rating: {_gt: 1}}, limit: 2, offset: 1}) }",
            "Users { SUM(field: age) }",
            "Users { AVG(field: age) }",
            "Users { MIN(field: age) }",
            "Users { MAX(field: age) }",
            "Users { COUNT(field: age) }",
            "Users { name SUM(books: {field: rating}) }",
            "Users { AVG(books: {field: rating, order: ASC}) }",
            "Users { MIN(books: {field: rating, order: {rating: DESC}}) }",
            "Users { MAX(books: {field: rating, order: DESC, limit: 1, groupBy: [rating]}) }",
            "Users { s: SUM(books: {field: rating}) c: COUNT(books: {}) }",
            "Users { top: AVG(field: age) books { COUNT(field: title) } }",
        ];

        fn converted(query: &str) -> Value {
            let wrapped = format!("query {{ {query} }}");
            let select = parse_query_with_limits(&wrapped, None, QueryLimits::default())
                .unwrap_or_else(|error| panic!("{query}: {error}"))
                .remove(0);
            select_to_go_json(&select)
        }

        /// The positions of `value` that hold a name, as paths a mutation can
        /// reach: the keys the conversion writes names under, and the fields
        /// of an order condition or a group.
        fn name_positions(value: &Value, path: &mut Vec<String>, found: &mut Vec<Vec<String>>) {
            match value {
                Value::Object(object) => {
                    for (key, child) in object {
                        path.push(key.clone());
                        let name_key = matches!(
                            key.as_str(),
                            "Name" | "Alias" | "HostName" | "ChildName" | "Target"
                        );
                        if name_key && child.as_str().is_some_and(|name| !name.is_empty()) {
                            found.push(path.clone());
                        }
                        if let (true, Value::Array(fields)) = (key == "Fields", child) {
                            for (index, field) in fields.iter().enumerate() {
                                if field.as_str().is_some_and(|name| !name.is_empty()) {
                                    let mut at = path.clone();
                                    at.push(index.to_string());
                                    found.push(at);
                                }
                            }
                        }
                        name_positions(child, path, found);
                        path.pop();
                    }
                }
                Value::Array(items) => {
                    for (index, item) in items.iter().enumerate() {
                        path.push(index.to_string());
                        name_positions(item, path, found);
                        path.pop();
                    }
                }
                _ => {}
            }
        }

        fn replaced(value: &mut Value, path: &[String]) {
            let mut at = value;
            for step in path {
                at = match at {
                    Value::Object(object) => object.get_mut(step).expect("a key"),
                    Value::Array(items) => items
                        .get_mut(step.parse::<usize>().expect("an index"))
                        .expect("an item"),
                    _ => panic!("no step {step}"),
                };
            }
            *at = Value::String(BAD.to_string());
        }

        #[test]
        fn a_view_query_the_parser_makes_is_not_refused() {
            for query in VIEW_QUERIES {
                assert_eq!(
                    schema::query_select_refusal(&converted(query)),
                    None,
                    "{query}"
                );
            }
        }

        #[test]
        fn a_bad_name_in_any_position_of_a_view_query_is_refused() {
            let mut positions = 0;
            for query in VIEW_QUERIES {
                let value = converted(query);
                let mut found = Vec::new();
                name_positions(&value, &mut Vec::new(), &mut found);
                for path in found {
                    let mut hostile = value.clone();
                    replaced(&mut hostile, &path);
                    assert_eq!(
                        schema::query_select_refusal(&hostile),
                        Some(schema::name_refusal(BAD)),
                        "{query}: {path:?}"
                    );
                    positions += 1;
                }
            }
            assert!(positions >= 80, "{positions} positions were tried");
        }
    }
}
