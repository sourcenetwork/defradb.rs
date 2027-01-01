//! Relation-based aggregate computation.

use std::sync::Arc;

use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};
use schema::{CollectionVersion, FieldKind, ScalarKind};
use serde_json::Value as JsonValue;

use crate::error::{QueryError, Result};
use crate::mapper::{AggregateTarget, AggregateType, Requestable, Select};
use crate::plan::aggregate::{Extreme, Extremum, SumTotal};

use super::super::QueryRunner;

/// Order exact numbers (so a `MAX` of `2^53 + 1` is above `2^53`) and actual
/// strings, not their JSON encodings. A null sorts below every value.
fn order(value: &JsonValue, expected: &JsonValue) -> std::cmp::Ordering {
    match (value, expected) {
        (JsonValue::Null, JsonValue::Null) => std::cmp::Ordering::Equal,
        (JsonValue::Null, _) => std::cmp::Ordering::Less,
        (_, JsonValue::Null) => std::cmp::Ordering::Greater,
        (JsonValue::String(value), JsonValue::String(expected)) => value.cmp(expected),
        _ => match (value.as_number(), expected.as_number()) {
            (Some(value), Some(expected)) => {
                crate::plan::aggregate::compare_numbers(value, expected)
            }
            _ => value.to_string().cmp(&expected.to_string()),
        },
    }
}

