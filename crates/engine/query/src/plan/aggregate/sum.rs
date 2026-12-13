//! SUM aggregate operation

use serde_json::Value as JsonValue;

use super::AggregateOp;
use super::NumericSourceMeta;

/// Source metadata alias for SUM
pub type SumSourceMeta = NumericSourceMeta;

/// SUM accumulator: tracks sum and whether float
#[derive(Default, Clone)]
pub struct SumAccumulator {
    sum: f64,
    has_float: bool,
    float: bool,
}

/// SUM aggregate operation
pub struct SumOp;

impl SumOp {
    /// Keep a floating total when a signed cast would saturate.
    pub(crate) fn sum_to_json(sum: f64, has_float: bool) -> JsonValue {
        // i64::MAX rounds up to 2^63 as f64, so this end is exclusive.
        const END: f64 = -(i64::MIN as f64);
        if !has_float && (-END..END).contains(&sum) {
            JsonValue::Number((sum as i64).into())
        } else {
            JsonValue::from(sum)
        }
    }
}

impl AggregateOp for SumOp {
    type Accumulator = SumAccumulator;
    type SourceMeta = SumSourceMeta;
    const REQUIRES_FIELD_INDEX: bool = true;

    fn init_accumulator() -> Self::Accumulator {
        SumAccumulator::default()
    }

    fn init_accumulator_as(float: bool) -> Self::Accumulator {
        SumAccumulator {
            float,
            ..SumAccumulator::default()
        }
    }

    fn accumulate(acc: &mut Self::Accumulator, value: Option<&JsonValue>) {
        let Some(JsonValue::Number(number)) = value else {
            return;
        };
        if let Some(value) = number.as_f64() {
            acc.sum += value;
            // A declared Float projected as an unsigned JSON integer (2^63)
            // is still a whole input. Other SUM paths keep their prior policy.
            acc.has_float |= !(number.is_i64() || acc.float && number.is_u64());
        }
    }

    fn accumulate_from_group(acc: &mut Self::Accumulator, items: &[JsonValue], field_name: &str) {
        for item in items {
            Self::accumulate(acc, item.get(field_name));
        }
    }

    fn finalize(acc: &Self::Accumulator) -> JsonValue {
        if acc.float || acc.has_float {
            Self::sum_to_json(acc.sum, acc.has_float)
        } else {
            // Preserve the Int path: i64::MAX also rounds to 2^63 in `sum`.
            JsonValue::Number((acc.sum as i64).into())
        }
    }

    fn kind() -> &'static str {
        "sumNode"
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
