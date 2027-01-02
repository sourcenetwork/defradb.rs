//! Which `@function` fields a read computes.
//!
//! A function field runs its transform only for a request that references
//! it: one that selects it (under any alias), filters, orders, groups or
//! aggregates on it. A read no request scoped computes none.

use std::sync::Arc;

use rapidhash::{HashSetExt, RapidHashSet};
use serde_json::{Map, Value as JsonValue};

use crate::mapper::{Aggregate, Filter, OrderBy, Requestable, Select};

/// The function fields a read computes.
#[derive(Clone, Debug, Default)]
pub enum FunctionFields {
    /// None: a read that no request scoped, such as a write's own reads.
    #[default]
    None,
    /// Those whose names the request mentions anywhere: in a selection, a
    /// filter, an order, a grouping or an aggregate, of any collection it
    /// reads. A field of another collection with the same name counts too.
    Named(Arc<RapidHashSet<String>>),
}

impl FunctionFields {
    /// Whether a read computes the function field `name`.
    pub fn computes(&self, name: &str) -> bool {
        match self {
            Self::None => false,
            Self::Named(names) => names.contains(name),
        }
    }

    /// The names `fields` lists.
    pub fn named<I, N>(fields: I) -> Self
    where
        I: IntoIterator<Item = N>,
        N: Into<String>,
    {
        let names: RapidHashSet<String> = fields.into_iter().map(Into::into).collect();
        if names.is_empty() {
            Self::None
        } else {
            Self::Named(Arc::new(names))
        }
    }

    /// The names `select` mentions, its nested selects included.
    pub fn of_select(select: &Select) -> Self {
        let mut names = RapidHashSet::new();
        collect_select(select, &mut names);
        Self::named(names)
    }

    /// Every collection `select` reads, its nested selects included: a view's
    /// source query is walked from each of them, not from the root alone.
    pub fn targets(select: &Select) -> impl Iterator<Item = String> + '_ {
        fn walk(select: &Select, names: &mut Vec<String>) {
            names.push(select.collection_name.clone());
            for field in &select.fields {
                if let Requestable::Select(nested) = field {
                    walk(nested, names);
                }
            }
        }
        let mut names = Vec::new();
        walk(select, &mut names);
        names.into_iter()
    }

    /// The names `filter` mentions, through relations and logical operators.
    pub fn of_filter(filter: Option<&Filter>) -> Self {
        let mut names = RapidHashSet::new();
        if let Some(filter) = filter {
            collect_conditions(filter.conditions(), &mut names);
        }
        Self::named(names)
    }

    /// The names a view's stored source query references in its selections,
    /// filter, order and grouping. Filter literals are values, not fields.
    pub fn of_source(query: &JsonValue) -> Self {
        let mut names = RapidHashSet::new();
        collect_source_select(query, &mut names);
        Self::named(names)
    }

    /// The names this scope lists.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        match self {
            Self::Named(names) => Some(names.iter().map(String::as_str)),
            Self::None => None,
        }
        .into_iter()
        .flatten()
    }

    /// Both scopes' fields.
    pub fn and(self, other: Self) -> Self {
        match (self, other) {
            (Self::None, other) | (other, Self::None) => other,
            (Self::Named(left), Self::Named(right)) => {
                Self::named(left.iter().chain(right.iter()).cloned())
            }
        }
    }
}

fn collect_select(select: &Select, names: &mut RapidHashSet<String>) {
    names.insert(select.field.name.clone());
    if let Some(filter) = &select.filter {
        collect_conditions(filter.conditions(), names);
    }
    collect_order(select.order_by.as_ref(), names);
    if let Some(group_by) = &select.group_by {
        names.extend(group_by.fields.iter().cloned());
    }
    // A `_join` matches the parent's field against the target's, so both are
    // references: the parent's is read with the parent, the target's with
    // every target document the join indexes.
    if let Some(join) = &select.general_join {
        for (parent_field, target_field) in &join.on {
            names.insert(parent_field.clone());
            names.insert(target_field.clone());
        }
    }
    collect_requestables(&select.fields, names);
}

/// The names a response selection mentions.
pub(crate) fn collect_requestables(fields: &[Requestable], names: &mut RapidHashSet<String>) {
    for field in fields {
        match field {
            Requestable::Field(field) => {
                names.insert(field.name.clone());
            }
            Requestable::Blob(blob) => {
                names.insert(blob.field.name.clone());
            }
            Requestable::Select(select) => collect_select(select, names),
            Requestable::Aggregate(aggregate) => collect_aggregate(aggregate, names),
            Requestable::Similarity(similarity) => {
                names.insert(similarity.target_field.clone());
            }
            Requestable::FullTextSearch(search) => {
                names.extend(search.target_fields.iter().cloned());
            }
        }
    }
}

fn collect_aggregate(aggregate: &Aggregate, names: &mut RapidHashSet<String>) {
    if let Some(filter) = &aggregate.filter {
        collect_conditions(filter.conditions(), names);
    }
    for target in &aggregate.targets {
        names.insert(target.host_name.clone());
        names.extend(target.field_name.iter().cloned());
        if let Some(filter) = &target.filter {
            collect_conditions(filter.conditions(), names);
        }
        collect_order(target.order.as_ref(), names);
        if let Some(group_by) = &target.group_by {
            names.extend(group_by.fields.iter().cloned());
        }
    }
}