impl QueryRunner {
    /// Compute aggregate values from joined relation data.
    ///
    /// For each relation-based aggregate (e.g., _count(books: {})), this function:
    /// 1. Finds the joined relation data (stored under the relation field name)
    /// 2. Computes the aggregate (count, sum, avg, etc.)
    /// 3. Stores the result under the aggregate's output name
    pub(crate) fn compute_relation_aggregates(
        mut results: Vec<JsonValue>,
        select: &Select,
        aggregate_internal_keys: &RapidHashMap<String, (String, String)>,
        float32_targets: &RapidHashMap<String, Float32Sum>,
        blob_targets: &RapidHashMap<String, RapidHashSet<String>>,
    ) -> Result<Vec<JsonValue>> {
        let mut aggregates_info = Vec::new();
        for requestable in &select.fields {
            let Requestable::Aggregate(agg) = requestable else {
                continue;
            };
            let mut targets = Vec::new();
            let mut float_sum = false;
            for target in &agg.targets {
                // GROUP targets are handled by GroupByNode and aggregate nodes.
                if target.host_name.is_empty() || target.host_name == "GROUP" {
                    continue;
                }
                let precision = if agg.aggregate_type == AggregateType::Sum {
                    float32_targets.get(&target_key(target)).copied()
                } else {
                    None
                };
                float_sum |= precision.is_some();
                targets.push((target, precision));
            }
            if !targets.is_empty() {
                aggregates_info.push(RelationAggregate {
                    output_name: agg.output_name(),
                    aggregate_type: agg.aggregate_type,
                    targets,
                    float_sum,
                });
            }
        }

        if aggregates_info.is_empty() {
            return Ok(results);
        }

        // Collect which relation fields are explicitly selected and their requested fields (for cleanup later)
        let _selected_relations: RapidHashSet<String> = select
            .fields
            .iter()
            .filter_map(|f| {
                if let Requestable::Select(s) = f {
                    Some(s.field.name.clone())
                } else {
                    None
                }
            })
            .collect();

        // For each selected relation, collect the fields that were explicitly requested.
        // Any fields NOT in this set were added for aggregate filter evaluation and should be cleaned up.
        let selected_relation_fields: RapidHashMap<String, RapidHashSet<String>> = select
            .fields
            .iter()
            .filter_map(|f| {
                if let Requestable::Select(s) = f {
                    let mut fields = RapidHashSet::new();
                    // Always include _docID as it's implicit
                    fields.insert("_docID".to_string());
                    for requestable in &s.fields {
                        match requestable {
                            Requestable::Field(f) => {
                                fields.insert(f.output_name().to_string());
                            }
                            Requestable::Select(nested) => {
                                fields.insert(nested.field.output_name().to_string());
                            }
                            Requestable::Aggregate(agg) => {
                                fields.insert(agg.output_name().to_string());
                            }
                            Requestable::Similarity(sim) => {
                                fields.insert(sim.output_name().to_string());
                            }
                            Requestable::FullTextSearch(fts) => {
                                fields.insert(fts.output_name().to_string());
                            }
                            Requestable::Blob(blob) => {
                                fields.insert(blob.field.output_name().to_string());
                            }
                        }
                    }
                    Some((s.field.output_name().to_string(), fields))
                } else {
                    None
                }
            })
            .collect();

        // Collect all relation names used by aggregates (for deferred cleanup)
        let mut aggregate_relation_names: RapidHashSet<String> = RapidHashSet::new();
        for aggregate in &aggregates_info {
            for (target, _) in &aggregate.targets {
                aggregate_relation_names.insert(target.host_name.clone());
            }
        }

        // Build a mapping from relation field name → output name for aliased relation selections.
        // When a query uses `NewestPublishersBook: book(...)`, the JSON key is "NewestPublishersBook"
        // but the aggregate target references "book". We need to resolve these aliases.
        let relation_alias_map: RapidHashMap<&str, &str> = select
            .fields
            .iter()
            .filter_map(|f| {
                if let Requestable::Select(s) = f {
                    let name = s.field.name.as_str();
                    let output = s.field.output_name();
                    if name != output {
                        Some((name, output))
                    } else {
                        None
                    }
                } else {
                    None
                }
            })
            .collect();

        // Process each result
        for result in &mut results {
            if let JsonValue::Object(ref mut obj) = result {
                for aggregate in &aggregates_info {
                    let output_name = aggregate.output_name;
                    let agg_type = aggregate.aggregate_type;
                    // A declared float target chooses the arithmetic for the
                    // whole SUM, before any integer operands can be added.
                    let mut total = if aggregate.float_sum {
                        SumTotal::Float {
                            total: 0.0,
                            spelled: false,
                        }
                    } else {
                        SumTotal::default()
                    };
                    let mut total_count: i64 = 0;
                    let mut extremum = match agg_type {
                        AggregateType::Min => Extremum::new(Extreme::Min),
                        _ => Extremum::new(Extreme::Max),
                    };

                    for &(target, precision) in &aggregate.targets {
                        let relation_name = &target.host_name;
                        let field_name = target.field_name.as_deref();

                        // Try internal key first (when selection and aggregate use same relation),
                        // then direct relation name, then fall back to alias
                        let relation_data = aggregate_internal_keys
                            .get(output_name)
                            .and_then(|(_, internal_key)| obj.get(internal_key.as_str()))
                            .or_else(|| obj.get(relation_name.as_str()))
                            .or_else(|| {
                                relation_alias_map
                                    .get(relation_name.as_str())
                                    .and_then(|alias| obj.get(*alias))
                            });
                        if let Some(relation_data) = relation_data {
                            if let JsonValue::Array(items) = relation_data {
                                use crate::plan::aggregate::select_target_items_with_blobs;
                                let blobs = blob_targets.get(&target_key(target));
                                // A deferred filter or a reused join can supply nulls
                                // even though AVG normally excludes them on the scan.
                                // They must not consume a slot in the target's page.
                                let final_items = match (agg_type, field_name) {
                                    (AggregateType::Average, Some(field))
                                        if target.limit.is_some() =>
                                    {
                                        let present = items.iter().filter(|row| {
                                            row.get(field).is_some_and(|v| !v.is_null())
                                        });
                                        select_target_items_with_blobs(present, target, blobs)?
                                    }
                                    _ => select_target_items_with_blobs(items, target, blobs)?,
                                };
                                match agg_type {
                                    AggregateType::Count => {
                                        total_count += match target.group_by {
                                            Some(ref group_by) => {
                                                crate::plan::aggregate::distinct_group_count(
                                                    &final_items,
                                                    group_by,
                                                )
                                            }
                                            None => final_items.len() as i64,
                                        };
                                    }
                                    AggregateType::Sum => match precision {
                                        // Inline Float32 arrays contribute one subtotal
                                        // added in Float32, not separately widened values.
                                        Some(Float32Sum::InFloat32) => {
                                            let subtotal = final_items
                                                .iter()
                                                .filter_map(|item| {
                                                    extract_numeric(item, field_name)
                                                })
                                                .map(|value| value as f32)
                                                .reduce(|sum, value| sum + value);
                                            if let Some(sum) = subtotal {
                                                total.offer_float(f64::from(sum));
                                            }
                                        }
                                        Some(Float32Sum::Widened) => {
                                            for value in final_items.iter().filter_map(|item| {
                                                extract_numeric(item, field_name)
                                            }) {
                                                total.offer_float(f64::from(value as f32));
                                            }
                                        }
                                        Some(Float32Sum::Float64) | None => {
                                            for item in &final_items {
                                                if let Some(JsonValue::Number(number)) =
                                                    extract_value(item, field_name)
                                                {
                                                    total.offer(number);
                                                }
                                            }
                                        }
                                    },
                                    // AVG adds the rendered values in f64 without narrowing.
                                    AggregateType::Average => {
                                        for item in &final_items {
                                            if let Some(JsonValue::Number(number)) =
                                                extract_value(item, field_name)
                                            {
                                                match number.as_f64() {
                                                    Some(value) => total.offer_float(value),
                                                    None => total.offer(number),
                                                }
                                                total_count += 1;
                                            }
                                        }
                                    }
                                    AggregateType::Min | AggregateType::Max => {
                                        for item in &final_items {
                                            if let Some(value) = extract_value(item, field_name) {
                                                extremum.offer(value);
                                            }
                                        }
                                    }
                                }
                            } else {
                                // Scalar data: multi-field per-document aggregate
                                // e.g., _avg(HeightM: {}, Age: {}) where HeightM is a scalar
                                if let JsonValue::Number(number) = relation_data {
                                    match agg_type {
                                        AggregateType::Count => {
                                            total_count += 1;
                                        }
                                        AggregateType::Sum => {
                                            total.offer(number);
                                        }
                                        // AVG accumulates the rendered value
                                        // in `f64`, as it always has.
                                        AggregateType::Average => {
                                            match number.as_f64() {
                                                Some(value) => total.offer_float(value),
                                                None => total.offer(number),
                                            }
                                            total_count += 1;
                                        }
                                        AggregateType::Min | AggregateType::Max => {
                                            extremum.offer(relation_data);
                                        }
                                    }
                                }
                            }
                        }
                    }

                    // Store the computed aggregate value
                    let computed_value = match agg_type {
                        AggregateType::Count => JsonValue::Number(total_count.into()),
                        AggregateType::Sum => total.to_integral_json(),
                        AggregateType::Average => {
                            if total_count > 0 {
                                let avg = total.as_f64().unwrap_or(0.0) / total_count as f64;
                                if avg == avg.floor() && avg.abs() < i64::MAX as f64 {
                                    JsonValue::Number((avg as i64).into())
                                } else {
                                    JsonValue::Number(
                                        serde_json::Number::from_f64(avg)
                                            .unwrap_or_else(|| 0.into()),
                                    )
                                }
                            } else {
                                // Go DefraDB returns 0 for average of empty/null arrays
                                JsonValue::Number(0.into())
                            }
                        }
                        AggregateType::Min | AggregateType::Max => extremum.to_integral_json(),
                    };

                    obj.insert(output_name.to_owned(), computed_value);
                }

                // Deferred cleanup: remove relation data only used for aggregation.
                // When a selection uses an alias (e.g., `books2020: book(...)`), the
                // aggregate's raw relation data ("book") must also be removed since
                // the display data is at the alias key ("books2020").
                for relation_name in &aggregate_relation_names {
                    let selected_with_same_key = select.fields.iter().any(|f| match f {
                        Requestable::Select(s) => {
                            s.field.name == *relation_name && s.field.output_name() == relation_name
                        }
                        Requestable::Field(field) => {
                            field.name == *relation_name && field.output_name() == relation_name
                        }
                        _ => false,
                    });
                    if !selected_with_same_key {
                        obj.remove(relation_name.as_str());
                    }
                }

                // Clean up extra fields from relation data that were added for aggregate filter evaluation
                // but weren't in the original selection. For example, if the selection was
                // `published { name }` but the aggregate filter needed `rating`, we need to remove
                // `rating` from each item in `published` after aggregate computation.
                for (relation_name, allowed_fields) in &selected_relation_fields {
                    if let Some(JsonValue::Array(items)) = obj.get_mut(relation_name) {
                        for item in items.iter_mut() {
                            if let JsonValue::Object(item_obj) = item {
                                // Remove fields that weren't in the original selection
                                item_obj.retain(|k, _| allowed_fields.contains(k));
                            }
                        }
                    }
                }
            }
        }

        // Apply post-aggregate filtering if needed
        // When filter uses _alias to reference computed aggregates, the SelectNode can't
        // filter during plan execution since aggregate values don't exist yet.
        // Example: filter: {_alias: {publishedCount: {_gt: 0}}}
        if let Some(ref filter) = select.filter {
            let aggregate_output_names: RapidHashSet<&str> = aggregates_info
                .iter()
                .map(|aggregate| aggregate.output_name)
                .collect();

            // Check if filter has _alias conditions referencing aggregate names
            if let Some(alias_conditions) = filter.conditions().get("_alias") {
                if let Some(alias_obj) = alias_conditions.as_object() {
                    let needs_post_filter = alias_obj
                        .keys()
                        .any(|k| aggregate_output_names.contains(k.as_str()));

                    if needs_post_filter {
                        for (alias, condition) in alias_obj {
                            validate_alias_condition(alias, condition)?;
                        }
                        let mut filter_error = None;
                        results.retain(|result| {
                            if filter_error.is_some() {
                                return false;
                            }
                            if let Some(obj) = result.as_object() {
                                // Evaluate each alias condition
                                for (alias_name, condition) in alias_obj {
                                    if let Some(value) = obj.get(alias_name) {
                                        match evaluate_alias_condition(value, condition) {
                                            Ok(true) => {}
                                            Ok(false) => return false,
                                            Err(error) => {
                                                filter_error = Some(error);
                                                return false;
                                            }
                                        }
                                    } else {
                                        // Alias field not found in result, filter it out
                                        return false;
                                    }
                                }
                            }
                            true
                        });
                        if let Some(error) = filter_error {
                            return Err(error);
                        }
                    }
                }
            }
        }

        // Apply post-aggregate ordering if needed
        // When order references aggregate aliases (e.g., order: {_alias: {total: DESC}}),
        // the OrderByNode can't sort during plan execution since values don't exist yet.
        if let Some(ref order_by) = select.order_by {
            let aggregate_output_names: RapidHashSet<&str> = aggregates_info
                .iter()
                .map(|aggregate| aggregate.output_name)
                .collect();

            let needs_post_sort = order_by.conditions.iter().any(|c| {
                c.fields.len() == 1 && aggregate_output_names.contains(c.fields[0].as_str())
            });

            if needs_post_sort {
                results.sort_by(|a, b| {
                    for condition in &order_by.conditions {
                        if condition.fields.len() != 1 {
                            continue;
                        }
                        let field = &condition.fields[0];
                        let a_val = a.as_object().and_then(|o| o.get(field));
                        let b_val = b.as_object().and_then(|o| o.get(field));
                        let ord = match (a_val, b_val) {
                            (Some(a), Some(b)) => order(a, b),
                            (Some(_), None) => std::cmp::Ordering::Greater,
                            (None, Some(_)) => std::cmp::Ordering::Less,
                            (None, None) => std::cmp::Ordering::Equal,
                        };
                        let ord =
                            if matches!(condition.direction, crate::mapper::OrderDirection::Desc) {
                                ord.reverse()
                            } else {
                                ord
                            };
                        if ord != std::cmp::Ordering::Equal {
                            return ord;
                        }
                    }
                    std::cmp::Ordering::Equal
                });
            }
        }

        // Clean up internal aggregate keys from output (keys like "__agg_published__count")
        // These are only used for looking up relation data when there's a collision with
        // a relation selection.
        if !aggregate_internal_keys.is_empty() {
            for result in &mut results {
                if let JsonValue::Object(ref mut obj) = result {
                    obj.retain(|k, _| !k.starts_with("__agg_"));
                }
            }
        }

        Ok(results)
    }
}

