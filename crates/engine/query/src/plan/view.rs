//! ViewNode for querying non-materialized views
//!
//! A view executes its underlying query and remaps the source document fields
//! to the view's own document mapping.

use async_trait::async_trait;
use rapidhash::{HashMapExt, RapidHashMap};
use serde_json::Value as JsonValue;

use crate::document::DocumentMapping;
use crate::error::{QueryError, Result};
use crate::mapper::{Limit, Requestable, Select};
use crate::planner::{Doc, ExecInfo, PlanNode};

/// Applies the stored view query's nested relation limits to its source rows.
///
/// The normal query runner applies nested relation limits after relation
/// aggregates run. A view's source query is executed inside the view node, so
/// those limits must be applied before the source is handed to a lens or
/// mapped into the view's output.
pub(crate) struct ViewSourceLimitsNode {
    source: Box<dyn PlanNode>,
    document_mapping: DocumentMapping,
    relations: Vec<RelationLimit>,
    current_doc: Doc,
}

struct RelationLimit {
    index: usize,
    limit: Option<Limit>,
    children: Vec<JsonRelationLimit>,
}

struct JsonRelationLimit {
    output_name: String,
    limit: Option<Limit>,
    children: Vec<JsonRelationLimit>,
}

impl ViewSourceLimitsNode {
    pub(crate) fn wrap(
        source: Box<dyn PlanNode>,
        document_mapping: &DocumentMapping,
        select: &Select,
    ) -> Box<dyn PlanNode> {
        let relations = select
            .fields
            .iter()
            .filter_map(|requestable| {
                let Requestable::Select(nested) = requestable else {
                    return None;
                };
                let children = json_relation_limits(&nested.fields);
                if nested.limit.is_none() && children.is_empty() {
                    return None;
                }
                let index = document_mapping
                    .try_find_index_from_render_key(nested.field.output_name())
                    .or_else(|| document_mapping.first_index_of_name(&nested.field.name))?;
                let limit = if nested.field.name == "GROUP" {
                    None
                } else {
                    nested.limit.clone()
                };
                Some(RelationLimit {
                    index,
                    limit,
                    children,
                })
            })
            .collect::<Vec<_>>();
        if relations.is_empty() {
            return source;
        }
        Box::new(Self {
            source,
            document_mapping: document_mapping.clone(),
            relations,
            current_doc: Doc::default(),
        })
    }
}

fn json_relation_limits(fields: &[Requestable]) -> Vec<JsonRelationLimit> {
    fields
        .iter()
        .filter_map(|requestable| {
            let Requestable::Select(nested) = requestable else {
                return None;
            };
            let children = json_relation_limits(&nested.fields);
            if nested.limit.is_none() && children.is_empty() {
                return None;
            }
            Some(JsonRelationLimit {
                output_name: nested.field.output_name().to_string(),
                limit: nested.limit.clone(),
                children,
            })
        })
        .collect()
}

fn apply_relation_limit(
    value: &mut JsonValue,
    limit: &Option<Limit>,
    children: &[JsonRelationLimit],
) {
    match value {
        JsonValue::Object(object) => apply_child_limits(object, children),
        JsonValue::Array(items) => {
            for item in items.iter_mut() {
                if let Some(object) = item.as_object_mut() {
                    apply_child_limits(object, children);
                }
            }
            let Some(limit) = limit else {
                return;
            };
            let offset = usize::try_from(limit.offset)
                .unwrap_or(usize::MAX)
                .min(items.len());
            items.drain(..offset);
            if let Some(limit) = limit.limit.filter(|limit| *limit > 0) {
                items.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
            }
        }
        _ => {}
    }
}

fn apply_child_limits(
    object: &mut serde_json::Map<String, JsonValue>,
    children: &[JsonRelationLimit],
) {
    for child in children {
        if let Some(child_value) = object.get_mut(&child.output_name) {
            apply_relation_limit(child_value, &child.limit, &child.children);
        }
    }
}

/// ViewNode wraps a source plan node and converts documents between mappings.
///
/// Non-materialized views don't store data - they execute the underlying query
/// on-demand and remap the result fields to the view's schema.
pub struct ViewNode {
    source: Box<dyn PlanNode>,
    projection: Vec<Projection>,
    target_mapping: DocumentMapping,
    current_doc: Doc,
}

struct Projection {
    source: usize,
    target: usize,
    scalar: Option<schema::ScalarKind>,
}

