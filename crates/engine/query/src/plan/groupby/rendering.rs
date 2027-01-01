use rapidhash::{HashMapExt, RapidHashMap, RapidHashSet};
use serde_json::Value as JsonValue;
use std::fmt::Write;

use crate::document::{project_blob_partial, BlobRead, DocumentMapping, RenderKey};
use crate::error::{BlobRefusal, Result};
use crate::mapper::{AggregateType, OrderDirection};
use crate::plan::aggregate::{AggregateOp, Extreme, Extremum, SumOp};
use crate::planner::Doc;

use super::node::GroupByNode;
use super::types::{GroupAlias, InnerAggregateDef};

/// What rendering one group refused.
#[derive(Default)]
pub(super) struct GroupRefusals {
    refusals: Vec<BlobRefusal>,
    /// The documents and fields whose refusals are in, as two aliases may show one document.
    joined: RapidHashSet<(usize, usize)>,
}

impl GroupRefusals {
    fn extend(&mut self, refusals: impl IntoIterator<Item = BlobRefusal>) {
        self.refusals.extend(refusals);
    }

    /// Takes over what the join of `field` refused in `doc`.
    pub(super) fn join(&mut self, doc: &Doc, field: usize) {
        let mut refused = doc.refusals_of(field).peekable();
        let shown = (std::ptr::from_ref(doc) as usize, field);
        if refused.peek().is_some() && self.joined.insert(shown) {
            self.refusals.extend(refused.cloned());
        }
    }

    pub(super) fn take(&mut self) -> Vec<BlobRefusal> {
        std::mem::take(&mut self.refusals)
    }
}

/// The value `render_key` renders of `doc`, with a Blob projected as asked.
fn render_blob(render_key: &RenderKey, doc: &Doc, refusals: &mut GroupRefusals) -> JsonValue {
    let value = doc
        .get(render_key.index)
        .cloned()
        .unwrap_or(JsonValue::Null);
    match &render_key.blob {
        Some(read) => {
            let (projected, refusal) = project_blob_partial(&value, read, doc.doc_id());
            refusals.extend(refusal);
            projected
        }
        None => {
            refusals.join(doc, render_key.index);
            value
        }
    }
}