/// Extract a numeric value from a JSON item for aggregate computation.
///
/// Handles two cases:
/// - Inline array items: raw values like `JsonValue::Number(5)` — field_name is None
/// - Relation items: objects like `{"score": 5}` — field_name specifies which key
fn extract_numeric(item: &JsonValue, field_name: Option<&str>) -> Option<f64> {
    let val = extract_value(item, field_name)?;
    val.as_f64().or_else(|| val.as_i64().map(|n| n as f64))
}

/// The value an aggregate reads from an item: the item itself in an inline
/// array, or its `field_name` in a related object.
fn extract_value<'item>(
    item: &'item JsonValue,
    field_name: Option<&str>,
) -> Option<&'item JsonValue> {
    match field_name {
        Some(field) => item.as_object()?.get(field),
        None => Some(item),
    }
}

/// The key a per-target lookup ([`float32_relation_targets`],
/// [`blob_relation_targets`]) records a target under.
fn target_key(target: &AggregateTarget) -> String {
    format!(
        "{}.{}",
        target.host_name,
        target.field_name.as_deref().unwrap_or_default()
    )
}

struct RelationAggregate<'a> {
    output_name: &'a str,
    aggregate_type: AggregateType,
    targets: Vec<(&'a AggregateTarget, Option<Float32Sum>)>,
    float_sum: bool,
}

