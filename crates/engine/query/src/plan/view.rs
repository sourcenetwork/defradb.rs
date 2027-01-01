//! ViewNode for querying non-materialized views
//!
//! A view executes its underlying query and remaps the source document fields
//! to the view's own document mapping.

use async_trait::async_trait;
use rapidhash::{HashMapExt, RapidHashMap};
use serde_json::Value as JsonValue;

use crate::document::{project_blob_partial, BlobBytes, BlobRead, DocumentMapping};
use crate::error::Result;
use crate::mapper::{Limit, Requestable, Select};
use crate::planner::{Doc, ExecInfo, PlanNode};

/// Reads the rows of a view's source query: applies its nested relation limits and
/// gives each Blob as the query selects it.
///
/// The normal query runner does both after relation aggregates run and when it
/// renders a row. A view's source runs inside the view node, so both come before the
/// source is handed to a lens or mapped into the view's output.
pub(crate) struct ViewSourceNode {
    source: Box<dyn PlanNode>,
    document_mapping: DocumentMapping,
    relations: Vec<RelationLimit>,
    blobs: Vec<(usize, BlobRead)>,
    is_lensed: bool,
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

impl ViewSourceNode {
    pub(crate) fn wrap(
        source: Box<dyn PlanNode>,
        document_mapping: &DocumentMapping,
        select: &Select,
        is_lensed: bool,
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
        let mut blobs: Vec<(usize, BlobRead)> = Vec::new();
        for render_key in &document_mapping.render_keys {
            let Some(read) = &render_key.blob else {
                continue;
            };
            let read = match (is_lensed, &read.bytes) {
                (true, Some(BlobBytes::Slice(_))) => BlobRead {
                    hash: true,
                    size: true,
                    ..read.clone()
                },
                (true, _) => continue,
                (false, _) => read.clone(),
            };
            // The cap is the reader's: one that asks only for the hash must not meet it.
            let read = BlobRead { cap: 0, ..read };
            match blobs
                .iter_mut()
                .find(|(index, _)| *index == render_key.index)
            {
                Some((_, last)) => *last = read,
                None => blobs.push((render_key.index, read)),
            }
        }
        if relations.is_empty() && blobs.is_empty() {
            return source;
        }
        Box::new(Self {
            source,
            document_mapping: document_mapping.clone(),
            relations,
            blobs,
            is_lensed,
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
    source_mapping: DocumentMapping,
    target_mapping: DocumentMapping,
    current_doc: Doc,
}

impl ViewNode {
    pub fn new(
        source: Box<dyn PlanNode>,
        source_mapping: DocumentMapping,
        target_mapping: DocumentMapping,
    ) -> Self {
        Self {
            source,
            source_mapping,
            target_mapping,
            current_doc: Doc::default(),
        }
    }
}

/// Convert a document from one mapping to another by matching field names.
///
/// This mirrors Go's `convertBetweenMaps` in internal/planner/view.go.
fn convert_between_maps(src_map: &DocumentMapping, dst_map: &DocumentMapping, src: &Doc) -> Doc {
    let mut dst = Doc::new(dst_map.next_index());

    // Build a lookup from source index to render key name
    let mut src_render_keys_by_index = RapidHashMap::new();
    for rk in &src_map.render_keys {
        src_render_keys_by_index.insert(rk.index, rk.key.as_str());
    }

    for (underlying_name, src_indexes) in src_map.indexes_by_name_iter() {
        for &src_index in src_indexes {
            if src_index >= src.fields().len() {
                continue;
            }

            // Determine the destination field name:
            // use render key if available, otherwise the underlying name
            let dst_name = src_render_keys_by_index
                .get(&src_index)
                .copied()
                .unwrap_or(underlying_name);

            if let Some(dst_indexes) = dst_map.indexes_of_name(dst_name) {
                for &dst_index in dst_indexes {
                    if let Some(value) = &src.fields()[src_index] {
                        // Filter nested JSON values to only include fields
                        // defined in the target child mapping
                        let filtered = filter_nested_json(value, dst_map, dst_index);
                        dst.set(dst_index, filtered);
                    }
                }
            }
        }
    }

    dst.set_blob_source(src.blob_doc_id());
    for (field, refusal) in src.refused() {
        if let Some(index) = answered_at(src_map, dst_map, field) {
            dst.refuse(index, [refusal.clone()]);
        }
    }
    dst
}

/// Where `dst_map` has the value that `src_map` has at `index`.
fn answered_at(
    src_map: &DocumentMapping,
    dst_map: &DocumentMapping,
    index: usize,
) -> Option<usize> {
    let render_key = src_map.render_keys.iter().rfind(|key| key.index == index);
    let name = match render_key {
        Some(render_key) => render_key.key.as_str(),
        None => src_map.try_find_name_from_index(index)?,
    };
    dst_map.first_index_of_name(name)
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
            self.current_doc = convert_between_maps(
                &self.source_mapping,
                &self.target_mapping,
                self.source.value(),
            );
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
impl PlanNode for ViewSourceNode {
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
        for (index, read) in &self.blobs {
            let Some(value) = doc.get(*index).cloned() else {
                continue;
            };
            let (mut projected, refusal) = project_blob_partial(&value, read, doc.blob_doc_id());
            if let (Some(_), Some(members)) = (&refusal, projected.as_object_mut()) {
                // Marks the bytes as refused, so the view's own read adds no second error.
                members.entry("bytes").or_insert(JsonValue::Null);
            }
            doc.set(*index, projected);
            if self.is_lensed {
                if let Some(refusal) = refusal {
                    return Err(refusal.into());
                }
            } else {
                doc.refuse(*index, refusal);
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
