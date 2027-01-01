//! Plan building utilities for QueryRunner.

use std::sync::Arc;

use acp::{DocumentACP, Identity};
use rapidhash::{HashMapExt, RapidHashMap};
use schema::CollectionVersion;
use serde_json::{Map, Value as JsonValue};

use crate::document::{project_blob_partial, DocumentMapping};
use crate::error::{QueryError, Result};
use crate::fetcher::DocFetcher;
use crate::limits::QueryLimits;
use crate::mapper::{AggregateType, Filter, Requestable, Select};
use crate::plan::{
    AcpRead, AllDocsNode, AuthorizedFunctionFields, ChildSelectMeta, GroupAlias, GroupByNode,
    LimitNode, OrderByNode, PermissionFilterNode, ScanNode, SelectNode,
};
use crate::planner::{Doc, PlanNode};

pub(crate) use super::plan_aggregates::add_aggregate_nodes;
pub(crate) use super::plan_validation::{
    blob_checks_in, validate_root_select, validate_root_select_in, validate_select_in,
    validation_needs_collections,
};

/// ACP filter configuration for inserting PermissionFilterNode into plan trees.
pub(crate) struct AcpFilter {
    pub acp: Arc<dyn DocumentACP>,
    pub identity: Identity,
    pub dac_bypass: bool,
    pub strict: bool,
    pub policy_id: String,
    pub resource_name: String,
    pub retry_inputs: Option<crate::prepared::PreparedInputMemo>,
    /// What the transaction the plan reads in owes an external provider.
    pub projection: Option<Arc<crate::txn::AcpRegistrationProjection>>,
}