impl GroupByNode {
    /// Build a JSON array of documents for the _group field.
    ///
    /// Each alias can have its own filter, order, limit, and docID filter.
    pub(super) fn build_group_array(
        &self,
        docs: &[Doc],
        group_index: usize,
        alias: Option<&GroupAlias>,
        refusals: &mut GroupRefusals,
    ) -> Result<JsonValue> {
        let alias_filter = alias.and_then(|alias| alias.filter.as_ref());
        let alias_order = alias.and_then(|alias| alias.order.as_ref());
        let alias_limit = alias.and_then(|alias| alias.limit.as_ref());
        let alias_doc_ids = alias.and_then(|alias| alias.doc_ids.as_deref());
        // Get the child mapping for _group to determine which fields to render
        let child_mapping = self.document_mapping.child_at(group_index);
        let render_keys = if let Some(mapping) = child_mapping {
            &mapping.render_keys
        } else {
            &self.document_mapping.render_keys
        };

        let nested_group_index = child_mapping.and_then(|mapping| {
            mapping
                .render_keys
                .iter()
                .find(|rk| rk.key == "GROUP")
                .map(|rk| rk.index)
        });

        if alias_filter.is_none()
            && alias_order.is_none()
            && alias_limit.is_none()
            && alias_doc_ids.is_none()
            && self.inner_group_by_fields.is_empty()
            && nested_group_index.is_none()
        {
            return Ok(Self::render_docs_with_keys(
                docs.iter(),
                render_keys,
                self.collection_name.as_deref(),
                refusals,
            ));
        }

        let mut docs_to_render: Vec<&Doc> = if alias_filter.is_some() || alias_doc_ids.is_some() {
            let docid_idx = self
                .document_mapping
                .first_index_of_name("_docID")
                .unwrap_or(0);
            docs.iter()
                .filter(|d| {
                    if let Some(filter) = alias_filter {
                        if !filter
                            .matches(d.fields(), &self.document_mapping)
                            .unwrap_or(false)
                        {
                            return false;
                        }
                    }

                    if let Some(doc_ids) = alias_doc_ids {
                        return matches!(
                            d.fields().get(docid_idx),
                            Some(Some(JsonValue::String(id))) if doc_ids.contains(id)
                        );
                    }

                    true
                })
                .collect()
        } else {
            docs.iter().collect()
        };

        if let Some(order) = alias_order {
            docs_to_render.sort_by(|a, b| {
                for cond in &order.conditions {
                    if let Some(field_name) = cond.fields.first() {
                        if let Some(idx) = self.document_mapping.first_index_of_name(field_name) {
                            let val_a = a.get(idx);
                            let val_b = b.get(idx);
                            let cmp = Self::compare_field_values(val_a, val_b);
                            let cmp = match cond.direction {
                                OrderDirection::Asc => cmp,
                                OrderDirection::Desc => cmp.reverse(),
                            };
                            if cmp != std::cmp::Ordering::Equal {
                                return cmp;
                            }
                        }
                    }
                }
                std::cmp::Ordering::Equal
            });
        }

        if let Some(limit) = alias_limit {
            let offset = limit.offset as usize;
            let effective_limit = limit.limit.map(|l| l as usize);
            match (effective_limit, offset) {
                (Some(0), _) => {}
                (Some(l), o) => {
                    if o > 0 {
                        docs_to_render.drain(..o.min(docs_to_render.len()));
                    }
                    docs_to_render.truncate(l);
                }
                (None, o) if o > 0 => {
                    docs_to_render.drain(..o.min(docs_to_render.len()));
                }
                _ => {}
            }
        }

        // Check if we need to sub-group docs (inner groupBy)
        if !self.inner_group_by_fields.is_empty() {
            return self.build_subgrouped_array(&docs_to_render, child_mapping, refusals);
        }

        // Check if child_mapping has a nested _group that requires sub-grouping
        if let Some((mapping, inner_group_index)) = child_mapping.zip(nested_group_index) {
            // Nested _group: sub-group the docs and produce nested arrays
            return self.build_nested_group_array(
                &docs_to_render,
                mapping,
                inner_group_index,
                refusals,
            );
        }

        // Simple case: no nested _group, just render fields
        Ok(Self::render_docs_with_keys(
            docs_to_render.iter().copied(),
            render_keys,
            self.collection_name.as_deref(),
            refusals,
        ))
    }

