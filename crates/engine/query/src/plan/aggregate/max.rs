//! MAX aggregate operation

use serde_json::Value as JsonValue;

use super::AggregateOp;
use super::NumericSourceMeta;
use super::{Extreme, Extremum};

/// Source metadata alias for MAX
pub type MaxSourceMeta = NumericSourceMeta;

/// MAX accumulator: the max kept exactly
#[derive(Clone)]
pub struct MaxAccumulator {
    max: Extremum,
}

impl Default for MaxAccumulator {
    fn default() -> Self {
        Self {
            max: Extremum::new(Extreme::Max),
        }
    }
}

/// MAX aggregate operation
pub struct MaxOp;

impl AggregateOp for MaxOp {
    type Accumulator = MaxAccumulator;
    type SourceMeta = MaxSourceMeta;
    const REQUIRES_FIELD_INDEX: bool = true;

    fn init_accumulator() -> Self::Accumulator {
        MaxAccumulator::default()
    }

    fn accumulate(acc: &mut Self::Accumulator, value: Option<&JsonValue>) {
        if let Some(value) = value {
            acc.max.offer(value);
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
                acc.max.offer(value);
            }
        }
    }

    fn finalize(acc: &Self::Accumulator) -> JsonValue {
        acc.max.to_json()
    }

    fn kind() -> &'static str {
        "maxNode"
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
