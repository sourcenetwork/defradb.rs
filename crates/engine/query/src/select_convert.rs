use serde_json::Value;

use crate::mapper::{
    AggregateTarget, Filter, GroupBy, Limit, OrderBy, OrderDirection, Requestable, Select,
};

/// Convert a Rust `Select` into a Go-compatible `request.Select` JSON object.
///
/// Go's `request.Select` uses PascalCase keys and `immutable.Option[T]` which
/// serializes as `null` when empty or the bare value when present.
pub fn select_to_go_json(select: &Select) -> Value {
    let fields: Vec<Value> = select
        .fields
        .iter()
        .map(|f| match f {
            Requestable::Field(field) => {
                let mut m = serde_json::Map::new();
                m.insert("Name".into(), Value::String(field.name.clone()));
                m.insert(
                    "Alias".into(),
                    field
                        .alias
                        .as_ref()
                        .map(|a| Value::String(a.clone()))
                        .unwrap_or(Value::Null),
                );
                Value::Object(m)
            }
            Requestable::Select(sub) => select_to_go_json(sub),
            Requestable::Similarity(_) => Value::Null,
            Requestable::Blob(blob) => {
                let mut m = serde_json::Map::new();
                m.insert("Name".into(), Value::String(blob.field.name.clone()));
                m.insert(
                    "Alias".into(),
                    blob.field
                        .alias
                        .as_ref()
                        .map(|a| Value::String(a.clone()))
                        .unwrap_or(Value::Null),
                );
                m.insert("Fields".into(), Value::Array(blob_members(blob)));
                Value::Object(m)
            }
            Requestable::FullTextSearch(_) => Value::Null,
            Requestable::Aggregate(agg) => {
                let mut m = serde_json::Map::new();
                m.insert(
                    "Name".into(),
                    Value::String(agg.aggregate_type.as_str().to_string()),
                );
                m.insert(
                    "Alias".into(),
                    agg.alias
                        .as_ref()
                        .map(|a| Value::String(a.clone()))
                        .unwrap_or(Value::Null),
                );
                let targets: Vec<Value> = agg
                    .targets
                    .iter()
                    .map(aggregate_target_to_go_json)
                    .collect();
                m.insert("Targets".into(), Value::Array(targets));
                Value::Object(m)
            }
        })
        .collect();

    let mut m = serde_json::Map::new();
    m.insert("Name".into(), Value::String(select.collection_name.clone()));
    m.insert(
        "Alias".into(),
        select
            .field
            .alias
            .as_ref()
            .map(|a| Value::String(a.clone()))
            .unwrap_or(Value::Null),
    );
    m.insert("Fields".into(), Value::Array(fields));
    let (limit, offset) = limit_to_go_json(select.limit.as_ref());
    m.insert("Limit".into(), limit);
    m.insert("Offset".into(), offset);
    m.insert(
        "OrderBy".into(),
        order_by_to_go_json(select.order_by.as_ref()),
    );
    m.insert("Filter".into(), filter_to_go_json(select.filter.as_ref()));
    m.insert(
        "DocIDs".into(),
        string_list_to_go_json(select.doc_ids.as_deref()),
    );
    m.insert("CIDs".into(), string_list_to_go_json(select.cid.as_deref()));
    m.insert(
        "GroupBy".into(),
        group_by_to_go_json(select.group_by.as_ref()),
    );
    m.insert("ShowDeleted".into(), Value::Bool(select.show_deleted));
    m.insert("IsEncrypted".into(), Value::Bool(select.is_encrypted));

    Value::Object(m)
}

fn aggregate_target_to_go_json(target: &AggregateTarget) -> Value {
    let mut m = serde_json::Map::new();
    let (limit, offset) = limit_to_go_json(target.limit.as_ref());
    m.insert("Limit".into(), limit);
    m.insert("Offset".into(), offset);
    m.insert("OrderBy".into(), order_by_to_go_json(target.order.as_ref()));
    m.insert("Filter".into(), filter_to_go_json(target.filter.as_ref()));
    m.insert(
        "GroupBy".into(),
        group_by_to_go_json(target.group_by.as_ref()),
    );
    m.insert("HostName".into(), Value::String(target.host_name.clone()));
    m.insert(
        "ChildName".into(),
        target
            .field_name
            .as_ref()
            .map(|name| Value::String(name.clone()))
            .unwrap_or(Value::Null),
    );
    Value::Object(m)
}

fn limit_to_go_json(limit: Option<&Limit>) -> (Value, Value) {
    let limit_value = limit
        .and_then(|limit| limit.limit)
        .map(|value| Value::Number(value.into()))
        .unwrap_or(Value::Null);
    let offset_value = limit
        .filter(|limit| limit.offset > 0)
        .map(|limit| Value::Number(limit.offset.into()))
        .unwrap_or(Value::Null);
    (limit_value, offset_value)
}