    /// Build a sub-grouped _group array using inner_group_by_fields.
    ///
    /// Sub-groups docs by the inner groupBy fields, then for each sub-group:
    /// - Outputs the groupBy field values
    /// - Computes inner aggregates
    /// - Optionally includes an inner _group array of the remaining docs
    fn build_subgrouped_array(
        &self,
        docs: &[&Doc],
        child_mapping: Option<&DocumentMapping>,
        refusals: &mut GroupRefusals,
    ) -> Result<JsonValue> {
        // Sub-group documents by the inner groupBy field values
        let mut sub_groups: Vec<Vec<&Doc>> = Vec::new();
        let mut sub_group_map: RapidHashMap<String, usize> =
            RapidHashMap::with_capacity(docs.len().min(256));
        let mut key_buf = String::with_capacity(self.inner_group_by_fields.len() * 16);

        for doc in docs {
            self.build_group_key_for_fields(&mut key_buf, &self.inner_group_by_fields, doc);

            if let Some(&idx) = sub_group_map.get(key_buf.as_str()) {
                sub_groups[idx].push(doc);
            } else {
                let idx = sub_groups.len();
                sub_group_map.insert(key_buf.clone(), idx);
                sub_groups.push(vec![doc]);
            }
        }

        // Build JSON array: one object per sub-group
        let mut array = Vec::with_capacity(sub_groups.len());
        for sub_group_docs in &sub_groups {
            let mut obj = serde_json::Map::new();

            // Add groupBy field values from the first doc
            if let Some(first_doc) = sub_group_docs.first() {
                // Render fields from the child mapping's render keys
                if let Some(mapping) = child_mapping {
                    for render_key in &mapping.render_keys {
                        if render_key.key == "GROUP" || render_key.key == "__typename" {
                            if render_key.key == "__typename" {
                                if let Some(ref name) = self.collection_name {
                                    obj.insert(
                                        render_key.key.clone(),
                                        JsonValue::String(name.clone()),
                                    );
                                }
                            }
                            continue;
                        }
                        let value = render_blob(render_key, first_doc, refusals);
                        obj.insert(render_key.key.clone(), value);
                    }
                } else {
                    // Fallback: just render the groupBy fields
                    for field_name in &self.inner_group_by_fields {
                        if let Some(idx) = self.document_mapping.first_index_of_name(field_name) {
                            let value = first_doc.get(idx).cloned().unwrap_or(JsonValue::Null);
                            obj.insert(field_name.clone(), value);
                        }
                    }
                }
            }

            // Compute inner aggregates for this sub-group
            for agg_def in &self.inner_aggregates {
                let value = self.compute_inline_aggregate(agg_def, sub_group_docs)?;
                obj.insert(agg_def.output_key.clone(), value);
            }

            // Check if child mapping has inner _group (for deeply nested _group)
            if let Some(mapping) = child_mapping {
                if let Some(inner_group_rk) =
                    mapping.render_keys.iter().find(|rk| rk.key == "GROUP")
                {
                    let inner_child_mapping = mapping.child_at(inner_group_rk.index);
                    let inner_render_keys = if let Some(inner_mapping) = inner_child_mapping {
                        &inner_mapping.render_keys
                    } else {
                        &mapping.render_keys
                    };

                    // Apply inner _group filter
                    let inner_filtered: Vec<&Doc> =
                        if let Some(ref filter) = self.inner_group_filter {
                            sub_group_docs
                                .iter()
                                .filter(|d| {
                                    filter
                                        .matches(d.fields(), &self.document_mapping)
                                        .unwrap_or(false)
                                })
                                .copied()
                                .collect()
                        } else {
                            sub_group_docs.clone()
                        };

                    // Apply inner _group order
                    let inner_ordered: Vec<&Doc> = if let Some(ref order) = self.inner_group_order {
                        let mut sorted = inner_filtered;
                        sorted.sort_by(|a, b| {
                            for cond in &order.conditions {
                                if let Some(field_name) = cond.fields.first() {
                                    if let Some(idx) =
                                        self.document_mapping.first_index_of_name(field_name)
                                    {
                                        let cmp =
                                            Self::compare_field_values(a.get(idx), b.get(idx));
                                        let cmp = match cond.direction {
                                            OrderDirection::Asc => cmp,
                                            OrderDirection::Desc => cmp.reverse(),
                                        };
                                        if cmp != std::cmp::Ordering::Equal {
                                            return cmp;
                                        }
                                    }
                                }
                            }
                            std::cmp::Ordering::Equal
                        });
                        sorted
                    } else {
                        inner_filtered
                    };

                    let inner_array = if !self.third_level_group_by_fields.is_empty() {
                        self.build_innermost_group_array(
                            &inner_ordered,
                            inner_child_mapping,
                            refusals,
                        )?
                    } else {
                        Self::render_docs_with_keys(
                            inner_ordered.iter().copied(),
                            inner_render_keys,
                            self.collection_name.as_deref(),
                            refusals,
                        )
                    };
                    obj.insert("GROUP".to_string(), inner_array);
                }
            }

            array.push(JsonValue::Object(obj));
        }

        Ok(JsonValue::Array(array))
    }