/// The floating arithmetic prescribed for a SUM target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Float32Sum {
    /// A field of a related collection: Go widens each value and adds in
    /// `f64`, so `4.9 + 4.5` is `9.400000095367432`.
    Widened,
    /// An inline `[Float32]` array: Go adds the `f32` values in `f32` and
    /// widens only the total, so `4.9 + 4.5` is `9.399999618530273`.
    InFloat32,
    /// A `Float64` field: whole values render as JSON integers, so the sum
    /// must add them as floats — `[2^62, 1, -2^62]` is 0 in `f64`, not 1.
    Float64,
}

/// Identify the floating sources of a relation SUM from their schema,
/// including whole Float64 values that render as integer JSON numbers.
pub(crate) fn float32_relation_targets(
    select: &Select,
    collection: &CollectionVersion,
    collections: &RapidHashMap<String, Arc<CollectionVersion>>,
) -> RapidHashMap<String, Float32Sum> {
    let by_id = |id: &str| {
        collections
            .values()
            .find(|c| c.collection_id == id || c.version_id == id)
    };
    let mut targets = RapidHashMap::new();
    for field in &select.fields {
        let Requestable::Aggregate(agg) = field else {
            continue;
        };
        if agg.aggregate_type != AggregateType::Sum {
            continue;
        }
        for target in &agg.targets {
            let Some(host) = collection.field_by_name(&target.host_name) else {
                continue;
            };
            let sum = match (&host.kind, target.field_name.as_deref()) {
                (FieldKind::ScalarArray(array), None) => match array.element_kind() {
                    ScalarKind::NillableFloat32 | ScalarKind::Float32 => {
                        Some(Float32Sum::InFloat32)
                    }
                    ScalarKind::NillableFloat64 | ScalarKind::Float64 => Some(Float32Sum::Float64),
                    _ => None,
                },
                // A per-document scalar field: the value *is* the aggregate
                // input, so a whole `Float64` still adds as a float.
                (
                    FieldKind::Scalar(
                        ScalarKind::Float32
                        | ScalarKind::NillableFloat32
                        | ScalarKind::Float64
                        | ScalarKind::NillableFloat64,
                    ),
                    None,
                ) => Some(Float32Sum::Float64),
                (kind, Some(name)) if kind.is_relation() => {
                    // An empty target id is a self-reference, as in the join planner.
                    let related = match kind.relation_collection_id() {
                        Some("") => Some(collection),
                        Some(id) => by_id(id).or_else(|| collections.get(id)).map(Arc::as_ref),
                        None => None,
                    };
                    related
                        .and_then(|related| related.field_by_name(name))
                        .and_then(|f| match f.kind {
                            FieldKind::Scalar(
                                ScalarKind::Float32 | ScalarKind::NillableFloat32,
                            ) => Some(Float32Sum::Widened),
                            FieldKind::Scalar(
                                ScalarKind::Float64 | ScalarKind::NillableFloat64,
                            ) => Some(Float32Sum::Float64),
                            _ => None,
                        })
                }
                _ => None,
            };
            if let Some(sum) = sum {
                targets.insert(target_key(target), sum);
            }
        }
    }
    targets
}