/// Build the document mapping for a select operation.
pub(crate) fn build_mapping(
    select: &Select,
    collection: &CollectionVersion,
) -> Result<DocumentMapping> {
    let mut mapping = DocumentMapping::new();

    // ALWAYS reserve index 0 for _docID (required for Doc::doc_id() to work).
    // Only add a render key if _docID was explicitly requested in the query.
    mapping.add(0, "_docID");
    for requestable in &select.fields {
        if let Requestable::Field(field) = requestable {
            if field.name == "_docID" {
                // Later aliases get an index of their own, as other fields do.
                let index = if mapping.render_keys.is_empty() {
                    0
                } else {
                    let index = mapping.next_index();
                    mapping.add(index, "_docID");
                    index
                };
                mapping.add_render_key(index, field.output_name());
            }
        }
    }

    // Add requested fields and aggregates (starting from index 1)
    for requestable in &select.fields {
        match requestable {
            Requestable::Field(field) => {
                // Skip _docID (already handled at index 0)
                if field.name == "_docID" {
                    continue;
                }
                // Handle __typename for GraphQL introspection
                if field.name == "__typename" {
                    mapping.set_type_name(&select.collection_name);
                    let index = mapping.first_index_of_name("__typename").unwrap();
                    mapping.add_render_key(index, field.output_name());
                    continue;
                }
                let index = mapping.next_index();
                mapping.add_schema_field_named(collection, index, &field.name);
                mapping.add_render_key(index, field.output_name());
            }
            Requestable::Aggregate(agg) => {
                let index = mapping.next_index();
                let name = agg.aggregate_type.as_str();
                mapping.add(index, name);
                // Use alias if provided, otherwise use the aggregate name
                mapping.add_render_key(index, agg.output_name());
            }
            Requestable::Select(nested) => {
                // This code path should not be reached - nested selections should
                // be routed to execute_nested_select_with_planner. If we get here,
                // it indicates a bug in query routing.
                return Err(QueryError::internal(format!(
                    "Unexpected nested select '{}' in simple query path - \
                     this indicates a bug in query routing",
                    nested.field.name
                )));
            }
            Requestable::Similarity(sim) => {
                let index = mapping.next_index();
                mapping.add(index, "SIMILARITY");
                mapping.add_render_key(index, sim.output_name());
            }
            Requestable::FullTextSearch(fts) => {
                let index = mapping.next_index();
                mapping.add(index, "BM25");
                mapping.add_render_key(index, fts.output_name());
            }
            Requestable::Blob(blob) => {
                let index = mapping.next_index();
                mapping.add_schema_field_named(collection, index, &blob.field.name);
                mapping.add_blob_render_key(
                    index,
                    blob.field.output_name(),
                    blob.read(&collection.name),
                );
            }
        }
    }

    // Add fields referenced by the filter (but not selected)
    // These are needed for filter evaluation but won't be rendered
    if let Some(ref filter) = select.filter {
        for field_name in filter.referenced_fields() {
            if mapping.first_index_of_name(&field_name).is_none() {
                let index = mapping.next_index();
                mapping.add_schema_field_named(collection, index, &field_name);
                // Don't add render_key - we don't want to output these fields
            }
        }
    }

    // Add GROUP BY fields (they need to be in mapping for grouping)
    if let Some(ref group_by) = select.group_by {
        for field_name in &group_by.fields {
            if mapping.first_index_of_name(field_name).is_none() {
                let index = mapping.next_index();
                mapping.add_schema_field_named(collection, index, field_name);
                // Don't add render_key - they may or may not be selected
            }
        }
    }

    // Add aggregate target fields (needed for aggregation but not rendered)
    for requestable in &select.fields {
        if let Requestable::Aggregate(agg) = requestable {
            for target in &agg.targets {
                if let Some(ref field_name) = target.field_name {
                    if mapping.first_index_of_name(field_name).is_none() {
                        let index = mapping.next_index();
                        mapping.add_schema_field_named(collection, index, field_name);
                        // Don't add render_key - we don't want to output these fields
                    }
                }
                // Also add fields referenced by the aggregate target's filter
                // This is needed for top-level aggregates like _count(Users: {filter: {Age: {_gt: 26}}})
                if let Some(ref filter) = target.filter {
                    for field_name in filter.referenced_fields() {
                        if mapping.first_index_of_name(&field_name).is_none() {
                            let index = mapping.next_index();
                            mapping.add_schema_field_named(collection, index, &field_name);
                            // Don't add render_key - we don't want to output these fields
                        }
                    }
                }
                // And the target's groupBy fields, needed to build group keys
                // for COUNT(Users: {groupBy: [Age]}). Relation targets group
                // against their own collection, resolved in the join builder.
                if target.host_name.is_empty() || target.host_name == collection.name {
                    if let Some(ref group_by) = target.group_by {
                        for field_name in group_by.resolved_fields(collection)? {
                            if mapping.first_index_of_name(&field_name).is_none() {
                                let index = mapping.next_index();
                                mapping.add_schema_field_named(collection, index, &field_name);
                                // Don't add render_key - we don't want to output these fields
                            }
                        }
                    }
                }
            }
        }
    }

    // Add ORDER BY fields if not already present (Go compatibility).
    // Go DefraDB allows ordering by fields not in the SELECT clause.
    // But for _alias directive ORDER BY, we should NOT add alias names as fields -
    // they must already exist in render_keys from selected aliased fields.
    if let Some(ref order_by) = select.order_by {
        for condition in &order_by.conditions {
            if let Some(field_name) = condition.fields.first() {
                // Skip if already in mapping (by name or as render_key/alias)
                if mapping.first_index_of_name(field_name).is_some()
                    || mapping.try_find_index_from_render_key(field_name).is_some()
                {
                    continue;
                }
                // Only add if it's a valid schema field (not an alias name)
                // This prevents adding non-existent alias names like "UserAge"
                // when the query uses _alias directive with a non-existent alias
                if collection.field_by_name(field_name).is_some() {
                    let index = mapping.next_index();
                    mapping.add_schema_field_named(collection, index, field_name);
                    // Don't add render_key - we don't want to output these fields
                }
            }
        }
    }

    // If no fields specified (only _docID reserved at index 0, no render keys),
    // add all collection fields. This handles the "SELECT *" case.
    // Note: if _docID was explicitly requested, render_keys won't be empty.
    if mapping.next_index() == 1 && mapping.render_keys.is_empty() {
        for field in &collection.fields {
            let index = mapping.next_index();
            mapping.add_schema_field(index, field);
            mapping.add_render_key(index, &field.name);
        }
    }

    Ok(mapping)
}

/// Where a plan's `ScanNode` gets its documents.
pub(crate) enum ScanSource {
    /// Pre-materialized documents: docID lookups, index scans, and explain paths.
    Docs(Vec<Doc>),
    /// A fetcher the scan streams from, so a bounded query stops the fetch.
    Fetcher(Arc<dyn DocFetcher>),
}