    /// Build the innermost (3rd-level) _group array with sub-grouping and aggregates.
    ///
    /// Sub-groups documents by `third_level_group_by_fields`, computes
    /// `third_level_aggregates` per sub-group, and renders the result.
    fn build_innermost_group_array(
        &self,
        docs: &[&Doc],
        child_mapping: Option<&DocumentMapping>,
        refusals: &mut GroupRefusals,
    ) -> Result<JsonValue> {
        // Sub-group documents by the third-level groupBy fields
        let mut sub_groups: Vec<Vec<&Doc>> = Vec::new();
        let mut sub_group_map: RapidHashMap<String, usize> =
            RapidHashMap::with_capacity(docs.len().min(256));
        let mut key_buf = String::with_capacity(self.third_level_group_by_fields.len() * 16);

        for doc in docs {
            self.build_group_key_for_fields(&mut key_buf, &self.third_level_group_by_fields, doc);

            if let Some(&idx) = sub_group_map.get(key_buf.as_str()) {
                sub_groups[idx].push(doc);
            } else {
                let idx = sub_groups.len();
                sub_group_map.insert(key_buf.clone(), idx);
                sub_groups.push(vec![doc]);
            }
        }

        let render_keys = child_mapping.map(|m| &m.render_keys);

        let mut array = Vec::with_capacity(sub_groups.len());
        for sub_group_docs in &sub_groups {
            let mut obj = serde_json::Map::new();

            // Render field values from the first doc in the sub-group
            if let Some(first_doc) = sub_group_docs.first() {
                if let Some(rks) = render_keys {
                    for rk in rks {
                        if rk.key == "GROUP" || rk.key == "__typename" {
                            continue;
                        }
                        let value = render_blob(rk, first_doc, refusals);
                        obj.insert(rk.key.clone(), value);
                    }
                } else {
                    // Fallback: render groupBy fields
                    for field_name in &self.third_level_group_by_fields {
                        if let Some(idx) = self.document_mapping.first_index_of_name(field_name) {
                            let value = first_doc.get(idx).cloned().unwrap_or(JsonValue::Null);
                            obj.insert(field_name.clone(), value);
                        }
                    }
                }
            }

            // Compute 3rd-level aggregates for this sub-group
            for agg_def in &self.third_level_aggregates {
                let value = self.compute_inline_aggregate(agg_def, sub_group_docs)?;
                obj.insert(agg_def.output_key.clone(), value);
            }

            array.push(JsonValue::Object(obj));
        }

        Ok(JsonValue::Array(array))
    }

    /// Build a nested _group array by sub-grouping documents.
    ///
    /// The sub-group fields are the non-_group render_keys from the child mapping.
    /// Documents are grouped by these field values, and each sub-group produces
    /// a JSON object with the grouping field values + a `_group` array.
    fn build_nested_group_array(
        &self,
        docs: &[&Doc],
        child_mapping: &DocumentMapping,
        inner_group_index: usize,
        refusals: &mut GroupRefusals,
    ) -> Result<JsonValue> {
        // Sub-group fields: all render_keys except _group
        let sub_group_fields: Vec<_> = child_mapping
            .render_keys
            .iter()
            .filter(|rk| rk.key != "GROUP")
            .collect();

        // Sub-group documents by the sub-grouping field values
        let mut sub_groups: Vec<Vec<&Doc>> = Vec::new();
        let mut sub_group_map: RapidHashMap<String, usize> =
            RapidHashMap::with_capacity(docs.len().min(256));
        let mut key_buf = String::with_capacity(sub_group_fields.len() * 16);

        for doc in docs {
            self.build_group_key_for_render_keys(&mut key_buf, &sub_group_fields, doc);

            if let Some(&idx) = sub_group_map.get(key_buf.as_str()) {
                sub_groups[idx].push(doc);
            } else {
                let idx = sub_groups.len();
                sub_group_map.insert(key_buf.clone(), idx);
                sub_groups.push(vec![doc]);
            }
        }

        // Get the inner child mapping for the nested _group
        let inner_child_mapping = child_mapping.child_at(inner_group_index);

        // Build the JSON array: one object per sub-group
        let mut array = Vec::with_capacity(sub_groups.len());
        for sub_group_docs in &sub_groups {
            let mut obj = serde_json::Map::new();

            // Add sub-grouping field values from the first doc in the sub-group
            if let Some(first_doc) = sub_group_docs.first() {
                for field in &sub_group_fields {
                    let value = render_blob(field, first_doc, refusals);
                    obj.insert(field.key.clone(), value);
                }
            }

            // Build the inner _group array
            let inner_group_array = if let Some(inner_mapping) = inner_child_mapping {
                // Check if the inner mapping has its own nested _group (recursive)
                let inner_nested_group = inner_mapping
                    .render_keys
                    .iter()
                    .find(|rk| rk.key == "GROUP")
                    .map(|rk| rk.index);

                if let Some(inner_inner_group_index) = inner_nested_group {
                    self.build_nested_group_array(
                        sub_group_docs,
                        inner_mapping,
                        inner_inner_group_index,
                        refusals,
                    )?
                } else {
                    Self::render_docs_with_keys(
                        sub_group_docs.iter().copied(),
                        &inner_mapping.render_keys,
                        self.collection_name.as_deref(),
                        refusals,
                    )
                }
            } else {
                // No inner child mapping: render docs with all non-_group parent render keys
                Self::render_docs_with_keys(
                    sub_group_docs.iter().copied(),
                    &child_mapping.render_keys,
                    self.collection_name.as_deref(),
                    refusals,
                )
            };

            obj.insert("GROUP".to_string(), inner_group_array);

            // Compute inner aggregates for this sub-group
            for agg_def in &self.inner_aggregates {
                let value = self.compute_inline_aggregate(agg_def, sub_group_docs)?;
                obj.insert(agg_def.output_key.clone(), value);
            }

            array.push(JsonValue::Object(obj));
        }

        Ok(JsonValue::Array(array))
    }

