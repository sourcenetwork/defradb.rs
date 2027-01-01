use rapidhash::RapidHashSet;
use schema::CollectionVersion;
use serde_json::Value as JsonValue;

use crate::error::Result;
use crate::mapper::{AggregateTarget, GroupBy, OrderDirection};
use crate::plan::{compare_json_values, resolve_nested_field};

/// Select the items a relation or inline-array aggregate target reads.
pub(crate) fn select_target_items<'a>(
    items: impl IntoIterator<Item = &'a JsonValue>,
    target: &AggregateTarget,
    average_field: Option<&str>,
) -> Result<Vec<&'a JsonValue>> {
    select_target_items_with_blobs(items, target, None, average_field)
}

/// Like [`select_target_items`]; `blobs` names the item fields that are
/// Blobs, which a filter compares by identity.
pub(crate) fn select_target_items_with_blobs<'a>(
    items: impl IntoIterator<Item = &'a JsonValue>,
    target: &AggregateTarget,
    blobs: Option<&RapidHashSet<String>>,
    average_field: Option<&str>,
) -> Result<Vec<&'a JsonValue>> {
    let mut selected = if let Some(filter) = &target.filter {
        let mut selected = Vec::new();
        for item in items {
            // The target field is projected only after matching the whole child.
            let matches = match blobs {
                Some(blobs) if item.is_object() => {
                    filter.matches_json_object_with_blobs(item, blobs)?
                }
                None if item.is_object() => filter.matches_json_object(item)?,
                _ => filter.matches_scalar_value(item)?,
            };
            if matches {
                selected.push(item);
            }
        }
        selected
    } else {
        items.into_iter().collect()
    };

    if let Some(field) = average_field {
        selected.retain(|item| item.get(field).is_some_and(|value| !value.is_null()));
    }

    if let Some(ref order) = target.order {
        if !order.conditions.is_empty() {
            selected.sort_by(|left, right| {
                order
                    .conditions
                    .iter()
                    .map(|condition| {
                        let fields = &condition.fields;
                        let value = |item: &&JsonValue| {
                            if fields.is_empty() || (fields.len() == 1 && fields[0].is_empty()) {
                                Some((*item).clone())
                            } else {
                                resolve_nested_field(Some(*item), fields)
                            }
                        };
                        let comparison =
                            compare_json_values(value(left).as_ref(), value(right).as_ref());
                        if matches!(condition.direction, OrderDirection::Desc) {
                            comparison.reverse()
                        } else {
                            comparison
                        }
                    })
                    .find(|comparison| comparison.is_ne())
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
        }
    }

    Ok(if let Some(limit) = &target.limit {
        let offset = usize::try_from(limit.offset)
            .unwrap_or(usize::MAX)
            .min(selected.len());
        let limit = limit
            .limit
            .map(|value| usize::try_from(value).unwrap_or(usize::MAX));
        let available = &selected[offset..];
        match limit {
            Some(limit) => available.iter().take(limit).copied().collect(),
            None => available.to_vec(),
        }
    } else {
        selected
    })
}

/// Number of distinct `group_by` keys across relation items.
pub(crate) fn distinct_group_count(items: &[&JsonValue], group_by: &GroupBy) -> i64 {
    items
        .iter()
        .map(|item| {
            group_by
                .fields
                .iter()
                .map(|name| {
                    item.get(name.as_str())
                        .or_else(|| {
                            item.get(CollectionVersion::relation_id_field_name(name).as_str())
                        })
                        .unwrap_or(&JsonValue::Null)
                        .to_string()
                })
                .collect::<Vec<_>>()
                .join("\u{1}")
        })
        .collect::<RapidHashSet<_>>()
        .len() as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::QueryError;
    use crate::mapper::Filter;
    use serde_json::json;

    #[test]
    fn aggregate_predicate_error_is_not_an_empty_selection() {
        let mut target = AggregateTarget::with_field("books", "score");
        target.filter = Some(Filter::from_conditions_with_max_depth(
            [("_and".into(), json!([{"score": {"_gt": 2}}]))]
                .into_iter()
                .collect(),
            1,
        ));
        let items = [json!({"score": 5})];
        assert!(matches!(
            select_target_items(&items, &target, None),
            Err(QueryError::InvalidFilter(message))
                if message == "filter exceeds maximum nesting depth of 1"
        ));
    }
}