impl ViewNode {
    /// A lens already writes into target slots. Otherwise, resolve the
    /// stored query's aliases once, independently of the reader's aliases.
    pub fn new(
        source: Box<dyn PlanNode>,
        source_mapping: Option<&DocumentMapping>,
        target_mapping: DocumentMapping,
        collection: &schema::CollectionVersion,
    ) -> Self {
        let mut projection = Vec::with_capacity(target_mapping.next_index());
        for (name, targets) in target_mapping.indexes_by_name_iter() {
            let scalar = collection
                .field_by_name(name)
                .and_then(|f| f.kind.as_scalar());
            let input = if let Some(mapping) = source_mapping {
                let Some(index) = mapping.try_find_index_from_render_key(name).or_else(|| {
                    mapping
                        .first_index_of_name(name)
                        .filter(|index| !mapping.render_keys.iter().any(|key| key.index == *index))
                }) else {
                    continue;
                };
                Some(index)
            } else {
                None
            };
            for &target in targets {
                projection.push(Projection {
                    source: input.unwrap_or(target),
                    target,
                    scalar,
                });
            }
        }
        Self {
            source,
            projection,
            target_mapping,
            current_doc: Doc::default(),
        }
    }
}

// Validate JSON representation, not the source declaration: a transform
// can change the type, and a later source migration can change it again.
fn check_scalar(kind: schema::ScalarKind, value: &JsonValue) -> bool {
    let kind = schema::FieldKind::Scalar(kind);
    if value.is_null() {
        kind.is_nillable()
    } else {
        kind.accepts_filter_value(value)
    }
}

/// Build a rename map from source field name → target render key name.
///
/// The child mapping stores both the underlying field name (in indexes_by_name)
/// and the render key name (which may be an alias). For example, a field with
/// `fullName: name` has underlying name "name" and render key "fullName". A
/// source object may key the value by either name, so both map to the render
/// key; a render key is never displaced by another field's underlying name.
fn build_field_rename_map(child_mapping: &DocumentMapping) -> RapidHashMap<String, String> {
    let mut rename_map = RapidHashMap::new();
    for rk in &child_mapping.render_keys {
        rename_map.insert(rk.key.clone(), rk.key.clone());
    }
    for rk in &child_mapping.render_keys {
        for (name, indexes) in child_mapping.indexes_by_name_iter() {
            if indexes.contains(&rk.index) {
                rename_map
                    .entry(name.to_string())
                    .or_insert_with(|| rk.key.clone());
            }
        }
    }
    rename_map
}

/// Filter a JSON value to only include fields defined in the target child mapping.
///
/// When a view's source query fetches ALL fields for nested relations (e.g. books),
/// we need to strip fields not defined in the view schema and rename aliased fields.
fn filter_nested_json(
    value: &JsonValue,
    target_map: &DocumentMapping,
    target_index: usize,
) -> JsonValue {
    let child_mapping = match target_map.child_at(target_index) {
        Some(cm) => cm,
        None => return value.clone(),
    };

    let rename_map = build_field_rename_map(child_mapping);

    if rename_map.is_empty() {
        return value.clone();
    }

    match value {
        JsonValue::Array(arr) => {
            let filtered: Vec<JsonValue> = arr
                .iter()
                .map(|item| filter_json_object(item, &rename_map, child_mapping))
                .collect();
            JsonValue::Array(filtered)
        }
        JsonValue::Object(_) => filter_json_object(value, &rename_map, child_mapping),
        _ => value.clone(),
    }
}