    pub(super) fn build_group_key_for_fields(
        &self,
        buf: &mut String,
        fields: &[String],
        doc: &Doc,
    ) {
        buf.clear();
        for field_name in fields {
            if let Some(index) = self.document_mapping.first_index_of_name(field_name) {
                write!(buf, "{index}_").unwrap();
                Self::write_value_key(buf, doc.get(index));
                buf.push('_');
            }
        }
    }

    fn build_group_key_for_render_keys(
        &self,
        buf: &mut String,
        render_keys: &[&RenderKey],
        doc: &Doc,
    ) {
        buf.clear();
        for render_key in render_keys {
            write!(buf, "{}_", render_key.index).unwrap();
            Self::write_value_key(buf, doc.get(render_key.index));
            buf.push('_');
        }
    }

    /// Apply each alias's predicate to the original scan rows. Filtering the
    /// rendered GROUP would lose unselected fields and affect sibling totals.
    fn compute_inline_aggregate(
        &self,
        agg_def: &InnerAggregateDef,
        docs: &[&Doc],
    ) -> Result<JsonValue> {
        let mut members = docs
            .iter()
            .copied()
            .filter(|doc| !doc.hidden)
            .filter_map(|doc| {
                let Some(filter) = &agg_def.filter else {
                    return Some(Ok(doc));
                };
                filter
                    .matches(doc.fields(), &self.document_mapping)
                    .map(|matched| matched.then_some(doc))
                    .transpose()
            });
        Ok(match agg_def.aggregate_type {
            AggregateType::Count => {
                JsonValue::from(members.try_fold(0_u64, |n, doc| doc.map(|_| n + 1))?)
            }
            AggregateType::Sum => {
                let mut sum = SumOp::init_accumulator_as(agg_def.float);
                for doc in members {
                    SumOp::accumulate(&mut sum, doc?.get(agg_def.field_index));
                }
                SumOp::finalize(&sum)
            }
            AggregateType::Average => {
                let mut sum = 0.0;
                let mut count = 0usize;
                for doc in members {
                    if let Some(value) = doc?.get(agg_def.field_index).and_then(JsonValue::as_f64) {
                        sum += value;
                        count += 1;
                    }
                }
                let avg = if count == 0 { 0.0 } else { sum / count as f64 };
                serde_json::Number::from_f64(avg)
                    .map(JsonValue::Number)
                    .unwrap_or_else(|| JsonValue::Number(serde_json::Number::from(0)))
            }
            AggregateType::Min | AggregateType::Max => {
                let direction = if matches!(agg_def.aggregate_type, AggregateType::Min) {
                    Extreme::Min
                } else {
                    Extreme::Max
                };
                let mut extreme = Extremum::new(direction);
                for doc in members {
                    if let Some(value) = doc?.get(agg_def.field_index) {
                        extreme.offer(value);
                    }
                }
                extreme.to_json()
            }
        })
    }