/// `mapping` extended to every stored field of `collection` when the plan will
/// compute `function_fields` for rows materialized through it: a transform
/// reads the whole stored document, and the row is converted with this
/// mapping, so it carries the transform's inputs from the one snapshot the
/// read took. A collection whose fields are not computed here keeps its
/// mapping as it is.
pub(crate) fn materialized_mapping(
    mapping: &mut DocumentMapping,
    collection: &CollectionVersion,
    function_fields: &crate::function_fields::FunctionFields,
) {
    let gated = crate::plan::declared_function_fields(collection, function_fields);
    if collection.policy.is_some() && gated.names().next().is_some() {
        crate::plan::extend_function_field_mapping(mapping, collection, None);
    }
}

/// The field each selected alias renames: an `_alias` condition reads the
/// value rendered under the alias, which is the value of the field it names.
pub(crate) fn selected_aliases(select: &Select) -> RapidHashMap<String, String> {
    let mut aliases = RapidHashMap::default();
    for requestable in &select.fields {
        if let Requestable::Field(field) = requestable {
            if let Some(alias) = &field.alias {
                aliases.insert(alias.clone(), field.name.clone());
            }
        }
    }
    aliases
}

/// Split a filter into the conditions the scan may apply and the conditions on
/// a function field, which must wait until the field is computed for a
/// document the caller may read. `None` stands for an empty part.
pub(crate) fn split_function_field_filter(
    filter: &Filter,
    function_fields: &crate::function_fields::FunctionFields,
) -> (Option<Filter>, Option<Filter>) {
    split_function_field_filter_parts(Some(filter), function_fields)
}

/// [`split_function_field_filter`] over an optional filter: the scan part, and
/// the part that waits for the field to be computed. `aliases` resolves the
/// names an `_alias` condition reads to the fields they rename, so a condition
/// on an alias of a function field waits like a condition on the field.
pub(crate) fn split_function_field_filter_parts(
    filter: Option<&Filter>,
    function_fields: &crate::function_fields::FunctionFields,
) -> (Option<Filter>, Option<Filter>) {
    split_function_field_filter_parts_with_aliases(filter, function_fields, None)
}

/// [`split_function_field_filter_parts`], resolving `_alias` names through
/// `aliases`.
pub(crate) fn split_function_field_filter_parts_with_aliases(
    filter: Option<&Filter>,
    function_fields: &crate::function_fields::FunctionFields,
    aliases: Option<&RapidHashMap<String, String>>,
) -> (Option<Filter>, Option<Filter>) {
    let Some(filter) = filter else {
        return (None, None);
    };
    if !filter_references_function_field(filter, function_fields, aliases) {
        return (Some(filter.clone()), None);
    }
    let (computed, stored) = partition_conditions(filter.conditions(), function_fields, aliases);
    let max_depth = filter.max_depth();
    let to_filter = |conditions: Map<String, JsonValue>| {
        (!conditions.is_empty())
            .then(|| Filter::from_conditions_with_max_depth(conditions, max_depth))
    };
    (to_filter(stored), to_filter(computed))
}

/// Whether `filter` reads a function field, an alias naming one included.
fn filter_references_function_field(
    filter: &Filter,
    function_fields: &crate::function_fields::FunctionFields,
    aliases: Option<&RapidHashMap<String, String>>,
) -> bool {
    filter
        .referenced_fields()
        .iter()
        .any(|name| condition_reads_function_field(name, function_fields, aliases))
        || filter
            .conditions()
            .get("_alias")
            .is_some_and(|value| alias_value_reads_function_field(value, function_fields, aliases))
}

/// Whether a condition on `name` reads a function field. `_alias` is the
/// condition on the aliases themselves, so it reads whatever they rename.
fn condition_reads_function_field(
    name: &str,
    function_fields: &crate::function_fields::FunctionFields,
    aliases: Option<&RapidHashMap<String, String>>,
) -> bool {
    if name != "_alias" {
        return function_fields.computes(name);
    }
    aliases.is_some_and(|aliases| {
        aliases
            .iter()
            .any(|(_, field)| function_fields.computes(field))
    })
}

/// Whether the names an `_alias` condition reads, at any depth under
/// `_and`/`_or`/`_not`, include an alias of a function field.
fn alias_value_reads_function_field(
    value: &JsonValue,
    function_fields: &crate::function_fields::FunctionFields,
    aliases: Option<&RapidHashMap<String, String>>,
) -> bool {
    let Some(aliases) = aliases else {
        return false;
    };
    match value {
        JsonValue::Object(object) => object.iter().any(|(key, value)| {
            if matches!(key.as_str(), "_and" | "_or" | "_not") {
                return alias_value_reads_function_field(value, function_fields, Some(aliases));
            }
            aliases
                .get(key)
                .is_some_and(|field| function_fields.computes(field))
        }),
        JsonValue::Array(items) => items
            .iter()
            .any(|item| alias_value_reads_function_field(item, function_fields, Some(aliases))),
        _ => false,
    }
}

