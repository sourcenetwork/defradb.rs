//! Order arguments can be single objects or lists of single-key objects.

use graphql_parser::query::Value;
use rapidhash::RapidHashMap;
use serde_json::Value as JsonValue;

use crate::error::{QueryError, Result};
use crate::mapper::{OrderBy, OrderCondition, OrderDirection};

use OrderInput::{Literal, Resolved};

type Variables = RapidHashMap<String, JsonValue>;

pub(super) fn parse_order_value(
    value: &Value<'_, String>,
    variables: Option<&Variables>,
) -> Result<OrderBy> {
    match value {
        Value::Variable(name) => parse_order_from_json(variable(variables, name)?),
        Value::Object(_) => parse_items([Literal(value)], variables),
        Value::List(items) => parse_items(items.iter().map(Literal), variables),
        _ => Err(QueryError::parse("order must be an object or array")),
    }
}

pub(super) fn parse_order_from_json(json: &JsonValue) -> Result<OrderBy> {
    match json {
        JsonValue::Object(_) => parse_items([Resolved(json)], None),
        // A nullable variable list may omit a key without dropping the next one.
        JsonValue::Array(items) => parse_items(
            items.iter().filter(|item| !item.is_null()).map(Resolved),
            None,
        ),
        _ => Err(QueryError::parse(
            "order variable must be an object or array",
        )),
    }
}

fn variable<'a>(variables: Option<&'a Variables>, name: &str) -> Result<&'a JsonValue> {
    variables
        .ok_or_else(|| QueryError::parse(format!("Variable \"${name}\" was not provided.")))?
        .get(name)
        .ok_or_else(|| QueryError::parse(format!("Variable \"${name}\" was not provided")))
}

// Borrow both representations rather than rebuilding an AST for a variable.
enum OrderInput<'a, 'q> {
    Literal(&'a Value<'q, String>),
    Resolved(&'a JsonValue),
}

fn parse_items<'a, 'q: 'a>(
    items: impl IntoIterator<Item = OrderInput<'a, 'q>>,
    variables: Option<&'a Variables>,
) -> Result<OrderBy> {
    let mut order = OrderBy::new();
    for item in items {
        if let Some(condition) = parse_order_condition(item, variables)? {
            order.conditions.push(condition);
        }
    }
    Ok(order)
}

fn parse_order_condition<'a>(
    mut item: OrderInput<'a, '_>,
    variables: Option<&'a Variables>,
) -> Result<Option<OrderCondition>> {
    let mut fields = Vec::new();
    let mut nested = false;
    let mut alias = false;
    loop {
        let (width, first) = match item {
            Literal(Value::Object(obj)) => {
                (obj.len(), obj.iter().next().map(|(k, v)| (k, Literal(v))))
            }
            Resolved(JsonValue::Object(obj)) => {
                (obj.len(), obj.iter().next().map(|(k, v)| (k, Resolved(v))))
            }
            _ if nested => return Err(QueryError::parse("invalid order input")),
            _ => {
                return Err(QueryError::parse(
                    "each order item in array must be an object",
                ))
            }
        };
        if width > 1 {
            return Err(QueryError::parse(if nested {
                "nested order must have exactly one field"
            } else {
                "each order argument can only define one field"
            }));
        }
        let Some((name, value)) = first else {
            return Ok(None);
        };
        let direction = match value {
            Literal(Value::Null) | Resolved(JsonValue::Null) => return Ok(None),
            Literal(Value::Enum(s) | Value::String(s)) | Resolved(JsonValue::String(s)) => {
                s.as_str()
            }
            Literal(Value::Variable(var)) => {
                variable(variables, var)?.as_str().ok_or_else(|| {
                    QueryError::parse(format!(
                        "Variable \"${var}\" must be of type Ordering (ASC or DESC)"
                    ))
                })?
            }
            child => {
                // `_alias` names an output column, not a relation to traverse.
                alias = name == "_alias";
                if !alias {
                    fields.push(name.clone());
                }
                nested = true;
                item = child;
                continue;
            }
        };
        let direction = OrderDirection::parse(direction).ok_or_else(|| {
            if alias {
                QueryError::parse(format!("invalid order direction: {direction}"))
            } else {
                QueryError::parse(format!(
                    "Argument \"order\" has invalid value {{{name}: {direction}}}"
                ))
            }
        })?;
        fields.push(name.clone());
        return Ok(Some(OrderCondition::with_path(fields, direction)));
    }
}