    /// Render a list of documents to a JSON array using the given render keys.
    pub(super) fn render_docs_with_keys<'a>(
        docs: impl IntoIterator<Item = &'a Doc>,
        render_keys: &[crate::document::RenderKey],
        type_name: Option<&str>,
        refusals: &mut GroupRefusals,
    ) -> JsonValue {
        enum PreparedValueSource {
            Field(usize),
            Static(JsonValue),
        }

        struct PreparedRenderField {
            key: String,
            source: PreparedValueSource,
            blob: Option<BlobRead>,
        }

        let docs = docs.into_iter();
        let mut array = Vec::with_capacity(docs.size_hint().0);

        let mut prepared_fields: Vec<PreparedRenderField> = Vec::with_capacity(render_keys.len());
        for render_key in render_keys {
            if render_key.key == "GROUP" {
                continue;
            }

            let source = if render_key.key == "__typename" {
                if let Some(name) = type_name {
                    PreparedValueSource::Static(JsonValue::String(name.to_owned()))
                } else {
                    PreparedValueSource::Field(render_key.index)
                }
            } else {
                PreparedValueSource::Field(render_key.index)
            };

            let blob = render_key.blob.clone();
            if let Some(existing_field) = prepared_fields
                .iter_mut()
                .find(|field| field.key == render_key.key)
            {
                existing_field.source = source;
                existing_field.blob = blob;
            } else {
                prepared_fields.push(PreparedRenderField {
                    key: render_key.key.clone(),
                    source,
                    blob,
                });
            }
        }

        prepared_fields.sort_by(|left, right| left.key.cmp(&right.key));

        let mut template = serde_json::Map::new();
        for field in &prepared_fields {
            template.insert(field.key.clone(), JsonValue::Null);
        }

        for doc in docs {
            let mut obj = template.clone();
            for (value_slot, field) in obj.values_mut().zip(&prepared_fields) {
                let value = match &field.source {
                    PreparedValueSource::Field(index) => {
                        if field.blob.is_none() {
                            refusals.join(doc, *index);
                        }
                        doc.get(*index).cloned().unwrap_or(JsonValue::Null)
                    }
                    PreparedValueSource::Static(value) => value.clone(),
                };
                *value_slot = match &field.blob {
                    Some(read) => {
                        let (projected, refusal) = project_blob_partial(&value, read, doc.doc_id());
                        refusals.extend(refusal);
                        projected
                    }
                    None => value,
                };
            }
            array.push(JsonValue::Object(obj));
        }
        JsonValue::Array(array)
    }
}

#[cfg(test)]
mod tests {
    use super::super::node::GroupByNode;
    use super::super::types::InnerAggregateDef;
    use crate::doc::Doc;
    use crate::document::DocumentMapping;
    use crate::mapper::AggregateType;
    use serde_json::{json, Value};

    /// A source the renderer never pulls from.
    struct EmptySource {
        mapping: DocumentMapping,
        doc: Doc,
    }

