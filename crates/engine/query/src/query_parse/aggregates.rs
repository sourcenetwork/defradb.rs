//! Aggregate parsing helpers
//!
//! Standalone functions for parsing GraphQL aggregate arguments:
//! - `parse_group_by_value()` - Parse groupBy argument
//! - `parse_aggregate_target_obj()` - Parse aggregate target from GraphQL object
//! - `parse_aggregate_target_from_json()` - Parse aggregate target from JSON
//! - `parse_aggregate_field()` - Parse an aggregate field into Aggregate
//! - `parse_top_level_aggregate()` - Parse a top-level aggregate query

use graphql_parser::query::{Field, Value};
use rapidhash::RapidHashMap;
use serde_json::Value as JsonValue;

use crate::date_maths::WrittenDuration;
use crate::error::{QueryError, Result};
use crate::mapper::{
    Aggregate, AggregateTarget, AggregateType, DurationField, EnclosingArgument,
    Field as SelectField, Filter, FilterSource, GroupBy, Limit, OrderBy, OrderCondition,
    OrderDirection, Requestable, Select, WrittenSelector,
};

use super::filters::{parse_filter_value, print_object_value, print_value};
use super::ordering::{parse_order_from_json, parse_order_value};
use super::values::parse_int_value;

/// Parse a JSON array of group field names into GroupBy.
fn parse_group_by_json_array(arr: &[JsonValue]) -> Result<GroupBy> {
    let fields: Result<Vec<String>> = arr
        .iter()
        .map(|v| {
            v.as_str()
                .map(|s| s.to_string())
                .ok_or_else(|| QueryError::parse("groupBy items must be strings"))
        })
        .collect();
    Ok(GroupBy::new(fields?))
}

/// Parse groupBy argument into GroupBy.
pub(super) fn parse_group_by_value(
    value: &Value<'_, String>,
    variables: Option<&RapidHashMap<String, JsonValue>>,
) -> Result<GroupBy> {
    match value {
        Value::List(items) => {
            let fields: Result<Vec<String>> = items
                .iter()
                .map(|v| match v {
                    Value::String(s) | Value::Enum(s) => Ok(s.clone()),
                    Value::Variable(name) => {
                        let vars = variables.ok_or_else(|| {
                            QueryError::parse(format!(
                                "variable '{}' used but no variables provided",
                                name
                            ))
                        })?;
                        let json_val = vars.get(name).ok_or_else(|| {
                            QueryError::parse(format!("Variable \"${}\" was not provided", name))
                        })?;
                        json_val.as_str().map(|s| s.to_string()).ok_or_else(|| {
                            QueryError::parse(format!(
                                "Variable \"${}\" must be of type String",
                                name
                            ))
                        })
                    }
                    _ => Err(QueryError::parse("groupBy items must be strings")),
                })
                .collect();
            Ok(GroupBy::new(fields?))
        }
        Value::Variable(name) => {
            let vars = variables.ok_or_else(|| {
                QueryError::parse(format!(
                    "variable '{}' used but no variables provided",
                    name
                ))
            })?;
            let json_val = vars.get(name).ok_or_else(|| {
                QueryError::parse(format!("Variable \"${}\" was not provided", name))
            })?;
            let arr = json_val.as_array().ok_or_else(|| {
                QueryError::parse(format!("Variable \"${}\" must be of type [String]", name))
            })?;
            parse_group_by_json_array(arr)
        }
        _ => Err(QueryError::parse("groupBy must be a list")),
    }
}