/// The conditions reading at least one function field, and the rest.
///
/// Only a top-level `_and` splits, member by member: every member has to hold,
/// so evaluating some of them at the scan and the rest after computing the
/// field decides the same documents. An `_or` is never split — a member that
/// reads no function field would otherwise have to hold as well, turning the
/// disjunction into a conjunction — and is kept whole on the side that reads a
/// function field, as is any other operator or nested condition, so a
/// condition is never half applied.
fn partition_conditions(
    conditions: &Map<String, JsonValue>,
    function_fields: &crate::function_fields::FunctionFields,
    aliases: Option<&RapidHashMap<String, String>>,
) -> (Map<String, JsonValue>, Map<String, JsonValue>) {
    let mut computed = Map::new();
    let mut stored = Map::new();
    let reads_function_field = |key: &str, value: &JsonValue| {
        Filter::from_conditions(Map::from_iter([(key.to_owned(), value.clone())]))
            .referenced_fields()
            .iter()
            .any(|name| condition_reads_function_field(name, function_fields, aliases))
            || (key == "_alias"
                && alias_value_reads_function_field(value, function_fields, aliases))
    };
    for (key, value) in conditions {
        let splittable = key == "_and"
            && value
                .as_array()
                .is_some_and(|members| members.iter().all(JsonValue::is_object));
        if !splittable {
            let target = if reads_function_field(key, value) {
                &mut computed
            } else {
                &mut stored
            };
            target.insert(key.clone(), value.clone());
            continue;
        }
        let (computed_members, stored_members): (Vec<_>, Vec<_>) = value
            .as_array()
            .expect("checked above")
            .iter()
            .map(|member| {
                let member = member.as_object().expect("checked above").clone();
                let (c, s) = partition_conditions(&member, function_fields, aliases);
                (
                    (!c.is_empty()).then_some(JsonValue::Object(c)),
                    (!s.is_empty()).then_some(JsonValue::Object(s)),
                )
            })
            .unzip();
        let push = |key: &str, members: Vec<JsonValue>, target: &mut Map<String, JsonValue>| {
            if members.is_empty() {
                return;
            }
            match target.get_mut(key) {
                Some(JsonValue::Array(existing)) => existing.extend(members),
                _ => {
                    target.insert(key.to_owned(), JsonValue::Array(members));
                }
            }
        };
        push(
            key,
            computed_members.into_iter().flatten().collect(),
            &mut computed,
        );
        push(
            key,
            stored_members.into_iter().flatten().collect(),
            &mut stored,
        );
    }
    (computed, stored)
}

/// The part of `filter` a write rechecks against a stored document. A
/// selection that resolved the write's targets through `filter` decided the
/// conditions on a function field there, on the computed values of the
/// documents the caller may read, so `decided` drops them; a write that named
/// its documents by ID resolved nothing, so the whole predicate is checked
/// again, on an authorized document whose fields are computed for it.
/// `None` when nothing is left to check.
pub(crate) fn recheck_filter(
    filter: &Filter,
    collection: &CollectionVersion,
    decided: bool,
) -> Option<Filter> {
    let gated = crate::plan::declared_function_fields(
        collection,
        &crate::function_fields::FunctionFields::of_filter(Some(filter)),
    );
    if !decided || gated.names().next().is_none() {
        return Some(filter.clone());
    }
    split_function_field_filter(filter, &gated).0
}

/// Whether `filter` reads a function field `collection` declares, so a check
/// of it needs a document computed for the caller.
pub(crate) fn reads_function_field(filter: &Filter, collection: &CollectionVersion) -> bool {
    crate::plan::declared_function_fields(
        collection,
        &crate::function_fields::FunctionFields::of_filter(Some(filter)),
    )
    .names()
    .next()
    .is_some()
}

/// Who reads, and under what limits: what a plan needs of the request besides
/// its selection and its documents.
pub(crate) struct PlanAccess<'a> {
    /// The ACP read check the collection's policy asks for, when it has one.
    pub(crate) acp_filter: Option<AcpFilter>,
    /// The app read validator, applied after ACP.
    pub(crate) app_read: Option<crate::access_hooks::AppReadCheck>,
    pub(crate) query_limits: QueryLimits,
    /// The function fields the request computes.
    pub(crate) function_fields: &'a crate::function_fields::FunctionFields,
    /// The caller's fetcher, which computes function fields for a source that
    /// carries its rows already (a docID lookup, an index scan): the scan has
    /// no fetcher of its own to compute through.
    pub(crate) computing: Option<&'a dyn DocFetcher>,
}

