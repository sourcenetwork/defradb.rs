//! Multi-level filter path join helpers.
//!
//! Handles building join chains for deep filter paths like
//! `{author: {published: {rating: {_eq: 4.9}}}}`.

use std::collections::BTreeMap;
use std::sync::Arc;

use schema::CollectionVersion;

use crate::document::DocumentMapping;
use crate::error::{QueryError, Result};
use crate::plan::{JoinSide, ScanNode, TypeJoinMany, TypeJoinOne};
use crate::planner::PlanNode;

use super::super::builder::Planner;

impl Planner {
    /// Join filter paths, sharing one child plan for paths with the same prefix.
    pub(in crate::planner) fn apply_multi_level_filter_joins(
        &self,
        mut plan: Box<dyn PlanNode>,
        paths: &[&[String]],
        collection: &CollectionVersion,
        mut mapping: DocumentMapping,
    ) -> Result<(Box<dyn PlanNode>, DocumentMapping)> {
        let mut children: BTreeMap<&str, Vec<&[String]>> = BTreeMap::new();
        for path in paths {
            if let Some((name, remaining)) = path.split_first() {
                children.entry(name).or_default().push(remaining);
            }
        }
        for (name, remaining) in children {
            (plan, mapping) =
                self.join_filter_path_child(plan, name, &remaining, collection, mapping)?;
        }
        Ok((plan, mapping))
    }

    fn join_filter_path_child(
        &self,
        plan: Box<dyn PlanNode>,
        first_name: &str,
        remaining_paths: &[&[String]],
        start_collection: &CollectionVersion,
        mut mapping: DocumentMapping,
    ) -> Result<(Box<dyn PlanNode>, DocumentMapping)> {
        let first_field = start_collection
            .field_by_name(first_name)
            .ok_or_else(|| QueryError::unknown_field(first_name))?;

        if !first_field.kind.is_relation() {
            return Err(QueryError::execution(format!(
                "field '{}' on collection '{}' is not a relation",
                first_name, start_collection.name
            )));
        }

        let target_collection_id = first_field.kind.relation_collection_id().ok_or_else(|| {
            QueryError::internal(format!(
                "relation field '{}' has no target collection",
                first_name
            ))
        })?;

        let target_collection = if target_collection_id.is_empty() {
            Arc::new(start_collection.clone())
        } else {
            self.get_collection(target_collection_id)
                .ok_or_else(|| QueryError::collection_not_found(target_collection_id))?
        };

        // Build child scan mapping with all fields for filter evaluation
        let mut child_scan_mapping = {
            let mut m = DocumentMapping::new();
            for (i, field) in target_collection.fields.iter().enumerate() {
                m.add_schema_field(i, field);
                m.add_render_key(i, &field.name);
            }
            m
        };

        let relation_field_index = mapping.first_index_of_name(first_name).ok_or_else(|| {
            QueryError::internal(format!(
                "relation field '{}' not in parent mapping",
                first_name
            ))
        })?;

        // Build child scan
        let mut child_scan =
            ScanNode::new((*target_collection).clone(), child_scan_mapping.clone());
        if let Some(ref fetcher) = self.fetcher {
            child_scan = child_scan.with_fetcher(fetcher.clone());
        }
        let mut child_plan: Box<dyn PlanNode> = Box::new(child_scan);

        // Insert ACP permission filter for the child collection (if ACP-protected).
        child_plan = self.maybe_wrap_with_acp_filter(child_plan, &target_collection, None);

        (child_plan, child_scan_mapping) = self.apply_multi_level_filter_joins(
            child_plan,
            remaining_paths,
            &target_collection,
            child_scan_mapping,
        )?;

        // Set child mapping in parent
        mapping.set_child_at(relation_field_index, child_scan_mapping.clone());

        // Find the other side of the relation
        let target_relation_field = if let Some(rel_name) = &first_field.relation_name {
            target_collection.field_by_relation(rel_name, &start_collection.name, first_name)
        } else {
            None
        };

        let child_relation_index = target_relation_field
            .and_then(|f| {
                target_collection
                    .fields
                    .iter()
                    .position(|tf| tf.name == f.name)
            })
            .unwrap_or(0);

        let parent_side = JoinSide::new(
            start_collection.clone(),
            first_field.clone(),
            relation_field_index,
        )?;

        let child_side = JoinSide::new(
            (*target_collection).clone(),
            target_relation_field
                .cloned()
                .unwrap_or_else(|| first_field.clone()),
            child_relation_index,
        )?;

        // Create appropriate join based on relation cardinality
        let new_plan = if first_field.kind.is_array() {
            Box::new(TypeJoinMany::new(
                plan,
                child_plan,
                parent_side,
                child_side,
                mapping.clone(),
            )?) as Box<dyn PlanNode>
        } else {
            Box::new(TypeJoinOne::new(
                plan,
                child_plan,
                parent_side,
                child_side,
                mapping.clone(),
            )) as Box<dyn PlanNode>
        };

        Ok((new_plan, mapping))
    }
}