/// Parse an aggregate target from a GraphQL Object value.
pub(super) fn parse_aggregate_target_obj(
    arg_name: &str,
    obj: &std::collections::BTreeMap<String, Value<'_, String>>,
    variables: Option<&RapidHashMap<String, JsonValue>>,
) -> Result<AggregateTarget> {
    let mut target = AggregateTarget::new(arg_name.to_string());
    let printed = print_object_value(obj);
    let mut written_duration = None;
    for (key, val) in obj {
        match key.as_str() {
            "duration" => {
                let written = match val {
                    Value::Object(parts) => written_duration_of(parts, variables),
                    Value::Variable(name) => match variables.and_then(|vars| vars.get(name)) {
                        Some(JsonValue::Object(parts)) => written_duration_of_json(parts),
                        _ => WrittenDuration::default(),
                    },
                    _ => WrittenDuration::default(),
                };
                target.duration = written.spec();
                written_duration = Some(written);
            }
            "field" => {
                target.field_name = match val {
                    Value::String(s) | Value::Enum(s) => Some(s.clone()),
                    Value::Variable(_) => {
                        return Err(QueryError::parse(
                            "field in relation aggregate must be a string",
                        ))
                    }
                    // `filter_shape` refuses it with the type it expected.
                    _ => None,
                };
            }
            "filter" => {
                // Go reports a bad filter here against the whole selector.
                let filter =
                    parse_filter_value(val, variables)?.with_enclosing(EnclosingArgument {
                        name: arg_name.to_string(),
                        printed: printed.clone(),
                    });
                target.filter = Some(filter);
            }
            "limit" => {
                let limit_val = parse_int_value(val, variables)?;
                target.limit = Some(Limit::new(Some(limit_val as u64), 0));
            }
            "offset" => {
                let offset_val = parse_int_value(val, variables)?;
                if let Some(ref mut limit) = target.limit {
                    limit.offset = offset_val as u64;
                } else {
                    target.limit = Some(Limit::new(None, offset_val as u64));
                }
            }
            "order" => {
                let order = match val {
                    Value::Enum(s) | Value::String(s) => {
                        let direction = OrderDirection::parse(s).ok_or_else(|| {
                            QueryError::parse(format!(
                                "Argument \"order\" has invalid value {{order: {}}}",
                                s
                            ))
                        })?;
                        OrderBy::new().with_condition(OrderCondition::new("", direction))
                    }
                    _ => parse_order_value(val, variables)?,
                };
                target.order = Some(order);
            }
            "groupBy" => {
                target.group_by = Some(parse_group_by_value(val, variables)?);
            }
            _ => {}
        }
    }
    use_duration_column(&mut target);
    target.written = Some(Box::new(WrittenSelector {
        keys: obj.keys().cloned().collect(),
        printed,
        printed_field: obj.get("field").map(|field| {
            let mut out = String::new();
            print_value(field, &mut out);
            out
        }),
        duration: written_duration,
        variable: None,
        not_object: false,
    }));
    Ok(target)
}

/// Parse an aggregate target from the value of `variable`, which fills the
/// whole selector, so its filter is recorded as that variable's.
pub(super) fn parse_aggregate_target_from_json(
    arg_name: &str,
    json: &JsonValue,
    variable: &str,
) -> Result<AggregateTarget> {
    let mut target = AggregateTarget::new(arg_name.to_string());
    if let JsonValue::Object(obj) = json {
        let printed = super::filter_shape::go_json(json);
        let mut written_duration = None;
        for (key, val) in obj {
            match key.as_str() {
                "duration" => {
                    let written = match val {
                        JsonValue::Object(parts) => written_duration_of_json(parts),
                        _ => WrittenDuration::default(),
                    };
                    target.duration = written.spec();
                    written_duration = Some(written);
                }
                "field" => {
                    if let Some(s) = val.as_str() {
                        target.field_name = Some(s.to_string());
                    }
                }
                "filter" => {
                    let filter = match val {
                        JsonValue::Object(filter_obj) => {
                            Filter::from_conditions(filter_obj.clone())
                        }
                        JsonValue::Null => continue,
                        other => Filter::not_object(other.clone()),
                    };
                    target.filter = Some(
                        filter
                            .with_source(FilterSource::SelectorVariable(variable.to_string()))
                            .with_enclosing(EnclosingArgument {
                                name: variable.to_string(),
                                printed: printed.clone(),
                            }),
                    );
                }
                "limit" => {
                    if let Some(n) = val.as_i64() {
                        target.limit = Some(Limit::new(Some(n as u64), 0));
                    }
                }
                "offset" => {
                    if let Some(n) = val.as_i64() {
                        if let Some(ref mut limit) = target.limit {
                            limit.offset = n as u64;
                        } else {
                            target.limit = Some(Limit::new(None, n as u64));
                        }
                    }
                }
                "order" => {
                    target.order = Some(parse_order_from_json(val)?);
                }
                "groupBy" => {
                    let arr = val
                        .as_array()
                        .ok_or_else(|| QueryError::parse("groupBy must be a list"))?;
                    target.group_by = Some(parse_group_by_json_array(arr)?);
                }
                _ => {}
            }
        }
        use_duration_column(&mut target);
        let mut keys: Vec<String> = obj.keys().cloned().collect();
        keys.sort_unstable();
        target.written = Some(Box::new(WrittenSelector {
            keys,
            printed,
            printed_field: obj.get("field").map(super::filter_shape::go_json),
            duration: written_duration,
            variable: Some(variable.to_string()),
            not_object: false,
        }));
    } else {
        target.written = Some(Box::new(WrittenSelector {
            keys: Vec::new(),
            printed: super::filter_shape::go_json(json),
            printed_field: None,
            duration: None,
            variable: Some(variable.to_string()),
            not_object: true,
        }));
    }
    Ok(target)
}

/// A target that gives a duration and no `field` reads the duration.
fn use_duration_column(target: &mut AggregateTarget) {
    if target.field_name.is_none() {
        if let Some(spec) = &target.duration {
            target.field_name = Some(spec.column_name());
        }
    }
}