/// Filter a JSON object: keep only mapped fields, rename aliased ones, recurse into nested.
fn filter_json_object(
    value: &JsonValue,
    rename_map: &RapidHashMap<String, String>,
    child_mapping: &DocumentMapping,
) -> JsonValue {
    match value {
        JsonValue::Object(obj) => {
            let mut filtered = serde_json::Map::new();
            for (key, val) in obj {
                if let Some(output_name) = rename_map.get(key.as_str()) {
                    if key != output_name && obj.contains_key(output_name) {
                        continue;
                    }
                    // Check for deeper nested child mappings
                    if let Some(field_index) =
                        child_mapping.try_find_index_from_render_key(output_name)
                    {
                        let nested_val = filter_nested_json(val, child_mapping, field_index);
                        filtered.insert(output_name.clone(), nested_val);
                    } else {
                        filtered.insert(output_name.clone(), val.clone());
                    }
                }
            }
            JsonValue::Object(filtered)
        }
        _ => value.clone(),
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl PlanNode for ViewNode {
    async fn init(&mut self) -> Result<()> {
        self.source.init().await
    }

    async fn start(&mut self) -> Result<()> {
        self.source.start().await
    }

    async fn next(&mut self) -> Result<bool> {
        let has_next = self.source.next().await?;
        if has_next {
            let row = self.source.value();
            let mut dst = Doc::new(self.target_mapping.next_index());
            for field in &self.projection {
                let Some(Some(value)) = row.fields().get(field.source) else {
                    continue;
                };
                if let Some(kind) = field.scalar {
                    if !check_scalar(kind, value) {
                        let name = self
                            .target_mapping
                            .try_find_name_from_index(field.target)
                            .expect("projection built from named target slots");
                        return Err(QueryError::execution(format!(
                            "view field '{name}' expects {}",
                            schema::FieldKind::Scalar(kind).graphql_type_name()
                        )));
                    }
                }
                dst.set(
                    field.target,
                    filter_nested_json(value, &self.target_mapping, field.target),
                );
            }
            self.current_doc = dst;
        }
        Ok(has_next)
    }

    fn value(&self) -> &Doc {
        &self.current_doc
    }

    fn take_value(&mut self) -> Doc {
        std::mem::take(&mut self.current_doc)
    }

    async fn close(&mut self) -> Result<()> {
        self.source.close().await
    }

    fn source(&self) -> Option<&dyn PlanNode> {
        Some(self.source.as_ref())
    }

    fn document_map(&self) -> &DocumentMapping {
        &self.target_mapping
    }

    fn kind(&self) -> &'static str {
        "viewNode"
    }

    fn explain_inner(&self) -> serde_json::Value {
        let child_explain = self.source.explain();
        // Wrap the inner source plan in selectTopNode (Go's view pipeline convention).
        // If source is a lensNode, it handles the wrapping instead.
        if self.source.kind() == "lensNode" {
            let mut obj = serde_json::Map::new();
            if let Some(child_obj) = child_explain.as_object() {
                for (key, value) in child_obj {
                    obj.insert(key.clone(), value.clone());
                }
            }
            serde_json::Value::Object(obj)
        } else {
            serde_json::json!({ "selectTopNode": child_explain })
        }
    }

    fn explain_debug_inner(&self) -> serde_json::Value {
        let child_explain = self.source.explain_debug();
        if self.source.kind() == "lensNode" {
            let mut obj = serde_json::Map::new();
            if let Some(child_obj) = child_explain.as_object() {
                for (key, value) in child_obj {
                    obj.insert(key.clone(), value.clone());
                }
            }
            serde_json::Value::Object(obj)
        } else {
            serde_json::json!({ "selectTopNode": child_explain })
        }
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl PlanNode for ViewSourceLimitsNode {
    async fn init(&mut self) -> Result<()> {
        self.source.init().await
    }

    async fn start(&mut self) -> Result<()> {
        self.source.start().await
    }

    async fn next(&mut self) -> Result<bool> {
        if !self.source.next().await? {
            return Ok(false);
        }
        let mut doc = self.source.value().deep_clone();
        for relation in &self.relations {
            if let Some(mut value) = doc.get(relation.index).cloned() {
                apply_relation_limit(&mut value, &relation.limit, &relation.children);
                doc.set(relation.index, value);
            }
        }
        self.current_doc = doc;
        Ok(true)
    }

    fn value(&self) -> &Doc {
        &self.current_doc
    }

    async fn close(&mut self) -> Result<()> {
        self.source.close().await
    }

    fn source(&self) -> Option<&dyn PlanNode> {
        Some(self.source.as_ref())
    }

    fn document_map(&self) -> &DocumentMapping {
        &self.document_mapping
    }

    fn kind(&self) -> &'static str {
        self.source.kind()
    }

    fn explain(&self) -> JsonValue {
        self.source.explain()
    }

    fn explain_debug(&self) -> JsonValue {
        self.source.explain_debug()
    }

    fn explain_execute(&self) -> JsonValue {
        self.source.explain_execute()
    }

    fn exec_info(&self) -> ExecInfo {
        self.source.exec_info()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn aliased_title_mapping() -> DocumentMapping {
        let mut mapping = DocumentMapping::new();
        mapping.add(0, "display");
        mapping.add(0, "title");
        mapping.add_render_key(0, "display");
        mapping
    }

    #[test]
    fn nested_value_keyed_by_underlying_name_is_renamed() {
        let mapping = aliased_title_mapping();
        let filtered = filter_json_object(
            &json!({ "title": "A" }),
            &build_field_rename_map(&mapping),
            &mapping,
        );
        assert_eq!(filtered, json!({ "display": "A" }));
    }

    #[test]
    fn nested_value_keyed_by_render_key_wins() {
        let mapping = aliased_title_mapping();
        let filtered = filter_json_object(
            &json!({ "title": "old", "display": "A" }),
            &build_field_rename_map(&mapping),
            &mapping,
        );
        assert_eq!(filtered, json!({ "display": "A" }));
    }

    #[test]
    fn relation_limit_reaches_through_a_to_one_object() {
        let mut value = json!({ "books": [{ "title": "A" }, { "title": "B" }] });
        let children = vec![JsonRelationLimit {
            output_name: "books".to_string(),
            limit: Some(Limit {
                limit: Some(1),
                offset: 0,
            }),
            children: Vec::new(),
        }];
        apply_relation_limit(&mut value, &None, &children);
        assert_eq!(value, json!({ "books": [{ "title": "A" }] }));
    }
}