/// The aggregate targets of `select` that filter a related collection holding
/// Blobs, keyed like [`float32_relation_targets`], each mapped to the Blob field
/// names of that collection.
///
/// A relation aggregate filters rendered JSON rather than the mapping, so it
/// needs to know which of the target collection's fields are Blobs to compare
/// them by identity, as every mapping-driven filter path already does.
pub(crate) fn blob_relation_targets(
    select: &Select,
    collection: &CollectionVersion,
    collections: &RapidHashMap<String, Arc<CollectionVersion>>,
) -> RapidHashMap<String, RapidHashSet<String>> {
    let by_id = |id: &str| {
        collections
            .values()
            .find(|c| c.collection_id == id || c.version_id == id)
    };
    let mut targets = RapidHashMap::new();
    for field in &select.fields {
        let Requestable::Aggregate(agg) = field else {
            continue;
        };
        for target in &agg.targets {
            if target.filter.is_none() {
                continue;
            }
            let Some(host) = collection.field_by_name(&target.host_name) else {
                continue;
            };
            if !host.kind.is_relation() {
                continue;
            }
            // An empty target id is a self-reference, as in the join planner.
            let related = match host.kind.relation_collection_id() {
                Some("") => Some(collection),
                Some(id) => by_id(id).or_else(|| collections.get(id)).map(Arc::as_ref),
                None => None,
            };
            let Some(related) = related else {
                continue;
            };
            let blobs: RapidHashSet<String> = related
                .fields
                .iter()
                .filter(|f| f.kind.is_blob())
                .map(|f| f.name.clone())
                .collect();
            if !blobs.is_empty() {
                targets.insert(target_key(target), blobs);
            }
        }
    }
    targets
}