/// A part of a duration written as a name, or as whatever else it was.
fn written_part(
    value: &Value<'_, String>,
    variables: Option<&RapidHashMap<String, JsonValue>>,
) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(text) | Value::Enum(text) => Some(text.clone()),
        Value::Variable(name) => variables
            .and_then(|variables| variables.get(name))
            .and_then(|value| json_part(Some(value))),
        other => {
            let mut printed = String::new();
            print_value(other, &mut printed);
            Some(printed)
        }
    }
}

fn json_part(value: Option<&JsonValue>) -> Option<String> {
    match value? {
        JsonValue::Null => None,
        JsonValue::String(text) => Some(text.clone()),
        other => Some(super::filter_shape::go_json(other)),
    }
}

fn written_duration_of_json(parts: &serde_json::Map<String, JsonValue>) -> WrittenDuration {
    WrittenDuration {
        from: json_part(parts.get("from")),
        to: json_part(parts.get("to")),
        unit: json_part(parts.get("unit")),
        extra: parts
            .keys()
            .filter(|key| !matches!(key.as_str(), "from" | "to" | "unit"))
            .cloned()
            .collect(),
    }
}

fn written_duration_of(
    parts: &std::collections::BTreeMap<String, Value<'_, String>>,
    variables: Option<&RapidHashMap<String, JsonValue>>,
) -> WrittenDuration {
    let part = |name: &str| {
        parts
            .get(name)
            .and_then(|value| written_part(value, variables))
    };
    WrittenDuration {
        from: part("from"),
        to: part("to"),
        unit: part("unit"),
        extra: parts
            .keys()
            .filter(|key| !matches!(key.as_str(), "from" | "to" | "unit"))
            .cloned()
            .collect(),
    }
}

/// Parse `DURATION(from: createdAt, to: closedAt, unit: DAYS)`. What a part
/// leaves out or gets wrong is refused by `filter_shape`, not here.
pub(super) fn parse_duration_field(
    field: &Field<'_, String>,
    variables: Option<&RapidHashMap<String, JsonValue>>,
) -> DurationField {
    let part = |name: &str| {
        field
            .arguments
            .iter()
            .find(|(argument, _)| argument == name)
            .and_then(|(_, value)| written_part(value, variables))
    };
    DurationField::new(WrittenDuration {
        from: part("from"),
        to: part("to"),
        unit: part("unit"),
        extra: field
            .arguments
            .iter()
            .map(|(argument, _)| argument)
            .filter(|argument| !matches!(argument.as_str(), "from" | "to" | "unit"))
            .cloned()
            .collect(),
    })
}

