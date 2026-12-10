//! Parsing the `context` and `page` selections of a chunk read.
//!
//! Both read one parent's text in order, so both refuse an argument they do
//! not take and a value out of range by name, before any plan is built.

use graphql_parser::query::{Field, Value};
use rapidhash::RapidHashMap;
use serde_json::Value as JsonValue;

use crate::error::{QueryError, Result};
use crate::mapper::{ChunkContext, ChunkPage, ChunkPageDirection};

/// The chunks a `context` selection shows around each place a chunk appears.
pub(super) fn parse_chunk_context_field(
    field: &Field<'_, String>,
    variables: Option<&RapidHashMap<String, JsonValue>>,
) -> Result<ChunkContext> {
    let mut context = ChunkContext::default();
    for (name, value) in &field.arguments {
        match name.as_str() {
            "before" => context.before = parse_count(value, variables, "before")?,
            "after" => context.after = parse_count(value, variables, "after")?,
            _ => {
                return Err(QueryError::ChunkOrder(
                    "context takes before and after only".to_string(),
                ));
            }
        }
    }
    Ok(context)
}

/// The page a `page` selection reads: from a chunk or from a token, one way.
pub(super) fn parse_chunk_page_field(
    field: &Field<'_, String>,
    variables: Option<&RapidHashMap<String, JsonValue>>,
) -> Result<ChunkPage> {
    let mut from = None;
    let mut token = None;
    let mut direction = ChunkPageDirection::Forward;
    let mut limit = ChunkPage::DEFAULT_LIMIT;
    for (name, value) in &field.arguments {
        match name.as_str() {
            "from" => from = Some(parse_chunk_ref(value, variables, "from")?),
            "token" => token = Some(parse_chunk_ref(value, variables, "token")?),
            "direction" => {
                let named = parse_name(value, variables, "direction")?;
                direction = ChunkPageDirection::parse(&named).ok_or_else(|| {
                    QueryError::ChunkOrder("direction must be FORWARD or BACKWARD".to_string())
                })?;
            }
            "limit" => {
                let asked = parse_count(value, variables, "limit")?;
                if !(1..=ChunkPage::MAX_LIMIT).contains(&asked) {
                    return Err(QueryError::ChunkOrder(
                        "limit must be between 1 and 1000".to_string(),
                    ));
                }
                limit = asked;
            }
            _ => {
                return Err(QueryError::ChunkOrder(
                    "page takes from, token, direction and limit only".to_string(),
                ));
            }
        }
    }
    if from.is_some() && token.is_some() {
        return Err(QueryError::ChunkOrder(
            "page takes from or token, not both".to_string(),
        ));
    }
    Ok(ChunkPage {
        from,
        token,
        direction,
        limit,
    })
}

/// A count of chunks: `before`, `after` or `limit`. Zero is a count; a
/// negative one is not, and neither is a value past the ceiling.
fn parse_count(
    value: &Value<'_, String>,
    variables: Option<&RapidHashMap<String, JsonValue>>,
    argument: &str,
) -> Result<usize> {
    let count = resolve_integer(value, variables, argument)?;
    let too_many = count > ChunkPage::MAX_LIMIT as i64;
    if count < 0 || too_many {
        let words = if argument == "limit" {
            "limit must be between 1 and 1000"
        } else {
            "before, after and limit must be between 0 and 1000"
        };
        return Err(QueryError::ChunkOrder(words.to_string()));
    }
    Ok(count as usize)
}

/// An integer argument, written inline or through a variable.
fn resolve_integer(
    value: &Value<'_, String>,
    variables: Option<&RapidHashMap<String, JsonValue>>,
    argument: &str,
) -> Result<i64> {
    match value {
        Value::Int(number) => Ok(number
            .as_i64()
            .ok_or_else(|| QueryError::ChunkOrder(format!("{argument} must be a whole number")))?),
        Value::Variable(name) => variables
            .and_then(|variables| variables.get(name.as_str()))
            .and_then(JsonValue::as_i64)
            .ok_or_else(|| QueryError::ChunkOrder(format!("{argument} must be a whole number"))),
        _ => Err(QueryError::ChunkOrder(format!(
            "{argument} must be a whole number"
        ))),
    }
}

/// A document ID or token argument, written inline or through a variable.
fn parse_chunk_ref(
    value: &Value<'_, String>,
    variables: Option<&RapidHashMap<String, JsonValue>>,
    argument: &str,
) -> Result<String> {
    match value {
        Value::String(text) => Ok(text.clone()),
        Value::Variable(name) => variables
            .and_then(|variables| variables.get(name.as_str()))
            .and_then(JsonValue::as_str)
            .map(str::to_owned)
            .ok_or_else(|| QueryError::ChunkOrder(format!("{argument} must be a string"))),
        _ => Err(QueryError::ChunkOrder(format!(
            "{argument} must be a string"
        ))),
    }
}

/// A name argument, written inline as a string or an enum, or through a variable.
fn parse_name(
    value: &Value<'_, String>,
    variables: Option<&RapidHashMap<String, JsonValue>>,
    argument: &str,
) -> Result<String> {
    match value {
        Value::String(text) | Value::Enum(text) => Ok(text.clone()),
        Value::Variable(name) => variables
            .and_then(|variables| variables.get(name.as_str()))
            .and_then(JsonValue::as_str)
            .map(str::to_owned)
            .ok_or_else(|| QueryError::ChunkOrder(format!("{argument} must be a string"))),
        _ => Err(QueryError::ChunkOrder(format!(
            "{argument} must be a string"
        ))),
    }
}