fn collect_order(order: Option<&OrderBy>, names: &mut RapidHashSet<String>) {
    for condition in order.iter().flat_map(|order| &order.conditions) {
        names.extend(condition.fields.iter().cloned());
    }
}

/// Every key of a filter, at every depth: operator keys are collected too,
/// and no function field is named like one.
fn collect_conditions(conditions: &Map<String, JsonValue>, names: &mut RapidHashSet<String>) {
    for (key, value) in conditions {
        names.insert(key.clone());
        collect_value(value, names);
    }
}

fn collect_value(value: &JsonValue, names: &mut RapidHashSet<String>) {
    match value {
        JsonValue::Object(object) => collect_conditions(object, names),
        JsonValue::Array(items) => items.iter().for_each(|item| collect_value(item, names)),
        _ => {}
    }
}

fn collect_source_select(select: &JsonValue, names: &mut RapidHashSet<String>) {
    let Some(select) = select.as_object() else {
        return;
    };
    if let Some(fields) = select.get("Fields").and_then(JsonValue::as_array) {
        for field in fields {
            collect_source_requestable(field, names);
        }
    }
    if let Some(filter) = select.get("Filter") {
        collect_source_filter(filter, names);
    }
    if let Some(order) = select.get("OrderBy") {
        collect_source_order(order, names);
    }
    if let Some(group_by) = select.get("GroupBy") {
        collect_source_group(group_by, names);
    }
}

fn collect_source_requestable(field: &JsonValue, names: &mut RapidHashSet<String>) {
    let Some(field) = field.as_object() else {
        return;
    };
    if let Some(name) = field.get("Name").and_then(JsonValue::as_str) {
        names.insert(name.to_string());
    }
    if field.contains_key("Fields") {
        collect_source_select(&JsonValue::Object(field.clone()), names);
    }
    if let Some(targets) = field.get("Targets").and_then(JsonValue::as_array) {
        for target in targets {
            let Some(target) = target.as_object() else {
                continue;
            };
            for key in ["HostName", "ChildName"] {
                if let Some(name) = target.get(key).and_then(JsonValue::as_str) {
                    names.insert(name.to_string());
                }
            }
            if let Some(filter) = target.get("Filter") {
                collect_source_filter(filter, names);
            }
            if let Some(order) = target.get("OrderBy") {
                collect_source_order(order, names);
            }
            if let Some(group_by) = target.get("GroupBy") {
                collect_source_group(group_by, names);
            }
        }
    }
}

fn collect_source_filter(filter: &JsonValue, names: &mut RapidHashSet<String>) {
    if filter.is_null() {
        return;
    }
    if let Some(conditions) = filter.get("Conditions") {
        collect_source_filter(conditions, names);
    } else if let Some(conditions) = filter.as_object() {
        for (field, condition) in conditions {
            names.insert(field.clone());
            collect_source_condition(condition, names);
        }
    }
}

fn collect_source_condition(condition: &JsonValue, names: &mut RapidHashSet<String>) {
    match condition {
        JsonValue::Object(conditions) => {
            for (field, condition) in conditions {
                names.insert(field.clone());
                collect_source_condition(condition, names);
            }
        }
        JsonValue::Array(conditions) => {
            conditions
                .iter()
                .for_each(|condition| collect_source_condition(condition, names));
        }
        _ => {}
    }
}

fn collect_source_order(order: &JsonValue, names: &mut RapidHashSet<String>) {
    match order {
        JsonValue::Array(conditions) => {
            conditions
                .iter()
                .for_each(|condition| collect_source_order(condition, names));
        }
        JsonValue::Object(condition) => {
            if let Some(field) = condition.get("Field").and_then(JsonValue::as_str) {
                names.insert(field.to_string());
            }
            if let Some(fields) = condition.get("Fields") {
                collect_source_group(fields, names);
            }
            for (field, direction) in condition {
                if matches!(field.as_str(), "Field" | "Fields" | "Direction") {
                    continue;
                }
                match direction {
                    JsonValue::String(direction)
                        if direction.eq_ignore_ascii_case("ASC")
                            || direction.eq_ignore_ascii_case("DESC") =>
                    {
                        names.insert(field.clone());
                    }
                    JsonValue::Object(_) | JsonValue::Array(_) => {
                        names.insert(field.clone());
                        collect_source_order(direction, names);
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

fn collect_source_group(group_by: &JsonValue, names: &mut RapidHashSet<String>) {
    match group_by {
        JsonValue::String(field) => {
            names.insert(field.clone());
        }
        JsonValue::Array(fields) => fields
            .iter()
            .for_each(|field| collect_source_group(field, names)),
        JsonValue::Object(fields) => {
            for (field, value) in fields {
                names.insert(field.clone());
                collect_source_group(value, names);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
#[path = "function_fields_tests.rs"]
mod tests;