/// Parse an aggregate field into an Aggregate.
///
/// Handles aggregate functions like `_count`, `_sum(field: "age")`, etc.
/// Also supports relation aggregates like `_count(books: {})`, `_sum(books: {field: score}, articles: {field: rating})`.
pub(super) fn parse_aggregate_field(
    field: &Field<'_, String>,
    agg_type: AggregateType,
    variables: Option<&RapidHashMap<String, JsonValue>>,
) -> Result<Aggregate> {
    let mut target_field: Option<String> = None;
    let mut relation_targets: Vec<AggregateTarget> = Vec::new();

    // Parse arguments (e.g., `field: "age"` for _sum, or `books: {}` for relation aggregates)
    for (arg_name, arg_value) in &field.arguments {
        match arg_name.as_str() {
            "field" => {
                target_field = Some(match arg_value {
                    Value::String(s) => s.clone(),
                    Value::Enum(s) => s.clone(),
                    Value::Variable(name) => {
                        let vars = variables.ok_or_else(|| {
                            QueryError::parse(format!(
                                "variable '{}' used but no variables provided",
                                name
                            ))
                        })?;
                        let json_val = vars.get(name).ok_or_else(|| {
                            QueryError::parse(format!("Variable \"${}\" was not provided", name))
                        })?;
                        json_val
                            .as_str()
                            .ok_or_else(|| {
                                QueryError::parse(format!(
                                    "Variable \"${}\" must be of type String",
                                    name
                                ))
                            })?
                            .to_string()
                    }
                    _ => return Err(QueryError::parse("field argument must be a string")),
                });
            }
            _ => {
                // This might be a relation name argument like `books: {field: score}`
                // Relation arguments take an object value with optional field, filter, limit, order.
                // Also handle variables that resolve to objects.
                match arg_value {
                    Value::Object(obj) => {
                        let target = parse_aggregate_target_obj(arg_name, obj, variables)?;
                        relation_targets.push(target);
                    }
                    Value::Variable(name) => {
                        let vars = variables.ok_or_else(|| {
                            QueryError::parse(format!(
                                "variable '{}' used but no variables provided",
                                name
                            ))
                        })?;
                        let json_val = vars.get(name).ok_or_else(|| {
                            QueryError::parse(format!("Variable \"${}\" was not provided", name))
                        })?;
                        // GraphQL reads a null argument as one left out.
                        if json_val.is_null() {
                            continue;
                        }
                        let target = parse_aggregate_target_from_json(arg_name, json_val, name)?;
                        relation_targets.push(target);
                    }
                    _ => {
                        return Err(QueryError::parse(format!(
                            "unknown argument '{}' on aggregate '{}', expected an object value for relation aggregates",
                            arg_name,
                            agg_type.as_str()
                        )));
                    }
                }
            }
        }
    }

    // Create the appropriate aggregate
    let aggregate = if !relation_targets.is_empty() {
        // Relation aggregate mode - create aggregate with targets directly (no empty initial target)
        Aggregate {
            aggregate_type: agg_type,
            targets: relation_targets,
            filter: None,
            alias: None,
        }
    } else {
        // Simple field aggregate mode
        match agg_type {
            AggregateType::Count => {
                // _count can work without a field argument (counts all docs)
                if let Some(field_name) = target_field {
                    Aggregate::count().with_target(AggregateTarget::with_field("", field_name))
                } else {
                    Aggregate::count()
                }
            }
            AggregateType::Sum => {
                let field_name = target_field.ok_or_else(|| {
                    QueryError::parse("aggregate must be provided with a property to aggregate")
                })?;
                Aggregate::sum(AggregateTarget::with_field("", field_name))
            }
            AggregateType::Average => {
                let field_name = target_field.ok_or_else(|| {
                    QueryError::parse("aggregate must be provided with a property to aggregate")
                })?;
                Aggregate::avg(AggregateTarget::with_field("", field_name))
            }
            AggregateType::Min => {
                let field_name = target_field.ok_or_else(|| {
                    QueryError::parse("aggregate must be provided with a property to aggregate")
                })?;
                Aggregate::min(AggregateTarget::with_field("", field_name))
            }
            AggregateType::Max => {
                let field_name = target_field.ok_or_else(|| {
                    QueryError::parse("aggregate must be provided with a property to aggregate")
                })?;
                Aggregate::max(AggregateTarget::with_field("", field_name))
            }
            AggregateType::Earliest | AggregateType::Latest => {
                let field_name = target_field.ok_or_else(|| {
                    QueryError::parse("aggregate must be provided with a property to aggregate")
                })?;
                Aggregate::of(agg_type, AggregateTarget::with_field("", field_name))
            }
        }
    };

    Ok(aggregate)
}

/// Parse a top-level aggregate query (e.g., `{ _avg(Users: {field: Age}) }`).
///
/// Top-level aggregates are different from nested aggregates in that:
/// - The aggregate function name is the top-level field
/// - Arguments are collection names with their aggregate configuration
/// - The result is wrapped in a Select with the collection as the target
pub(super) fn parse_top_level_aggregate(
    field: &Field<'_, String>,
    agg_type: AggregateType,
    variables: Option<&RapidHashMap<String, JsonValue>>,
) -> Result<Select> {
    let mut aggregate = parse_aggregate_field(field, agg_type, variables)?;

    // Top-level aggregates require at least one target (collection argument).
    // query { COUNT } with no arguments should return this error.
    if aggregate.targets.is_empty() {
        return Err(QueryError::parse(
            "aggregate must be provided with a property to aggregate",
        ));
    }

    // Set alias if provided
    if let Some(ref a) = field.alias {
        aggregate = aggregate.with_alias(a.clone());
    }

    // Get the collection name from the first target
    let collection_name = aggregate
        .targets
        .first()
        .map(|t| t.host_name.clone())
        .unwrap_or_default();

    // Create a Select that wraps this aggregate
    // The field name should be the aggregate name (e.g., "AVG") so the response
    // key is correct (e.g., {"AVG": 29} not {"Users": 29})
    let mut select = Select::new(&collection_name);
    let agg_name = agg_type.as_str();
    if let Some(ref a) = field.alias {
        // If aliased, use alias as the output name: { average: AVG(...) } -> {"average": ...}
        select.field = SelectField::with_alias(agg_name, a.clone());
    } else {
        // Otherwise use the aggregate name: { AVG(...) } -> {"AVG": ...}
        select.field = SelectField::new(agg_name);
    }

    // Add to document mapping
    let index = select.document_mapping.next_index();
    select.document_mapping.add(index, agg_name);
    select
        .document_mapping
        .add_render_key(index, aggregate.output_name());

    select.fields.push(Requestable::Aggregate(aggregate));

    Ok(select)
}