fn order_by_to_go_json(order_by: Option<&OrderBy>) -> Value {
    let Some(order_by) = order_by else {
        return Value::Null;
    };
    let conditions: Vec<Value> = order_by
        .conditions
        .iter()
        .map(|condition| {
            serde_json::json!({
                "Fields": condition.fields,
                "Direction": match condition.direction {
                    OrderDirection::Asc => "ASC",
                    OrderDirection::Desc => "DESC",
                },
            })
        })
        .collect();
    serde_json::json!({ "Conditions": conditions })
}

fn group_by_to_go_json(group_by: Option<&GroupBy>) -> Value {
    group_by
        .map(|group_by| serde_json::json!({ "Fields": group_by.fields }))
        .unwrap_or(Value::Null)
}

fn filter_to_go_json(filter: Option<&Filter>) -> Value {
    filter
        .map(|filter| serde_json::json!({ "Conditions": filter.conditions() }))
        .unwrap_or(Value::Null)
}

fn string_list_to_go_json(values: Option<&[String]>) -> Value {
    values
        .map(|values| serde_json::json!(values))
        .unwrap_or(Value::Null)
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
    // A view refuses such a source by the name, so it is stored without arguments.
    for named in &blob.named {
        if named.member != crate::mapper::BlobMember::TypeName {
            let mut renamed = member(named.member.field_name());
            renamed.insert(
                "Alias".into(),
                serde_json::Value::String(named.name.clone()),
            );
            members.push(serde_json::Value::Object(renamed));
        }
    }
    members
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Map};

    use super::*;
    use crate::mapper::{Aggregate, AggregateType, Field, OrderCondition};

    fn filter(condition: &str) -> Filter {
        let mut conditions = Map::new();
        conditions.insert(condition.to_string(), json!(true));
        Filter::from_conditions(conditions)
    }

    fn order(field: &str, direction: OrderDirection) -> OrderBy {
        OrderBy::new().with_condition(OrderCondition::new(field, direction))
    }

    #[test]
    fn select_arguments_round_trip_through_go_json() {
        let mut nested = Select::new("books")
            .with_field_name("books")
            .with_order(order("rating", OrderDirection::Asc))
            .with_limit_offset(2, 1)
            .with_filter(filter("rating"));
        nested.field.alias = Some("published".into());

        let mut target = AggregateTarget::with_field("books", "rating");
        target.filter = Some(filter("rating"));
        target.limit = Some(Limit::new(Some(2), 1));
        target.order = Some(order("rating", OrderDirection::Desc));
        target.group_by = Some(GroupBy::new(vec!["rating".into()]));
        let aggregate = Aggregate {
            aggregate_type: AggregateType::Sum,
            targets: vec![target],
            filter: None,
            alias: Some("topRatings".into()),
        };

        let select = Select::new("Author")
            .with_field(Field::new("name"))
            .with_select(nested)
            .with_aggregate(aggregate)
            .with_limit_offset(10, 3)
            .with_order(order("name", OrderDirection::Asc))
            .with_filter(filter("name"))
            .with_group_by(GroupBy::new(vec!["name".into()]));

        let value = select_to_go_json(&select);
        assert_eq!(value["Limit"], 10);
        assert_eq!(value["Offset"], 3);
        assert_eq!(
            value["OrderBy"],
            json!({"Conditions": [{"Fields": ["name"], "Direction": "ASC"}]})
        );
        assert_eq!(value["Filter"], json!({"Conditions": {"name": true}}));
        assert_eq!(value["GroupBy"], json!({"Fields": ["name"]}));

        let nested = &value["Fields"][1];
        assert_eq!(nested["Alias"], "published");
        assert_eq!(nested["Limit"], 2);
        assert_eq!(nested["Offset"], 1);
        assert_eq!(
            nested["OrderBy"],
            json!({"Conditions": [{"Fields": ["rating"], "Direction": "ASC"}]})
        );
        assert_eq!(nested["Filter"], json!({"Conditions": {"rating": true}}));

        let target = &value["Fields"][2]["Targets"][0];
        assert_eq!(target["Limit"], 2);
        assert_eq!(target["Offset"], 1);
        assert_eq!(
            target["OrderBy"],
            json!({"Conditions": [{"Fields": ["rating"], "Direction": "DESC"}]})
        );
        assert_eq!(target["Filter"], json!({"Conditions": {"rating": true}}));
        assert_eq!(target["GroupBy"], json!({"Fields": ["rating"]}));
    }

    #[test]
    fn go_select_json_orders_order_condition_fields_like_go() {
        let select = Select::new("User")
            .with_field(Field::new("name"))
            .with_order(order("name", OrderDirection::Desc));
        let value = select_to_go_json(&select);
        let bytes = schema::query_select_json_bytes(&value).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert!(
            text.contains(r#""OrderBy":{"Conditions":[{"Fields":["name"],"Direction":"DESC"}]}"#)
        );
    }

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
