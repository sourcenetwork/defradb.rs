//! COUNT aggregate operation

use rapidhash::RapidHashSet;
use serde_json::Value as JsonValue;

use crate::document::DocumentMapping;
use crate::error::{QueryError, Result};
use crate::mapper::{Aggregate, AggregateType, Filter, GroupBy, Limit};
use crate::planner::Doc;

use super::{distinct_group_count, AggregateOp};

/// A grouped COUNT reads the physical members of its host, not the rendered
/// GROUP array (which can have its own filter, window and projection).
#[derive(Debug, Clone)]
pub(crate) struct GroupCount {
    indexes: Vec<usize>,
    filter: Option<Filter>,
    limit: Option<Limit>,
}

impl GroupCount {
    pub(crate) fn resolve(
        agg: &Aggregate,
        collection: Option<&schema::CollectionVersion>,
        mapping: &DocumentMapping,
    ) -> Result<Option<Box<Self>>> {
        let Some(target) = agg.targets.first().filter(|target| {
            agg.aggregate_type == AggregateType::Count && target.host_name == "GROUP"
        }) else {
            return Ok(None);
        };
        let Some(group_by) = &target.group_by else {
            return Ok(None);
        };
        let collection = collection.ok_or_else(|| QueryError::internal("missing GROUP host"))?;
        let indexes = group_by
            .resolved_fields(collection)?
            .iter()
            .map(|name| {
                mapping.first_index_of_name(name).ok_or_else(|| {
                    QueryError::internal(format!("missing GROUP count key '{name}'"))
                })
            })
            .collect::<Result<_>>()?;
        Ok(Some(Box::new(Self {
            indexes,
            filter: target.filter.clone(),
            limit: target.limit.clone(),
        })))
    }

    pub(crate) fn count<'a>(
        &self,
        docs: impl Iterator<Item = &'a Doc>,
        mapping: &DocumentMapping,
    ) -> JsonValue {
        // A zero limit leaves the tail uncapped, but the offset still applies.
        let (offset, limit) = match &self.limit {
            None => (0, usize::MAX),
            Some(window) => (
                usize::try_from(window.offset).unwrap_or(usize::MAX),
                window
                    .limit
                    .filter(|&n| n != 0)
                    .and_then(|n| usize::try_from(n).ok())
                    .unwrap_or(usize::MAX),
            ),
        };
        let members = docs
            .filter(|doc| !doc.hidden)
            .filter(|doc| {
                self.filter
                    .as_ref()
                    .is_none_or(|filter| filter.matches(doc.fields(), mapping).unwrap_or(false))
            })
            .skip(offset)
            .take(limit);
        // Borrow the values, treating a missing field as null. The common
        // single-column case needs no per-member tuple allocation.
        let count = if let [index] = self.indexes.as_slice() {
            members
                .map(|doc| doc.get(*index).unwrap_or(&JsonValue::Null))
                .collect::<RapidHashSet<_>>()
                .len()
        } else {
            members
                .map(|doc| {
                    self.indexes
                        .iter()
                        .map(|&i| doc.get(i).unwrap_or(&JsonValue::Null))
                        .collect::<Vec<_>>()
                })
                .collect::<RapidHashSet<_>>()
                .len()
        };
        JsonValue::from(count)
    }
}

/// Source metadata for COUNT explain output.
#[derive(Debug, Clone)]
pub struct CountSourceMeta {
    /// Field name (collection name or relation field name)
    pub field_name: String,
    /// Optional filter on this source
    pub filter: Option<Filter>,
    /// Whether this is an inline array aggregate
    pub is_inline_array: bool,
}

/// COUNT accumulator: just a running count
#[derive(Default, Clone)]
pub struct CountAccumulator {
    count: i64,
}

/// COUNT aggregate operation
pub struct CountOp;

impl AggregateOp for CountOp {
    type Accumulator = CountAccumulator;
    type SourceMeta = CountSourceMeta;
    const REQUIRES_FIELD_INDEX: bool = false;

    fn init_accumulator() -> Self::Accumulator {
        CountAccumulator::default()
    }

    fn accumulate(acc: &mut Self::Accumulator, _value: Option<&JsonValue>) {
        acc.count += 1;
    }

    fn accumulate_from_group<'a, I>(
        acc: &mut Self::Accumulator,
        items: I,
        _field_name: &str,
        group_by: Option<&GroupBy>,
    ) where
        I: IntoIterator<Item = &'a JsonValue>,
    {
        acc.count = match group_by {
            Some(group_by) => {
                let items = items.into_iter().collect::<Vec<_>>();
                distinct_group_count(&items, group_by)
            }
            None => items.into_iter().count() as i64,
        };
    }

    fn finalize(acc: &Self::Accumulator) -> JsonValue {
        JsonValue::Number(acc.count.into())
    }

    fn kind() -> &'static str {
        "countNode"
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