#[cfg(test)]
mod float32_tests {
    use std::sync::Arc;

    use rapidhash::{HashMapExt, RapidHashMap};
    use schema::{
        CType, CollectionVersion, FieldDescription, FieldKind, ScalarArrayKind, ScalarKind,
    };

    use super::{float32_relation_targets, Float32Sum};
    use crate::mapper::{Aggregate, AggregateTarget, AggregateType, Requestable, Select};

    fn field(name: &str, kind: FieldKind) -> FieldDescription {
        FieldDescription::new(name, name, kind, CType::LwwRegister)
    }

    #[test]
    fn float32_targets_pick_go_sum_for_relations_self_refs_and_arrays() {
        let books = CollectionVersion::new(
            "Book",
            "book-v1",
            "book",
            vec![field(
                "rating",
                FieldKind::Scalar(ScalarKind::NillableFloat32),
            )],
        );
        let users = CollectionVersion::new(
            "User",
            "user-v1",
            "user",
            vec![
                field("rating", FieldKind::Scalar(ScalarKind::NillableFloat32)),
                field("books", FieldKind::relation("book", true)),
                field("children", FieldKind::self_ref("", true)),
                field(
                    "scores",
                    FieldKind::ScalarArray(ScalarArrayKind::NillableFloat32Array),
                ),
            ],
        );
        let mut collections = RapidHashMap::new();
        collections.insert("Book".to_string(), Arc::new(books));
        let mut select = Select::new("User");
        select.fields.push(Requestable::Aggregate(Aggregate {
            aggregate_type: AggregateType::Sum,
            targets: vec![
                AggregateTarget::with_field("books", "rating"),
                AggregateTarget::with_field("children", "rating"),
                AggregateTarget::new("scores"),
            ],
            filter: None,
            alias: None,
        }));

        let targets = float32_relation_targets(&select, &users, &collections);

        assert_eq!(targets.get("books.rating"), Some(&Float32Sum::Widened));
        assert_eq!(targets.get("children.rating"), Some(&Float32Sum::Widened));
        assert_eq!(targets.get("scores."), Some(&Float32Sum::InFloat32));
        assert_eq!(targets.len(), 3);
    }