    #[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
    #[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
    impl crate::planner::PlanNode for EmptySource {
        async fn init(&mut self) -> crate::error::Result<()> {
            Ok(())
        }
        async fn start(&mut self) -> crate::error::Result<()> {
            Ok(())
        }
        async fn next(&mut self) -> crate::error::Result<bool> {
            Ok(false)
        }
        fn value(&self) -> &Doc {
            &self.doc
        }
        async fn close(&mut self) -> crate::error::Result<()> {
            Ok(())
        }
        fn source(&self) -> Option<&dyn crate::planner::PlanNode> {
            None
        }
        fn document_map(&self) -> &DocumentMapping {
            &self.mapping
        }
        fn kind(&self) -> &'static str {
            "empty"
        }
    }

    /// `SUM(GROUP: {field: COUNT})` beside `GROUP { COUNT: age }`: the inline
    /// sum reads the physical Float `COUNT` column, so its subtotal must add as
    /// a float even though the child alias names the Int `age`.
    ///
    /// Two docs with age 0 (Float `COUNT` 2^53 and 1) and one with age 1 (1).
    /// The subtotals render `9007199254740992` and `1`; an outer sum that took
    /// them as integers would answer `9007199254740993` instead.
    #[test]
    fn nested_sum_uses_physical_float_precision_at_both_levels() {
        const TWO_POW_53: i64 = 9_007_199_254_740_992;

        // The scan order: `COUNT` (Float) then `age` (Int), which is the order
        // the planner gives them.
        let count_index = 0;
        let age_index = 1;
        let mut mapping = DocumentMapping::new();
        mapping.add(count_index, "COUNT");
        mapping.add(age_index, "age");
        // The child `_group` renders both, `COUNT` renamed from `age`.
        mapping.add_render_key(count_index, "COUNT");
        mapping.add_render_key(age_index, "age");

        let doc = |count: Value, age: i64| {
            let mut doc = Doc::new(2);
            doc.set(count_index, count);
            doc.set(age_index, json!(age));
            doc
        };
        let docs = vec![
            doc(json!(TWO_POW_53), 0),
            doc(json!(1), 0),
            doc(json!(1), 1),
        ];

        // A source that yields nothing: this test drives the renderer directly.
        let source: Box<dyn crate::planner::PlanNode> = Box::new(EmptySource {
            mapping: DocumentMapping::new(),
            doc: Doc::default(),
        });
        let node = GroupByNode::new(
            source,
            crate::mapper::GroupBy {
                fields: vec!["age".to_string()],
            },
            mapping,
        )
        .with_inner_group_by_fields(vec!["age".to_string()])
        .with_inner_aggregates(vec![InnerAggregateDef {
            aggregate_type: AggregateType::Sum,
            output_key: "SUM".to_string(),
            // The rendered value the inline sum reads.
            field_index: count_index,
            // The physical field decides: Float `COUNT`.
            float: true,
            filter: None,
        }]);

        let rendered = node
            .build_group_array(&docs, 0, None, &mut super::GroupRefusals::default())
            .unwrap();
        let groups = rendered.as_array().expect("an array of groups");
        assert_eq!(groups.len(), 2, "one group per age");
        // The exact JSON value, not a rounded float comparison: an integer
        // accumulation would carry `2^53 + 1` and the first subtotal would
        // disagree with what the Float producer wrote.
        let subtotal = |group: &Value| group.get("SUM").cloned().expect("a subtotal");
        assert_eq!(subtotal(&groups[0]), json!(TWO_POW_53));
        assert_eq!(subtotal(&groups[1]), json!(1));

        // The outer node consumes exactly these rendered subtotals, with the
        // precision the classifier hands it: as a Float sum it rounds, as an
        // integer sum it would carry `2^53 + 1`.
        use crate::plan::aggregate::{AggregateOp, SumOp};
        let outer = |float: bool| {
            let mut acc = <SumOp as AggregateOp>::init_accumulator_as(float);
            for group in groups {
                <SumOp as AggregateOp>::accumulate_from_group(
                    &mut acc,
                    std::iter::once(group),
                    "SUM",
                    None,
                );
            }
            <SumOp as AggregateOp>::finalize(&acc)
        };
        assert_eq!(
            outer(true),
            json!(TWO_POW_53),
            "the outer sum takes the producer's float precision"
        );
        assert_eq!(
            outer(false),
            json!(TWO_POW_53 + 1),
            "an integer outer sum would carry 2^53 + 1"
        );
    }
}
