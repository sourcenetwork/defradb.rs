//! View plan builder for non-materialized views.
//!
//! This module contains the logic for building execution plans for views
//! (collections with a QuerySource). Instead of scanning storage, views
//! parse their stored query, build a plan for it, and remap fields.

use rapidhash::{HashMapExt, RapidHashMap};
use serde_json::Value;

use crate::document::DocumentMapping;
use crate::error::{QueryError, Result};
use crate::mapper::{Requestable, Select};
use crate::plan::row_key::RowKeys;
use crate::plan::{lens_node::LensNode, view::ViewNode, SelectNode, ViewBlobsNode};
use crate::planner::cached_view_builder::order_and_limit;
use crate::planner::view_blobs::is_blob_member_json;
use crate::planner::{PlanNode, PlanResult, Planner};

impl Planner {
    /// Validate that all nested select fields exist in the target collection's schema.
    ///
    /// This catches invalid field references in view queries, e.g. querying
    /// `books { author { name } }` when `BookView` only defines `name`.
    /// In Go, this is caught by the GraphQL schema validator. In Rust, we
    /// do it here during plan building.
    pub(crate) fn validate_nested_select_fields(
        &self,
        select: &Select,
        collection: &schema::CollectionVersion,
    ) -> Result<()> {
        for requestable in &select.fields {
            if let Requestable::Select(nested) = requestable {
                let field_name = &nested.field.name;
                if field_name == "GROUP" || field_name == "_version" {
                    continue;
                }
                let field = collection.field_by_name(field_name).ok_or_else(|| {
                    QueryError::unknown_field(format!(
                        "Cannot query field \"{}\" on type \"{}\". ",
                        field_name, collection.name
                    ))
                })?;
                // Recurse into the target collection for deeper validation
                if let Some(target_id) = field.kind.relation_collection_id() {
                    if let Some(target) = self.get_collection(target_id) {
                        self.validate_nested_select_fields(nested, &target)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// A plan of `select`, a query of the view `collection`: one this node
    /// stores reads its stored output, and an `OnDemand` one runs live, as a
    /// stored one does until its first output is built.
    pub(crate) fn plan_view(
        &self,
        select: &Select,
        collection: &schema::CollectionVersion,
        query_source: &schema::QuerySource,
        keyed: bool,
    ) -> Result<PlanResult> {
        let stored = collection.view_storage.is_stored();
        if stored && !self.live_views.contains(&collection.root_id) {
            return self.build_cached_view_plan(select, collection);
        }
        self.build_view_plan(select, collection, query_source, keyed)
    }

    /// Build a plan for a non-materialized view.
    ///
    /// Instead of scanning storage (which is empty for views), this parses the
    /// stored query, builds a plan for it, and wraps it in a ViewNode that
    /// remaps fields from the source query's mapping to the view's mapping.
    /// `keyed` rows carry their row keys, for a view above that sorts by them.
    pub(crate) fn build_view_plan(
        &self,
        select: &Select,
        collection: &schema::CollectionVersion,
        query_source: &schema::QuerySource,
        keyed: bool,
    ) -> Result<PlanResult> {
        // Validate user's query fields against the view's schema types.
        // This catches references to fields that don't exist in the view's SDL,
        // e.g. circular view references where an embedded type omits a relation.
        self.validate_nested_select_fields(select, collection)?;

        let mut source_select = self.stored_select(&query_source.query)?;
        let source_collection = self.get_collection(&source_select.collection_name);
        // A lens may read bytes the query does not ask for.
        if query_source.transform.is_none() {
            let asked: Vec<&Requestable> = select.fields.iter().collect();
            crate::blob_select::leave_out_unasked_bytes(&mut source_select.fields, &asked);
        }
        let source_select = self.order_view_source(&select.collection_name, source_select);
        let source_fields_json = crate::select_decode::fields_of(&query_source.query);

        // Build the source plan
        let source_view = self
            .get_collection(&source_select.collection_name)
            .and_then(|source| Some((source.clone(), source.query.clone()?)));
        let mut source_plan_result = match &source_view {
            Some((source, query)) => {
                let keyed = keyed || source_select.order_by.is_some();
                self.plan_view(&source_select, source, query, keyed)?
            }
            None => self.plan_with_index_info(&source_select)?,
        };
        let source_mapping = source_plan_result.plan.document_map().clone();
        let mut row_keys = match keyed {
            true => Some(RowKeys::new(self.rows_by(
                collection,
                &source_select,
                &source_mapping,
            )?)),
            false => None,
        };
        let has_lens = query_source.transform.is_some() && self.lens_store.is_some();
        source_plan_result.plan =
            ViewBlobsNode::wrap(source_plan_result.plan, &source_mapping, has_lens);
        let keys = std::mem::take(&mut source_plan_result.aggregate_internal_keys);
        source_plan_result.plan =
            self.finish_view_rows(source_plan_result.plan, source_select, keys);

        // Build the target (view) mapping
        let mut target_mapping = self.build_mapping(select, collection)?;

        // Build child mappings for nested selects (relations) in the view.
        // We use the stored Select JSON inner fields because they preserve
        // the original source field names (Name) and aliases (Alias), which
        // are needed for correct field renaming during JSON filtering. The
        // view's own field has the selection's alias, if it has one.
        for field_json in source_fields_json {
            // A Blob's stored members are the reads it was asked for, not a
            // relation's fields, so they must not filter the Blob value.
            if is_blob_member_json(source_collection.as_deref(), field_json) {
                continue;
            }
            if let Some(inner_fields) = field_json.get("Fields").and_then(|v| v.as_array()) {
                let field_name = field_json
                    .get("Alias")
                    .and_then(|v| v.as_str())
                    .unwrap_or_else(|| crate::select_decode::name_of(field_json));
                if let Some(field_index) = target_mapping.first_index_of_name(field_name) {
                    target_mapping
                        .set_child_at(field_index, child_mapping_from_fields(inner_fields));
                }
            }
        }

        // Build the view plan. When a lens transform is present, the LensNode
        // converts source docs to JSON, applies the transform, and converts back
        // using target_mapping. The ViewNode then does field filtering (identity
        // mapping for scalars, nested JSON filtering for relations).
        let (effective_source, view_source_mapping): (Box<dyn PlanNode>, DocumentMapping) =
            if let Some(ref transform_cid) = query_source.transform {
                if let Some(ref lens_store) = self.lens_store {
                    let transform_id = lens::TransformId::new(transform_cid.as_str());
                    let mut lens_node = LensNode::new(
                        source_plan_result.plan,
                        source_mapping,
                        target_mapping.clone(),
                        lens_store.clone(),
                        transform_id,
                    );
                    if self.view_sources {
                        lens_node = lens_node.with_sources();
                    }
                    if let Some(keys) = row_keys.take() {
                        lens_node = lens_node.with_row_keys(keys);
                    }
                    let lens_node = Box::new(lens_node);
                    // LensNode output is in target format, so ViewNode does
                    // identity mapping (but still filters nested JSON)
                    (lens_node, target_mapping.clone())
                } else {
                    (source_plan_result.plan, source_mapping)
                }
            } else {
                (source_plan_result.plan, source_mapping)
            };

        let mut view_node = ViewNode::new(
            effective_source,
            view_source_mapping,
            target_mapping.clone(),
        );
        if let Some(keys) = row_keys {
            view_node = view_node.with_row_keys(keys);
        }
        let view_plan: Box<dyn PlanNode> = Box::new(view_node);

        // Always wrap viewNode in SelectNode (Go always has selectNode → viewNode).
        // Apply user's query-level filter if present.
        let plan: Box<dyn PlanNode> = if let Some(ref filter) = select.filter {
            Box::new(SelectNode::new(view_plan, target_mapping.clone()).with_filter(filter.clone()))
        } else {
            Box::new(SelectNode::new(view_plan, target_mapping.clone()))
        };

        let plan = order_and_limit(
            plan,
            select.order_by.as_ref(),
            select.limit.as_ref(),
            &target_mapping,
        );

        Ok(PlanResult {
            plan,
            index_scan: None,
            ordering_only_fields: Vec::new(),
            aggregate_internal_keys: RapidHashMap::new(),
            warnings: source_plan_result.warnings,
        })
    }
}

/// The mapping of a nested selection's stored fields, at every depth. A value
/// is found by its field's name or, as a nested aggregate's is, by its alias.
fn child_mapping_from_fields(fields: &[Value]) -> DocumentMapping {
    let mut mapping = DocumentMapping::new();
    for field in fields {
        let name = crate::select_decode::name_of(field);
        let alias = field.get("Alias").and_then(Value::as_str);
        let output_name = alias.unwrap_or(name);
        let index = mapping.next_index();
        mapping.add(index, output_name);
        if output_name != name && !name.is_empty() {
            mapping.add(index, name);
        }
        mapping.add_render_key(index, output_name);
        if let Some(inner) = field.get("Fields").and_then(Value::as_array) {
            mapping.set_child_at(index, child_mapping_from_fields(inner));
        }
    }
    mapping
}