    #[test]
    fn mixed_sums_respect_declared_precision_even_without_float_values() {
        use crate::runner::QueryRunner;
        use crate::test_utils::MockFetcher;
        use document::Document;
        use serde_json::json;

        workers::block_on(async {
            let mut collections = crate::parse_sdl(
                "type Scores { ints: [Int] floats: [Float64] emptyFloats: [Float64] smallFloats: [Float32] }",
            )
            .unwrap();
            let collection = collections.pop().unwrap();
            let doc = Document::from_json_str(
                r#"{
                    "_docID": "bae-7b649bba-3168-5c05-827c-514c0f8d56fd",
                    "ints": [9007199254740992, 1, 1, -9007199254740992],
                    "floats": [0.5],
                    "emptyFloats": [],
                    "smallFloats": [4.9, 4.5]
                }"#,
                collection.clone(),
            )
            .unwrap();
            let fetcher = MockFetcher::new();
            fetcher.add_doc("Scores", doc);
            let runner = QueryRunner::new(fetcher, vec![collection]);

            let result = runner
                .execute_query(
                    r#"query {
                        Scores {
                            intOnly: SUM(ints: {})
                            intsFirst: SUM(ints: {}, floats: {})
                            floatsFirst: SUM(floats: {}, ints: {})
                            emptyFloat: SUM(ints: {}, emptyFloats: {})
                            withFloat32: SUM(ints: {}, smallFloats: {})
                        }
                    }"#,
                )
                .await;
            assert!(!result.has_errors(), "{:?}", result.errors);
            let result = result.data.unwrap();

            assert_eq!(
                result,
                json!({
                    "Scores": [{
                        "intOnly": 2,
                        "intsFirst": 0.5,
                        "floatsFirst": 0,
                        "emptyFloat": 0,
                        "withFloat32": 9.399999618530273,
                    }]
                }),
            );
        })
        .unwrap();
    }
}

