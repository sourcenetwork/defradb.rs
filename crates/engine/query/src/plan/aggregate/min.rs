//! MIN aggregate operation

use serde_json::Value as JsonValue;

use super::AggregateOp;
use super::NumericSourceMeta;
use super::{Extreme, Extremum};

/// Source metadata alias for MIN
pub type MinSourceMeta = NumericSourceMeta;

/// MIN accumulator: the min kept exactly
#[derive(Clone)]
pub struct MinAccumulator {
    min: Extremum,
}

impl Default for MinAccumulator {
    fn default() -> Self {
        Self {
            min: Extremum::new(Extreme::Min),
        }
    }
}

/// MIN aggregate operation
pub struct MinOp;

impl AggregateOp for MinOp {
    type Accumulator = MinAccumulator;
    type SourceMeta = MinSourceMeta;
    const REQUIRES_FIELD_INDEX: bool = true;

    fn init_accumulator() -> Self::Accumulator {
        MinAccumulator::default()
    }

    fn accumulate(acc: &mut Self::Accumulator, value: Option<&JsonValue>) {
        if let Some(value) = value {
            acc.min.offer(value);
        }
    }

    fn accumulate_from_group<'a, I>(
        acc: &mut Self::Accumulator,
        items: I,
        field_name: &str,
        _group_by: Option<&crate::mapper::GroupBy>,
    ) where
        I: IntoIterator<Item = &'a JsonValue>,
    {
        for item in items {
            if let Some(value) = item.as_object().and_then(|obj| obj.get(field_name)) {
                acc.min.offer(value);
            }
        }
    }

    fn finalize(acc: &Self::Accumulator) -> JsonValue {
        acc.min.to_json()
    }

    fn kind() -> &'static str {
        "minNode"
    }

    fn build_explain_sources(sources: &[Self::SourceMeta]) -> Vec<JsonValue> {
        sources
            .iter()
            .map(|s| {
                let mut source_obj = serde_json::Map::new();
                source_obj.insert(
                    "fieldName".to_string(),
                    JsonValue::String(s.field_name.clone()),
                );
                match &s.child_field_name {
                    Some(child_name) => {
                        source_obj.insert(
                            "childFieldName".to_string(),
                            JsonValue::String(child_name.clone()),
                        );
                    }
                    None => {
                        source_obj.insert("childFieldName".to_string(), serde_json::Value::Null);
                    }
                }
                if let Some(ref filter) = s.filter {
                    let conditions = filter.conditions();
                    if conditions.is_empty() {
                        source_obj.insert("filter".to_string(), serde_json::Value::Null);
                    } else {
                        source_obj.insert("filter".to_string(), serde_json::json!(conditions));
                    }
                } else {
                    source_obj.insert("filter".to_string(), serde_json::Value::Null);
                }
                JsonValue::Object(source_obj)
            })
            .collect()
    }
}
