//! Aggregate relation joins.
//!
//! Handles relation-based and inline-array aggregates — creates TypeJoinMany
//! for aggregate data fetch, manages internal keys for collision handling.

use rapidhash::RapidHashMap;
use std::sync::Arc;

use schema::CollectionVersion;

use crate::document::DocumentMapping;
use crate::error::Result;
use crate::mapper::{AggregateType, Requestable, Select};
use crate::plan::{CountNode, CountSourceMeta, IndexScanNode, JoinSide, ScanNode, TypeJoinMany};
use crate::planner::PlanNode;

use super::super::builder::Planner;
use super::aggregate_join_reuse::{scan_filter, AggregateJoin};
use super::SelectionJoinInfo;

impl Planner {
    /// Handle relation-based and inline-array aggregates.
    ///
    /// Relation aggregates (e.g., `_count(books: {})`) need joins to fetch data.
    /// Inline array aggregates (e.g., `_count(favouriteIntegers: {})`) need the
    /// array field added to the render mapping so the data appears in output.
    pub(super) fn apply_aggregate_joins(
        &self,
        mut plan: Box<dyn PlanNode>,
        mapping: &mut DocumentMapping,
        mut root_keys: Option<&mut RapidHashMap<String, (String, String)>>,
        select: &Select,
        parent_collection: &CollectionVersion,
        selection_join_info: &RapidHashMap<String, SelectionJoinInfo>,
    ) -> Result<Box<dyn PlanNode>> {
        let mut aggregate_joins: Vec<AggregateJoin> = Vec::new();
        for requestable in &select.fields {
            if let Requestable::Aggregate(agg) = requestable {
                // The runner reduces the root after rendering. Ordinary nested
                // rows instead read their joined arrays by slot before rendering.
                let nested_count = root_keys.is_none()
                    && select.group_by.is_none()
                    && agg.aggregate_type == AggregateType::Count;
                let mut inputs = Vec::new();
                for target in &agg.targets {
                    // Only handle aggregates with a named target (non-empty host_name)
                    if target.host_name.is_empty() {
                        continue;
                    }

                    let relation_field_name = &target.host_name;
                    let scan_filter = scan_filter(agg.aggregate_type, target);

                    // An aggregate whose scan filter and fields an earlier aggregate's join
                    // already covers reads that join's rows, under that join's key.
                    // compute_relation_aggregates() applies its own order, limit and offset.
                    if let Some(join) = aggregate_joins
                        .iter()
                        .find(|join| join.serves(target, scan_filter.as_ref()))
                    {
                        if nested_count {
                            inputs.push((join.index, target));
                        }
                        if let (Some(keys), Some(internal_key)) =
                            (root_keys.as_deref_mut(), &join.internal_key)
                        {
                            keys.insert(
                                agg.output_name().to_string(),
                                (relation_field_name.clone(), internal_key.clone()),
                            );
                        }
                        continue;
                    }

                    // An aggregate shares the selection's join when the selection reads
                    // every child the aggregate's filter matches: same filter, no limit (an offset
                    // is applied after the aggregates read the rows).
                    // Go also shares joins between selections and aggregates targeting
                    // the same relation (e.g., books(filter: X) + _count(books: {filter: X})).
                    //
                    // A grouped target is the exception: it needs its group fields in the
                    // child scan, and a join captures the mapping by value, so a mapping
                    // edit made after the join was built would never reach it. Give it its
                    // own join instead. This diverges from Go, whose Targetable.equal
                    // ignores groupBy and silently degrades the grouped count.
                    let already_joined = target.group_by.is_none()
                        && selection_join_info
                            .get(relation_field_name.as_str())
                            .is_some_and(|info| {
                                // Filters compare as Go's Filter.equal does: an absent filter
                                // matches only an absent one, so an unfiltered aggregate never
                                // reads a filtered selection's rows. An average compares with
                                // its not-null condition, as Go appends it before matching.
                                let agg_filter_json = scan_filter.as_ref().map(|f| {
                                    serde_json::to_string(f.conditions()).unwrap_or_default()
                                });
                                !info.has_limit && info.filter_json == agg_filter_json
                            });

                    // Find the field in the parent collection
                    let relation_field = match parent_collection.field_by_name(relation_field_name)
                    {
                        Some(f) => f,
                        None => continue,
                    };

                    // Inline array fields are handled by scan_mapping setup
                    // in build_plan() — no join needed.
                    if !relation_field.kind.is_relation() {
                        if nested_count && relation_field.kind.is_array() {
                            if let Some(index) = mapping.first_index_of_name(relation_field_name) {
                                inputs.push((index, target));
                            }
                        }
                        continue;
                    }

                    // Get the target collection
                    let target_collection_id = match relation_field.kind.relation_collection_id() {
                        Some(id) => id,
                        None => continue,
                    };

                    let target_collection = if target_collection_id.is_empty() {
                        Arc::new(parent_collection.clone())
                    } else {
                        match self.get_collection(target_collection_id) {
                            Some(c) => c,
                            None => {
                                // CID lookup failed - try to find target by matching relation_name.
                                // This handles cases where the relation's collection_id CID differs
                                // from the target collection's current collection_id/version_id
                                // (e.g., circular schema definitions with set-based versioning).
                                let parent_rel_name =
                                    relation_field.relation_name.as_deref().unwrap_or("");
                                let mut found_by_relation = None;
                                if !parent_rel_name.is_empty() {
                                    for coll in self.collections.values() {
                                        if coll.name == parent_collection.name {
                                            continue;
                                        }
                                        for f in &coll.fields {
                                            if f.relation_name.as_deref() == Some(parent_rel_name) {
                                                found_by_relation = Some(coll.clone());
                                                break;
                                            }
                                        }
                                        if found_by_relation.is_some() {
                                            break;
                                        }
                                    }
                                }
                                match found_by_relation {
                                    Some(c) => c,
                                    None => continue,
                                }
                            }
                        }
                    };

                    // Get relation field index in parent collection (needed in both paths)
                    let relation_field_index = parent_collection
                        .fields
                        .iter()
                        .position(|f| f.name == *relation_field_name)
                        .unwrap_or(0);

                    // If the relation is already joined via a selection, we still need to
                    // ensure the filter fields are available in the output for post-processing.
                    // Add filter fields to the existing child mapping.
                    if already_joined {
                        if nested_count {
                            // SelectionJoinInfo describes the last selection for this name.
                            let slot = select.fields.iter().rev().find_map(|field| match field {
                                Requestable::Select(s) if s.field.name == *relation_field_name => {
                                    mapping.try_find_index_from_render_key(s.field.output_name())
                                }
                                _ => None,
                            });
                            inputs.push((slot.unwrap_or(relation_field_index), target));
                        }
                        // Add filter fields from aggregate target to existing child mapping.
                        // Always ensure render_key exists even when the field is already
                        // in the mapping (build_scan_mapping_for_join adds ALL fields but
                        // only adds render_keys for explicitly selected ones).
                        if let Some(ref filter) = target.filter {
                            for filter_field in filter.referenced_fields() {
                                if filter_field.starts_with('_') {
                                    continue;
                                }
                                if let Some(idx) = target_collection
                                    .fields
                                    .iter()
                                    .position(|f| f.name == filter_field)
                                {
                                    if let Some(child_mapping) =
                                        mapping.child_at_mut(relation_field_index)
                                    {
                                        if child_mapping
                                            .first_index_of_name(&filter_field)
                                            .is_none()
                                        {
                                            child_mapping.add(idx, &filter_field);
                                        }
                                        if !child_mapping
                                            .render_keys
                                            .iter()
                                            .any(|rk| rk.key == filter_field)
                                        {
                                            child_mapping.add_render_key(idx, &filter_field);
                                        }
                                    }
                                }
                            }
                        }
                        // Add order fields from aggregate target to existing child mapping.
                        // Always ensure render_key exists even when the field is already
                        // in the mapping (build_scan_mapping_for_join adds ALL fields but
                        // only adds render_keys for explicitly selected ones).
                        if let Some(ref order) = target.order {
                            for condition in &order.conditions {
                                if condition.fields.is_empty()
                                    || condition.fields[0].starts_with('_')
                                {
                                    continue;
                                }
                                let order_field = &condition.fields[0];
                                if let Some(idx) = target_collection
                                    .fields
                                    .iter()
                                    .position(|f| f.name == *order_field)
                                {
                                    if let Some(child_mapping) =
                                        mapping.child_at_mut(relation_field_index)
                                    {
                                        if child_mapping.first_index_of_name(order_field).is_none()
                                        {
                                            child_mapping.add(idx, order_field);
                                        }
                                        if !child_mapping
                                            .render_keys
                                            .iter()
                                            .any(|rk| rk.key == *order_field)
                                        {
                                            child_mapping.add_render_key(idx, order_field);
                                        }
                                    }
                                }
                            }
                        }
                        continue;
                    }

                    // Build a minimal child mapping for the aggregate
                    // For count, we just need to fetch the documents
                    // For sum/avg, we need the specific field
                    // For any aggregate with filter, we need the filter fields
                    let mut child_mapping = DocumentMapping::new();
                    child_mapping.add(0, "_docID");

                    // If there's a field to aggregate, add it with render_key
                    if let Some(ref field_name) = target.field_name {
                        if let Some(idx) = target_collection
                            .fields
                            .iter()
                            .position(|f| f.name == *field_name)
                        {
                            child_mapping.add(idx, field_name);
                            child_mapping.add_render_key(idx, field_name);
                        }
                    }

                    // Add fields referenced by the filter so they appear in the output
                    // for post-processing filter evaluation.
                    let mut needs_filter_join = false;
                    if let Some(filter) = &target.filter {
                        for filter_field in filter.referenced_fields() {
                            // Skip special fields
                            if filter_field.starts_with('_') {
                                continue;
                            }
                            // Find the field in the target collection
                            if let Some(idx) = target_collection
                                .fields
                                .iter()
                                .position(|f| f.name == filter_field)
                            {
                                // A logical wrapper can hide every nested field name. The
                                // relation itself still needs to be joined before matching.
                                needs_filter_join |=
                                    target_collection.fields[idx].kind.is_relation();
                                // Add to child mapping if not already present
                                if child_mapping.first_index_of_name(&filter_field).is_none() {
                                    child_mapping.add(idx, &filter_field);
                                    child_mapping.add_render_key(idx, &filter_field);
                                }
                            }
                        }
                    }

                    // Add fields referenced by the order so they appear in the output
                    // for post-processing sort before limit/offset
                    if let Some(ref order) = target.order {
                        for condition in &order.conditions {
                            if let Some(order_field) = condition.fields.first() {
                                if order_field.starts_with('_') {
                                    continue;
                                }
                                if let Some(idx) = target_collection
                                    .fields
                                    .iter()
                                    .position(|f| f.name == *order_field)
                                {
                                    if child_mapping.first_index_of_name(order_field).is_none() {
                                        child_mapping.add(idx, order_field);
                                        child_mapping.add_render_key(idx, order_field);
                                    }
                                }
                            }
                        }
                    }

                    // Add fields referenced by groupBy so they appear in the output
                    // for post-processing group-key construction. Grouped targets
                    // render into a private `__agg_` slot, so `_docID` and friends
                    // are safe to fetch here — they never reach relation output.
                    if let Some(ref group_by) = target.group_by {
                        for group_field in group_by.resolved_fields(&target_collection)? {
                            if child_mapping
                                .render_keys
                                .iter()
                                .any(|rk| rk.key == group_field)
                            {
                                continue;
                            }
                            let idx = match target_collection
                                .fields
                                .iter()
                                .position(|f| f.name == group_field)
                            {
                                Some(idx) => idx,
                                // `_docID` has no schema slot. Park it past every
                                // schema index so it cannot share one with a field.
                                None => child_mapping
                                    .next_index()
                                    .max(target_collection.fields.len()),
                            };
                            if child_mapping.first_index_of_name(&group_field) != Some(idx) {
                                child_mapping.add(idx, &group_field);
                            }
                            child_mapping.add_render_key(idx, &group_field);
                        }
                    }

                    // Build scan mapping for the child
                    let mut child_scan_mapping =
                        self.build_scan_mapping_for_join(&target_collection, &child_mapping);

                    // Determine the mapping index for this aggregate's relation data.
                    // When a selection already uses this relation (e.g., `books2020: book(...)`),
                    // we need a separate index so the aggregate gets independent, unfiltered data.
                    // We also need a unique internal key to avoid collision with the selection's
                    // limited/filtered data.
                    let selection_has_relation = select.fields.iter().any(|f| {
                        if let Requestable::Select(s) = f {
                            s.field.name == *relation_field_name
                        } else {
                            false
                        }
                    });
                    // A grouped target also needs a private slot: its child items carry the
                    // group fields, which must not surface in rendered relation output.
                    // So does a join beside another aggregate's join on the relation's own
                    // slot, whose rows were scanned with a different filter.
                    let relation_slot_taken = aggregate_joins.iter().any(|join| {
                        join.internal_key.is_none() && join.relation == *relation_field_name
                    });
                    let internal_key = (selection_has_relation
                        || target.group_by.is_some()
                        || relation_slot_taken)
                        .then(|| format!("__agg_{}_{}", relation_field_name, agg.output_name()));
                    let effective_relation_index = match internal_key {
                        // A private slot and key keep the aggregate's rows apart from the
                        // selection's (or another aggregate's) rows in rendered JSON; the
                        // runner finds them through aggregate_internal_keys.
                        Some(ref internal_key) => {
                            let idx = mapping.next_index();
                            mapping.add(idx, relation_field_name);
                            mapping.add_render_key(idx, internal_key);
                            if let Some(keys) = root_keys.as_deref_mut() {
                                keys.insert(
                                    agg.output_name().to_string(),
                                    (relation_field_name.clone(), internal_key.clone()),
                                );
                            }
                            idx
                        }
                        None => {
                            if mapping.first_index_of_name(relation_field_name).is_none() {
                                mapping.add(relation_field_index, relation_field_name);
                            }
                            mapping.add_render_key(relation_field_index, relation_field_name);
                            relation_field_index
                        }
                    };

                    let defer_filter = needs_filter_join
                        || scan_filter
                            .as_ref()
                            .is_some_and(|filter| filter.has_relation_filters());
                    let child_index_result = if defer_filter {
                        None
                    } else {
                        self.try_select_child_index(
                            scan_filter.as_ref(),
                            target.order.as_ref(),
                            &target_collection,
                            None,
                            0,
                        )
                    };
                    let mut child_plan: Box<dyn PlanNode> = if let Some((params, _)) =
                        child_index_result
                    {
                        let mut index_scan = IndexScanNode::new(
                            (*target_collection).clone(),
                            child_scan_mapping.clone(),
                            params,
                        );
                        if let Some(ref fetcher) = self.fetcher {
                            index_scan = index_scan.with_fetcher(fetcher.clone());
                        }
                        if let Some(ref filter) = scan_filter {
                            index_scan = index_scan
                                .with_explain_filter(filter.clone())
                                .with_residual_filter(filter.clone());
                        }
                        Box::new(index_scan)
                    } else {
                        let mut child_scan =
                            ScanNode::new((*target_collection).clone(), child_scan_mapping.clone());
                        if let Some(ref fetcher) = self.fetcher {
                            child_scan = child_scan.with_fetcher(fetcher.clone());
                        }
                        // Go places aggregate target filters on the scanNode in explain output.
                        if let Some(filter) = scan_filter.as_ref().filter(|_| !defer_filter) {
                            child_scan = child_scan.with_filter(filter.clone());
                        }
                        Box::new(child_scan)
                    };

                    // Add sub-joins for deep order relation fields (e.g., publisher.yearOpened).
                    // When the aggregate order references a nested relation, we need a TypeJoinOne
                    // inside the child plan so the relation data is available for sorting.
                    if let Some(ref order) = target.order {
                        for condition in &order.conditions {
                            if condition.fields.len() >= 2 {
                                let order_relation_name = &condition.fields[0];
                                if let Some(order_rel_field) =
                                    target_collection.field_by_name(order_relation_name)
                                {
                                    if order_rel_field.kind.is_relation() {
                                        let (new_plan, new_mapping) = self
                                            .apply_filter_relation_join(
                                                child_plan,
                                                &target_collection,
                                                order_rel_field,
                                                order_relation_name,
                                                child_scan_mapping.clone(),
                                            )?;
                                        child_plan = new_plan;
                                        child_scan_mapping = new_mapping;
                                        // Ensure render_key for the relation so it appears
                                        // in rendered JSON for post-processing sort
                                        if let Some(rel_idx) = child_scan_mapping
                                            .first_index_of_name(order_relation_name)
                                        {
                                            if !child_scan_mapping
                                                .render_keys
                                                .iter()
                                                .any(|rk| rk.key == *order_relation_name)
                                            {
                                                child_scan_mapping
                                                    .add_render_key(rel_idx, order_relation_name);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    // Add sub-joins for deep filter relation fields (e.g., publisher.yearOpened).
                    // When the aggregate filter references a relation, we need a TypeJoinOne
                    // inside the child plan so the relation data is available for filter evaluation.
                    if let Some(ref filter) = target.filter {
                        for filter_field in filter.referenced_fields() {
                            if filter_field.starts_with('_') {
                                continue;
                            }
                            if let Some(filter_rel_field) =
                                target_collection.field_by_name(&filter_field)
                            {
                                if filter_rel_field.kind.is_relation() {
                                    // Skip if a sub-join already exists (from order handling)
                                    if let Some(rel_idx) =
                                        child_scan_mapping.first_index_of_name(&filter_field)
                                    {
                                        if child_scan_mapping.child_at(rel_idx).is_some() {
                                            continue;
                                        }
                                    }
                                    let (new_plan, new_mapping) = self.apply_filter_relation_join(
                                        child_plan,
                                        &target_collection,
                                        filter_rel_field,
                                        &filter_field,
                                        child_scan_mapping.clone(),
                                    )?;
                                    child_plan = new_plan;
                                    child_scan_mapping = new_mapping;
                                    // Ensure render_key for the relation so it appears
                                    // in rendered JSON for post-processing filter
                                    if let Some(rel_idx) =
                                        child_scan_mapping.first_index_of_name(&filter_field)
                                    {
                                        if !child_scan_mapping
                                            .render_keys
                                            .iter()
                                            .any(|rk| rk.key == filter_field)
                                        {
                                            child_scan_mapping
                                                .add_render_key(rel_idx, &filter_field);
                                        }
                                    }
                                }
                            }
                        }
                    }

                    // Insert ACP permission filter for the aggregate child collection (if ACP-protected).
                    child_plan =
                        self.maybe_wrap_with_acp_filter(child_plan, &target_collection, None);

                    // Set up child mapping in parent for TypeJoin (after sub-join modifications)
                    mapping.set_child_at(effective_relation_index, child_scan_mapping.clone());

                    // Find the back-reference field
                    let target_relation_field = target_collection.fields.iter().find(|f| {
                        if !f.kind.is_relation() {
                            return false;
                        }
                        if let Some(rel_id) = f.kind.relation_collection_id() {
                            rel_id == parent_collection.version_id
                                || rel_id == parent_collection.name
                        } else {
                            false
                        }
                    });

                    let child_relation_index = target_relation_field
                        .and_then(|f| {
                            target_collection
                                .fields
                                .iter()
                                .position(|tf| tf.name == f.name)
                        })
                        .unwrap_or(0);

                    // Create join sides - use effective_relation_index so children
                    // are stored at the correct (possibly new) index
                    let parent_side = JoinSide::new(
                        parent_collection.clone(),
                        relation_field.clone(),
                        effective_relation_index,
                    )?;

                    let child_side = JoinSide::new(
                        (*target_collection).clone(),
                        target_relation_field
                            .cloned()
                            .unwrap_or_else(|| relation_field.clone()),
                        child_relation_index,
                    )?;

                    // For aggregates, always use TypeJoinMany since we're aggregating an array
                    // The aggregate field name becomes the key in the mapping
                    let aggregate_key = agg.output_name();

                    // Add the aggregate's output name to the mapping for later processing
                    if !nested_count && mapping.first_index_of_name(aggregate_key).is_none() {
                        let idx = mapping.next_index();
                        mapping.add(idx, aggregate_key);
                        // Note: render_key is already added in build_mapping_for_select
                    }

                    plan = Box::new(TypeJoinMany::new(
                        plan,
                        child_plan,
                        parent_side,
                        child_side,
                        mapping.clone(),
                    )?);

                    if nested_count {
                        inputs.push((effective_relation_index, target));
                    }
                    aggregate_joins.push(AggregateJoin::new(
                        relation_field_name,
                        effective_relation_index,
                        scan_filter.as_ref(),
                        &child_scan_mapping,
                        internal_key,
                    ));
                }
                if !inputs.is_empty() {
                    let index = mapping.next_index();
                    mapping.add(index, agg.output_name());
                    mapping.add_render_key(index, agg.output_name());
                    let mut node = CountNode::new(plan, mapping.clone(), index);
                    let mut sources = Vec::with_capacity(inputs.len());
                    for (slot, target) in inputs {
                        node = node.with_count_input(slot, target.clone());
                        sources.push(CountSourceMeta {
                            field_name: target.host_name.clone(),
                            filter: target.filter.clone(),
                            is_inline_array: parent_collection
                                .field_by_name(&target.host_name)
                                .is_some_and(|f| !f.kind.is_relation()),
                        });
                    }
                    plan = Box::new(node.with_sources(sources));
                }
            }
        }

        Ok(plan)
    }
}