/// Build a plan tree from a Select operation and a document source.
///
/// If `acp_filter` is provided, a PermissionFilterNode is inserted after SelectNode
/// but before any OrderBy/Limit/Aggregate nodes. This ensures aggregates operate
/// on ACP-filtered documents rather than the full set.
pub(crate) fn build_plan(
    select: &Select,
    source: ScanSource,
    mut mapping: DocumentMapping,
    collection: &CollectionVersion,
    access: PlanAccess<'_>,
) -> Result<Box<dyn PlanNode>> {
    let PlanAccess {
        acp_filter,
        app_read,
        query_limits,
        function_fields,
        computing,
    } = access;
    // This path has no chunk gate, so a chunk read here would skip its parent's checks.
    if collection.chunk_of.is_some() {
        return Err(QueryError::internal(format!(
            "{} holds chunks and must be read through the planner",
            collection.name
        )));
    }
    // Materialized ID lookups have already resolved aliases to canonical IDs.
    // Rechecking the input aliases would discard those documents.
    let scan_doc_ids = match &source {
        ScanSource::Docs(docs) if select.doc_ids.is_some() && !docs.is_empty() => Some(
            docs.iter()
                .filter_map(|doc| doc.doc_id().map(str::to_owned))
                .collect(),
        ),
        _ => select.doc_ids.clone(),
    };

    // A policy-gated collection reads its documents before the caller's read
    // is decided, so its function fields are computed inside the permission
    // filter: a document the caller may not read is never transformed, and a
    // condition on a function field sees the readable documents alone. Only a
    // field the collection declares counts, and a materialized source (a
    // docID lookup, an index scan) needs the caller's fetcher to compute at
    // all, so it waits to be computed above the permission filter too.
    let gated_fields = crate::plan::declared_function_fields(collection, function_fields);
    let streams = matches!(source, ScanSource::Fetcher(_));
    let deferred_for_scan = collection.policy.is_some()
        && gated_fields.names().next().is_some()
        && (streams || computing.is_some());
    if deferred_for_scan {
        // A scan fills the extended mapping itself; a materialized source was
        // converted with the mapping its caller extended (see
        // [`materialized_mapping`]), so this adds nothing for it. Either way
        // the row the permission filter admits carries every stored field.
        crate::plan::extend_function_field_mapping(&mut mapping, collection, None);
    }
    // The scan fills the extended mapping, so the node reads the transform's
    // stored inputs from the row the permission filter admitted.
    let function_field_mapping = mapping.clone();

    // Create ScanNode with a document source, filter, and docIDs
    let scan = ScanNode::new(collection.clone(), mapping.clone());
    let mut scan = match &source {
        ScanSource::Docs(docs) => scan.with_docs(docs.clone()),
        ScanSource::Fetcher(fetcher) => scan.with_fetcher(Arc::clone(fetcher)),
    }
    .with_show_deleted(select.show_deleted);

    // Pass filter and docIDs to ScanNode for explain output
    // First check select.filter, then fall back to aggregate target filter
    let mut filter_for_scan = select.filter.clone().or_else(|| {
        // For top-level aggregates, the filter might be on the aggregate target
        select.fields.iter().find_map(|f| {
            if let Requestable::Aggregate(agg) = f {
                if !agg.targets.is_empty() {
                    return agg.targets[0].filter.clone();
                }
            }
            None
        })
    });

    // For top-level average with a field, Go adds {field: {_neq: null}} to exclude nulls.
    // Merge this into the existing filter on the same field (not via _and wrapper).
    for field in &select.fields {
        if let Requestable::Aggregate(agg) = field {
            if agg.aggregate_type == AggregateType::Average {
                if let Some(field_name) = agg.targets.first().and_then(|t| t.field_name.as_ref()) {
                    filter_for_scan = Some(match filter_for_scan {
                        Some(existing) => {
                            // Merge {field: {_neq: null}} into existing conditions
                            let mut merged = existing.conditions().clone();
                            merged
                                .entry(field_name.clone())
                                .and_modify(|v| {
                                    if let serde_json::Value::Object(ref mut ops) = v {
                                        ops.insert("_neq".to_string(), serde_json::Value::Null);
                                    }
                                })
                                .or_insert(serde_json::json!({"_neq": serde_json::Value::Null}));
                            Filter::from_conditions_with_max_depth(merged, existing.max_depth())
                        }
                        None => {
                            let mut conditions = serde_json::Map::new();
                            conditions.insert(
                                field_name.clone(),
                                serde_json::json!({"_neq": serde_json::Value::Null}),
                            );
                            Filter::from_conditions_with_max_depth(
                                conditions,
                                query_limits.max_filter_depth,
                            )
                        }
                    });
                }
            }
        }
    }
    // A condition on a function field decides on a computed value, so it is
    // applied after the permission filter, once the field is computed for a
    // document the caller may read; the scan applies the rest.
    let mut deferred_filter = None;
    if let Some(filter) = &filter_for_scan {
        if deferred_for_scan {
            let aliases = selected_aliases(select);
            let (scan_filter, computed_filter) = split_function_field_filter_parts_with_aliases(
                Some(filter),
                &gated_fields,
                Some(&aliases),
            );
            if let Some(scan_filter) = scan_filter {
                scan = scan.with_filter(scan_filter);
            }
            deferred_filter = computed_filter;
        } else {
            scan = scan.with_filter(filter.clone());
        }
    }
    if let Some(doc_ids) = scan_doc_ids {
        scan = scan.with_doc_ids(doc_ids);
    }

    let mut plan: Box<dyn PlanNode> = Box::new(scan);

    // Go always wraps the scan in a selectNode. The scan already applies the
    // filter, so the selectNode carries none, as in Go's plan.
    let mut select_node = SelectNode::new(plan, mapping.clone());
    // Pass doc_ids to SelectNode for explain output
    if let Some(ref doc_ids) = select.doc_ids {
        select_node = select_node.with_doc_ids(doc_ids.clone());
    }
    plan = Box::new(select_node);

    // Insert ACP permission filter after Select, before OrderBy/Limit/Aggregates.
    // This ensures aggregates (count, average, etc.) operate on filtered documents.
    let retry_inputs = acp_filter
        .as_ref()
        .and_then(|filter| filter.retry_inputs.clone());
    let projection = acp_filter
        .as_ref()
        .and_then(|filter| filter.projection.clone());
    // A policy-gated collection's function fields are computed here, on the
    // documents the check admitted: a document the caller may not read is
    // never transformed, and the conditions deferred from the scan see the
    // readable documents alone. A materialized source carries its rows
    // already, in the extended mapping its caller converted them with.
    let computing = deferred_for_scan.then(|| {
        crate::plan::AuthorizedFunctionFieldsHandle::new(match &source {
            ScanSource::Fetcher(fetcher) => AuthorizedFunctionFields::new(
                Arc::clone(fetcher),
                gated_fields.clone(),
                collection.clone(),
                function_field_mapping,
            ),
            // The rows are materialized already, so the caller's fetcher
            // computes through a wrapper it can hand the node as an Arc.
            ScanSource::Docs(_) => AuthorizedFunctionFields::new(
                Arc::new(super::fetcher::FetcherWrapper::new(
                    computing.expect("checked above"),
                )),
                gated_fields.clone(),
                collection.clone(),
                function_field_mapping,
            ),
        })
    });
    plan = PermissionFilterNode::wrap_computing(
        plan,
        acp_filter.map(|acf| AcpRead {
            acp: acf.acp,
            identity: acf.identity,
            dac_bypass: acf.dac_bypass,
            strict: acf.strict,
            policy_id: acf.policy_id,
            resource_name: acf.resource_name,
            collection_id: collection.collection_id.clone(),
            is_branchable: collection.is_branchable,
        }),
        app_read,
        projection,
        retry_inputs,
        computing,
        None,
    );

    if let Some(filter) = deferred_filter {
        plan = Box::new(SelectNode::new(plan, mapping.clone()).with_filter(filter));
    }

    // Check if we have GROUP BY
    let has_group_by = select.group_by.is_some();

    if has_group_by {
        // WITH GROUP BY: GroupByNode -> Aggregates -> OrderBy -> Limit

        // Add GroupByNode
        if let Some(ref group_by) = select.group_by {
            let mut group_node = GroupByNode::new(plan, group_by.clone(), mapping.clone())
                .with_collection_name(select.collection_name.clone());
            // Extract _group alias definitions with per-alias filter/limit/order
            let group_indices = mapping
                .indexes_of_name("GROUP")
                .map(|s| s.to_vec())
                .unwrap_or_default();
            let mut group_aliases = Vec::new();
            let mut alias_count = 0;
            let mut child_selects_meta: Vec<ChildSelectMeta> = Vec::new();
            for field in &select.fields {
                if let Requestable::Select(nested) = field {
                    if nested.field.name == "GROUP" {
                        let alias_index = group_indices.get(alias_count).copied().unwrap_or(0);
                        alias_count += 1;
                        group_aliases.push(GroupAlias {
                            index: alias_index,
                            filter: nested.filter.clone(),
                            limit: nested.limit.clone(),
                            order: nested.order_by.clone(),
                            doc_ids: nested.doc_ids.clone(),
                        });
                        let mut meta = ChildSelectMeta {
                            collection_name: select.collection_name.clone(),
                            doc_ids: nested.doc_ids.clone(),
                            filter: nested.filter.clone(),
                            limit: nested.limit.clone(),
                            order: nested.order_by.clone(),
                            group_by: nested.group_by.as_ref().map(|gb| gb.fields.clone()),
                        };
                        // Merge outer groupBy fields into the _group's groupBy.
                        // Go convention: childSelects.groupBy = inner fields ++ outer fields.
                        if let Some(ref outer_gb) = select.group_by {
                            if let Some(ref mut inner_fields) = meta.group_by {
                                for field in &outer_gb.fields {
                                    if !inner_fields.contains(field) {
                                        inner_fields.push(field.clone());
                                    }
                                }
                            }
                        }
                        child_selects_meta.push(meta);
                    }
                }
            }
            if !group_aliases.is_empty() {
                group_node = group_node.with_group_aliases(group_aliases);
            }
            // Go adds {field: {_neq: null}} to childSelects for average aggregates.
            // Only regular fields (not aggregate refs like _avg) get the neq filter.
            let mut avg_group_fields: Vec<String> = Vec::new();
            for field in &select.fields {
                if let Requestable::Aggregate(agg) = field {
                    if agg.aggregate_type == AggregateType::Average {
                        for target in &agg.targets {
                            if target.host_name == "GROUP" {
                                if let Some(ref field_name) = target.field_name {
                                    if !field_name.starts_with('_') {
                                        avg_group_fields.push(field_name.clone());
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if !avg_group_fields.is_empty() {
                if child_selects_meta.is_empty() {
                    child_selects_meta.push(ChildSelectMeta {
                        collection_name: select.collection_name.clone(),
                        ..Default::default()
                    });
                }
                for field_name in &avg_group_fields {
                    for cs in &mut child_selects_meta {
                        let mut conditions = cs
                            .filter
                            .as_ref()
                            .map(|f| f.conditions().clone())
                            .unwrap_or_default();
                        conditions
                            .entry(field_name.clone())
                            .and_modify(|v| {
                                if let serde_json::Value::Object(ref mut ops) = v {
                                    ops.insert("_neq".to_string(), serde_json::Value::Null);
                                }
                            })
                            .or_insert(serde_json::json!({
                                "_neq": serde_json::Value::Null
                            }));
                        let max_depth = cs
                            .filter
                            .as_ref()
                            .map(Filter::max_depth)
                            .unwrap_or(query_limits.max_filter_depth);
                        cs.filter = Some(Filter::from_conditions_with_max_depth(
                            conditions, max_depth,
                        ));
                    }
                }
            }
            if !child_selects_meta.is_empty() {
                group_node = group_node.with_child_selects(child_selects_meta);
            }
            plan = Box::new(group_node);
        }

        // Add aggregate nodes
        plan = add_aggregate_nodes(plan, select, &mapping, collection)?;

        // Add OrderByNode for sorting (after grouping/aggregation)
        if let Some(ref order_by) = select.order_by {
            plan = Box::new(OrderByNode::new(plan, order_by.clone(), mapping.clone()));
        }

        // Add LimitNode
        // Note: limit=0 means "no limit" in Go DefraDB, so we convert Some(0) to None
        if let Some(ref limit) = select.limit {
            let effective_limit = match limit.limit {
                Some(0) => None,
                other => other,
            };
            if effective_limit.is_some() || limit.offset > 0 {
                plan = Box::new(LimitNode::new(plan, effective_limit, limit.offset));
            }
        }
    } else {
        // WITHOUT GROUP BY: OrderBy -> [AllDocs if multiple aggs] -> Aggregates -> Limit
        // Go applies limit AFTER aggregates so limit restricts the final output,
        // not the documents fed to aggregation.

        // Add OrderByNode for sorting (after filtering, before aggregates)
        if let Some(ref order_by) = select.order_by {
            plan = Box::new(OrderByNode::new(plan, order_by.clone(), mapping.clone()));
        }

        // Count aggregates to determine if we need AllDocsNode
        let aggregate_count = select
            .fields
            .iter()
            .filter(|f| matches!(f, Requestable::Aggregate(_)))
            .count();

        // If there are multiple aggregates, wrap in AllDocsNode so they all
        // can access the original documents via current_group_docs()
        if aggregate_count > 1 {
            plan = Box::new(AllDocsNode::new(plan, mapping.clone()));
        }

        // Add aggregate nodes
        // Without GROUP BY, aggregates return a single row for the entire result
        plan = add_aggregate_nodes(plan, select, &mapping, collection)?;

        // Add LimitNode (AFTER aggregates, matching Go behavior)
        // Note: limit=0 means "no limit" in Go DefraDB, so we convert Some(0) to None
        if let Some(ref limit) = select.limit {
            let effective_limit = match limit.limit {
                Some(0) => None,
                other => other,
            };
            if effective_limit.is_some() || limit.offset > 0 {
                plan = Box::new(LimitNode::new(plan, effective_limit, limit.offset));
            }
        }
    }

    Ok(plan)
}

/// Convert a plan Doc to JSON for output.
///
/// Takes the doc because the render is the last reader of the row: each field
/// value moves into the object it is rendered under, so a large field has one
/// owner instead of a copy per render.
///
/// Special handling for `__typename`: if the mapping has type_info set and the
/// render_key index matches the __typename field index, the stored type name is used.
pub(crate) fn doc_to_json(doc: Doc, mapping: &DocumentMapping) -> Result<JsonValue> {
    let mut refusals = Vec::new();
    let rendered = doc_to_json_with_refusals(doc, mapping, &mut refusals)?;
    match refusals.into_iter().next() {
        Some(error) => Err(error),
        None => Ok(rendered),
    }
}

/// Convert a plan Doc to JSON for output, keeping what a Blob refusal leaves
/// answerable beside it.
pub(crate) fn doc_to_json_with_refusals(
    mut doc: Doc,
    mapping: &DocumentMapping,
    refusals: &mut Vec<QueryError>,
) -> Result<JsonValue> {
    if doc.unrenderable_json {
        return Err(document::Error::StoredJsonTooDeep.into());
    }
    refusals.extend(doc.refusals().cloned().map(QueryError::from));
    let mut obj = Map::new();

    // Get the __typename index and name if set
    let typename_info = mapping
        .first_index_of_name("__typename")
        .and_then(|idx| mapping.type_name().map(|name| (idx, name.to_string())));

    // Get the _deleted index if present
    let deleted_index = mapping.first_index_of_name("_deleted");
    let deleted = doc.is_deleted();

    // Several render keys on one index are aliases of one value: the last of
    // them moves it out of the row, the earlier ones copy what they render.
    // Record each index's last position once so the render is linear in keys.
    let mut last_position = RapidHashMap::with_capacity(mapping.render_keys.len());
    for (position, render_key) in mapping.render_keys.iter().enumerate() {
        last_position.insert(render_key.index, position);
    }

    for (position, render_key) in mapping.render_keys.iter().enumerate() {
        let moves = last_position.get(&render_key.index).copied() == Some(position);
        let field = |doc: &Doc| {
            doc.get(render_key.index)
                .cloned()
                .unwrap_or(JsonValue::Null)
        };

        // Check for _deleted special handling
        let value = if Some(render_key.index) == deleted_index && render_key.key == "_deleted" {
            JsonValue::Bool(deleted)
        } else if let Some((typename_idx, ref typename)) = typename_info {
            if render_key.index == typename_idx {
                // Return the stored type name for __typename
                JsonValue::String(typename.clone())
            } else if moves {
                doc.take_field(render_key.index).unwrap_or(JsonValue::Null)
            } else {
                field(&doc)
            }
        } else if moves {
            doc.take_field(render_key.index).unwrap_or(JsonValue::Null)
        } else {
            field(&doc)
        };
        let value = match &render_key.blob {
            Some(read) => {
                let (projected, refusal) = project_blob_partial(&value, read);
                refusals.extend(refusal.into_iter().map(QueryError::from));
                projected
            }
            None => value,
        };
        obj.insert(render_key.key.clone(), value);
    }

    Ok(JsonValue::Object(obj))
}

#[cfg(test)]
#[path = "plan_tests.rs"]
mod tests;
