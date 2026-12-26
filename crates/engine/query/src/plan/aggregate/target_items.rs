use rapidhash::RapidHashSet;
use schema::CollectionVersion;
use serde_json::Value as JsonValue;

use crate::mapper::{AggregateTarget, GroupBy, OrderDirection};
use crate::plan::{compare_json_values, resolve_nested_field};

/// Select the items a relation or inline-array aggregate target reads.
pub(crate) fn select_target_items<'a>(
    items: &'a [JsonValue],
    target: &AggregateTarget,
) -> Vec<&'a JsonValue> {
    select_target_items_with_blobs(items, target, None)
}

/// Like [`select_target_items`]; `blobs` names the item fields that are
/// Blobs, which a filter compares by identity.
pub(crate) fn select_target_items_with_blobs<'a>(
    items: &'a [JsonValue],
    target: &AggregateTarget,
    blobs: Option<&RapidHashSet<String>>,
) -> Vec<&'a JsonValue> {
    let mut selected: Vec<&JsonValue> = if let Some(ref filter) = target.filter {
        let field_name = target.field_name.as_deref();
        let has_field_conditions = !filter.referenced_fields().is_empty();
        items
            .iter()
            .filter(|item| {
                if has_field_conditions {
                    match blobs {
                        Some(blobs) => filter.matches_json_object_with_blobs(item, blobs),
                        None => filter.matches_json_object(item),
                    }
                    .unwrap_or(false)
                } else {
                    let value = match field_name {
                        Some(field) => item
                            .as_object()
                            .and_then(|object| object.get(field))
                            .unwrap_or(&JsonValue::Null),
                        None => *item,
                    };
                    filter.matches_scalar_value(value).unwrap_or(false)
                }
            })
            .collect()
    } else {
        items.iter().collect()
    };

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

    if let Some(ref limit) = target.limit {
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
    }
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
