//! EARLIEST and LATEST aggregate operations

use serde_json::Value as JsonValue;

use crate::date_maths::DateExtremum;

use super::AggregateOp;
use super::NumericSourceMeta;

/// Source metadata alias for EARLIEST and LATEST
pub type DateSourceMeta = NumericSourceMeta;

/// EARLIEST accumulator: the earliest date kept as written
#[derive(Clone)]
pub struct EarliestAccumulator(DateExtremum);

impl Default for EarliestAccumulator {
    fn default() -> Self {
        Self(DateExtremum::new(false))
    }
}

/// LATEST accumulator: the latest date kept as written
#[derive(Clone)]
pub struct LatestAccumulator(DateExtremum);

impl Default for LatestAccumulator {
    fn default() -> Self {
        Self(DateExtremum::new(true))
    }
}

/// EARLIEST aggregate operation
pub struct EarliestOp;

/// LATEST aggregate operation
pub struct LatestOp;

fn explain_sources(sources: &[DateSourceMeta]) -> Vec<JsonValue> {
    sources
        .iter()
        .map(|source| {
            let mut object = serde_json::Map::new();
            object.insert(
                "fieldName".to_string(),
                JsonValue::String(source.field_name.clone()),
            );
            object.insert(
                "childFieldName".to_string(),
                source
                    .child_field_name
                    .clone()
                    .map_or(JsonValue::Null, JsonValue::String),
            );
            let filter = source
                .filter
                .as_ref()
                .map(|filter| filter.conditions())
                .filter(|conditions| !conditions.is_empty());
            object.insert("filter".to_string(), serde_json::json!(filter));
            JsonValue::Object(object)
        })
        .collect()
}

macro_rules! date_op {
    ($op:ident, $accumulator:ident, $kind:literal) => {
        impl AggregateOp for $op {
            type Accumulator = $accumulator;
            type SourceMeta = DateSourceMeta;
            const REQUIRES_FIELD_INDEX: bool = true;

            fn init_accumulator() -> Self::Accumulator {
                $accumulator::default()
            }

            fn accumulate(acc: &mut Self::Accumulator, value: Option<&JsonValue>) {
                if let Some(value) = value {
                    acc.0.offer(value);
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
                    Self::accumulate(acc, item.get(field_name));
                }
            }

            fn finalize(acc: &Self::Accumulator) -> JsonValue {
                acc.0.to_json()
            }

            fn kind() -> &'static str {
                $kind
            }

            fn build_explain_sources(sources: &[Self::SourceMeta]) -> Vec<JsonValue> {
                explain_sources(sources)
            }
        }
    };
}

date_op!(EarliestOp, EarliestAccumulator, "earliestNode");
date_op!(LatestOp, LatestAccumulator, "latestNode");