/// Refuses a condition of a flat `_alias` block no value can be compared with,
/// so the answer is the same with and without rows.
fn validate_alias_condition(alias: &str, condition: &JsonValue) -> Result<()> {
    use crate::mapper::FilterOp;

    let logical =
        || QueryError::invalid_filter("logical operator not allowed in aggregate alias condition");
    if FilterOp::parse(alias).is_some_and(|op| op.is_logical()) {
        return Err(logical());
    }
    let conditions = condition
        .as_object()
        .ok_or_else(|| QueryError::invalid_filter("alias field condition must be object"))?;
    for (name, operand) in conditions {
        match FilterOp::parse(name) {
            Some(FilterOp::In | FilterOp::Nin) if !operand.is_array() => {
                return Err(QueryError::invalid_filter(format!("{name} requires array")));
            }
            Some(op) if op.is_logical() => return Err(logical()),
            None => {
                return Err(QueryError::invalid_filter(format!(
                    "unknown operator. Operator: {name}"
                )));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Whether `value` satisfies every operator condition in `condition`, which
/// [`validate_alias_condition`] accepted.
fn evaluate_alias_condition(value: &JsonValue, condition: &JsonValue) -> Result<bool> {
    let Some(conditions) = condition.as_object() else {
        return Ok(true);
    };
    for (name, expected) in conditions {
        let Some(op) = crate::mapper::FilterOp::parse(name) else {
            continue;
        };
        let matches = crate::mapper::eval_op(value, op, expected)?;
        if !matches {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
fn matches_alias_condition(value: &JsonValue, condition: &JsonValue) -> bool {
    evaluate_alias_condition(value, condition).expect("valid alias condition")
}

#[cfg(test)]
mod alias_order_tests {
    use serde_json::json;

    use super::{matches_alias_condition, order};

    #[test]
    #[mantra_macros::req_test("go.query.one_to_many.aggregate.alias")]
    fn membership_preserves_exact_numbers_nulls_and_errors() {
        use super::evaluate_alias_condition;

        assert!(matches_alias_condition(&json!(5.0), &json!({"_in": [5]})));
        assert!(matches_alias_condition(
            &json!(null),
            &json!({"_in": [null]})
        ));
        assert!(matches_alias_condition(&json!(null), &json!({"_nin": [5]})));
        assert!(!matches_alias_condition(
            &json!(null),
            &json!({"_nin": [null]})
        ));
        assert!(!matches_alias_condition(
            &json!(9_007_199_254_740_993i64),
            &json!({"_in": [9_007_199_254_740_992.0]})
        ));
        for (condition, message) in [
            (json!({"_in": 5}), "_in requires array"),
            (json!({"_nin": 5}), "_nin requires array"),
            (
                json!({"_gt": "high"}),
                "unexpected type. Property: condition",
            ),
        ] {
            let error = evaluate_alias_condition(&json!(5), &condition).unwrap_err();
            assert!(error.to_string().contains(message), "{error}");
        }
    }

    /// Adjacent totals above 2^53 still order exactly, which `f64` cannot.
    #[test]
    fn adjacent_totals_order_exactly() {
        let low = json!(9_007_199_254_740_992i64);
        let high = json!(9_007_199_254_740_993i64);
        assert_eq!(order(&low, &high), std::cmp::Ordering::Less);
        assert_eq!(order(&high, &low), std::cmp::Ordering::Greater);
        assert_eq!(order(&high, &high), std::cmp::Ordering::Equal);
    }

    #[test]
    fn relation_alias_order_compares_secondary_strings_before_json_escaping() {
        assert_eq!(order(&json!("a\n"), &json!("a ")), std::cmp::Ordering::Less);
        assert_eq!(
            order(&json!("a "), &json!("a\n")),
            std::cmp::Ordering::Greater
        );
    }

    /// No numeric bound admits an empty MAX, even though null sorts first.
    #[test]
    fn empty_max_alias_matches_no_numeric_range() {
        let null = json!(null);
        let zero = json!(0);
        assert!(!matches_alias_condition(&null, &json!({"_gt": 0})));
        assert!(!matches_alias_condition(&null, &json!({"_geq": 0})));
        assert!(!matches_alias_condition(&null, &json!({"_lt": 0})));
        assert!(!matches_alias_condition(&null, &json!({"_lt": 4.9})));
        assert!(!matches_alias_condition(&null, &json!({"_leq": 0})));
        assert!(!matches_alias_condition(&null, &json!({"_eq": 0})));
        assert!(matches_alias_condition(&null, &json!({"_neq": 0})));
        assert!(matches_alias_condition(
            &zero,
            &json!({"_geq": 0, "_leq": 0})
        ));
        assert!(matches_alias_condition(&zero, &json!({"_lt": 4.9})));
    }

    #[test]
    fn max_alias_preserves_comparisons_to_null() {
        let null = json!(null);
        let zero = json!(0);
        assert!(matches_alias_condition(&null, &json!({"_eq": null})));
        assert!(!matches_alias_condition(&null, &json!({"_neq": null})));
        assert!(matches_alias_condition(&zero, &json!({"_neq": null})));
        assert!(matches_alias_condition(
            &null,
            &json!({"_geq": null, "_leq": null})
        ));
        assert!(!matches_alias_condition(&null, &json!({"_gt": null})));
        assert!(!matches_alias_condition(&null, &json!({"_lt": null})));
        assert!(matches_alias_condition(&zero, &json!({"_gt": null})));
        assert!(!matches_alias_condition(&zero, &json!({"_leq": null})));
    }

    #[test]
    fn empty_max_alias_sorts_before_one_ascending() {
        assert_eq!(
            order(&json!(null), &json!(1)),
            std::cmp::Ordering::Less,
            "an empty aggregate sorts before a value"
        );
        assert_eq!(order(&json!(1), &json!(null)), std::cmp::Ordering::Greater);
        assert_eq!(order(&json!(null), &json!(null)), std::cmp::Ordering::Equal);
    }

    /// A `MAX` alias of 2^53 + 1 is above 2^53, is not equal to it, and the
    /// float spelling `9007199254740992.0` names the lower total only.
    #[test]
    fn a_relation_max_alias_compares_exactly() {
        let low = json!(9_007_199_254_740_992i64);
        let high = json!(9_007_199_254_740_993i64);
        assert!(matches_alias_condition(&high, &json!({"_gt": 0})));
        assert!(matches_alias_condition(
            &high,
            &json!({"_gt": 9_007_199_254_740_992i64})
        ));
        assert!(!matches_alias_condition(
            &low,
            &json!({"_gt": 9_007_199_254_740_992i64})
        ));
        assert!(!matches_alias_condition(
            &high,
            &json!({"_eq": 9_007_199_254_740_992i64})
        ));
        assert!(matches_alias_condition(
            &low,
            &json!({"_eq": 9_007_199_254_740_992.0f64})
        ));
    }
}
