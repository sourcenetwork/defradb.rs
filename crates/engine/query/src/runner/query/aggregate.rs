//! Top-level aggregate execution.

use acp::{DocumentPermission, Identity};
use identity::Did;
use rapidhash::RapidHashSet;
use schema::CollectionVersion;
use serde_json::Value as JsonValue;
use std::sync::Arc;

use crate::date_maths::DateExtremum;
use crate::document::{documents_to_plan_docs, DocumentMapping};
use crate::error::{QueryError, Result};
use crate::executor::GqlWarning;
use crate::mapper::{Requestable, Select};
use crate::plan::aggregate::{Extreme, Extremum};
use crate::planner::index_selection::estimate_select;
use crate::planner::{Doc, Planner};

use super::super::fetcher::FetcherWrapper;
use super::super::plan;
use super::super::plan_drive;
use super::super::{DocFetcher, QueryRunner};

/// Number of distinct `group_by` keys across `docs`.
///
/// A document missing a grouped field is keyed as null, so all such documents
/// share one group.
fn distinct_group_count<'a>(
    docs: impl Iterator<Item = &'a Doc>,
    mapping: &DocumentMapping,
    group_fields: &[String],
) -> i64 {
    let indexes: Vec<Option<usize>> = group_fields
        .iter()
        .map(|name| mapping.first_index_of_name(name))
        .collect();
    docs.map(|doc| {
        indexes
            .iter()
            .map(|index| {
                index
                    .and_then(|i| doc.get(i))
                    .unwrap_or(&JsonValue::Null)
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("\u{1}")
    })
    .collect::<RapidHashSet<_>>()
    .len() as i64
}

impl QueryRunner {
    /// Top-level aggregates compute a single value over all documents in a collection.
    /// Unlike regular collection queries that return an array, top-level aggregates
    /// return a single value (the computed aggregate).
    ///
    /// Returns 0 for empty collections (Go DefraDB semantics).
    pub(crate) async fn execute_top_level_aggregate(
        &self,
        select: &Select,
        fetcher: &dyn DocFetcher,
        collection: &Arc<CollectionVersion>,
        identity: Option<Did>,
    ) -> Result<JsonValue> {
        // Fetch all documents from the collection
        let docs = fetcher.get_all(&select.collection_name).await?;

        // Build document mapping for field access
        let mapping = plan::build_mapping(select, collection)?;

        // Convert storage documents to values for aggregation
        let mut plan_docs = documents_to_plan_docs(&docs, &mapping)?;

        let app_identity = identity.clone();
        // Apply ACP filtering when the collection is policy-backed.
        if let Some(ref policy) = collection.policy {
            let acp_identity = Identity::from(identity);
            let mut filtered = Vec::with_capacity(plan_docs.len());
            for doc in plan_docs {
                if let Some(doc_id_val) = doc.get(0) {
                    if let Some(doc_id) = doc_id_val.as_str() {
                        let has_access = self
                            .check_doc_access_for_read(
                                &acp_identity,
                                DocumentPermission::Read,
                                &policy.id,
                                &policy.resource_name,
                                doc_id,
                            )
                            .await
                            .map_err(|error| self.access_check_failure(error, |error| error))?;
                        if has_access {
                            filtered.push(doc);
                        }
                    }
                }
            }
            plan_docs = filtered;
        }
        let mut readable = Vec::with_capacity(plan_docs.len());
        for doc in plan_docs {
            let doc_id = doc.get(0).and_then(|value| value.as_str()).unwrap_or("");
            let may_read = self
                .app_may_read(app_identity.as_ref(), collection, doc_id)
                .await
                .map_err(|error| self.access_check_failure(error, |error| error))?;
            if may_read {
                readable.push(doc);
            }
        }
        plan_docs = readable;

        // For each aggregate in the select, compute its value
        // For top-level aggregates, we return a single object with aggregate results
        let mut result = serde_json::Map::new();

        for requestable in &select.fields {
            if let Requestable::Aggregate(agg) = requestable {
                let output_name = agg.output_name().to_string();

                // Get the target info
                let target = agg.targets.first();
                let field_name = target.and_then(|t| t.field_name.as_ref());
                let target_filter = target.and_then(|t| t.filter.as_ref());

                // Find field index in mapping
                let field_index = field_name.and_then(|name| mapping.first_index_of_name(name));

                // Apply filter if present
                let filtered_docs: Vec<&crate::planner::Doc> = if let Some(filter) = target_filter {
                    let mut matching = Vec::new();
                    for doc in &plan_docs {
                        // Convert Doc to fields Vec for filter evaluation
                        let fields: Vec<Option<JsonValue>> = (0..mapping.next_index())
                            .map(|i| doc.get(i).cloned())
                            .collect();
                        if filter.matches(&fields, &mapping)? {
                            matching.push(doc);
                        }
                    }
                    matching
                } else {
                    plan_docs.iter().collect()
                };

                // Compute the aggregate value
                let value = match agg.aggregate_type {
                    crate::mapper::AggregateType::Count => {
                        // Count documents (optionally filtered), or distinct
                        // groups when the target is grouped.
                        let count = match target.and_then(|t| t.group_by.as_ref()) {
                            Some(group_by) => distinct_group_count(
                                filtered_docs.iter().copied(),
                                &mapping,
                                &group_by.resolved_fields(collection)?,
                            ),
                            None => filtered_docs.len() as i64,
                        };
                        JsonValue::Number(count.into())
                    }
                    crate::mapper::AggregateType::Sum => {
                        if let Some(idx) = field_index {
                            // A whole `Float64` renders as an integer, so the
                            // field's schema keeps its sum in floats.
                            let float = target.is_some_and(|target| {
                                crate::plan::aggregate::target_stores_floats(collection, target)
                            });
                            let mut total = crate::plan::aggregate::SumTotal::default();
                            for number in filtered_docs
                                .iter()
                                .filter_map(|doc| doc.get(idx))
                                .filter_map(JsonValue::as_number)
                            {
                                total.offer_as(number, float);
                            }
                            total.to_integral_json()
                        } else {
                            JsonValue::Number(0.into())
                        }
                    }
                    crate::mapper::AggregateType::Average => {
                        if let Some(idx) = field_index {
                            // As AVG always accumulated: the rendered values
                            // in `f64`, counting only numbers.
                            let mut sum = 0.0;
                            let mut values = 0usize;
                            for value in filtered_docs
                                .iter()
                                .filter_map(|doc| doc.get(idx))
                                .filter_map(JsonValue::as_f64)
                            {
                                sum += value;
                                values += 1;
                            }
                            if values == 0 {
                                // Go DefraDB returns 0 for AVG of empty set
                                JsonValue::Number(0.into())
                            } else {
                                let avg = sum / values as f64;
                                JsonValue::Number(
                                    serde_json::Number::from_f64(avg).unwrap_or_else(|| 0.into()),
                                )
                            }
                        } else {
                            JsonValue::Number(0.into())
                        }
                    }
                    crate::mapper::AggregateType::Min => {
                        if let Some(idx) = field_index {
                            let mut min = Extremum::new(Extreme::Min);
                            for value in filtered_docs.iter().filter_map(|doc| doc.get(idx)) {
                                min.offer(value);
                            }
                            min.to_integral_json()
                        } else {
                            JsonValue::Null
                        }
                    }
                    crate::mapper::AggregateType::Max => {
                        if let Some(idx) = field_index {
                            let mut max = Extremum::new(Extreme::Max);
                            for value in filtered_docs.iter().filter_map(|doc| doc.get(idx)) {
                                max.offer(value);
                            }
                            max.to_integral_json()
                        } else {
                            JsonValue::Null
                        }
                    }
                    crate::mapper::AggregateType::Earliest
                    | crate::mapper::AggregateType::Latest => {
                        let mut extremum = DateExtremum::new(
                            agg.aggregate_type == crate::mapper::AggregateType::Latest,
                        );
                        if let Some(idx) = field_index {
                            for value in filtered_docs.iter().filter_map(|doc| doc.get(idx)) {
                                extremum.offer(value);
                            }
                        }
                        extremum.to_json()
                    }
                };

                result.insert(output_name, value);
            }
        }

        // Return the result object directly (not wrapped in an array)
        // The caller will insert this into the response with the aggregate name as key
        // But for top-level aggregates, we need the caller to extract the value
        // Actually, looking at execute_query_internal, it inserts result with select.field.output_name()
        // For { AVG(...) }, output_name is "AVG", and we're returning {"AVG": value}
        // So we'd get {"AVG": {"AVG": value}} which is wrong.
        // We need to return just the value.

        // For top-level aggregates, return the single aggregate value
        // (assumes single aggregate in top-level query)
        if let Some((_, value)) = result.into_iter().next() {
            Ok(value)
        } else {
            Ok(JsonValue::Null)
        }
    }

    /// Execute a top-level aggregate with filters that reference relations.
    ///
    /// This function uses the planner to build a join plan so relation data is
    /// available for filter evaluation, then counts the filtered results.
    /// Unlike `execute_top_level_aggregate`, this handles filters like:
    /// `_count(Book: {filter: {author: {age: {_gt: 30}}}})`
    pub(crate) async fn execute_top_level_aggregate_with_planner(
        &self,
        select: &Select,
        fetcher: &dyn DocFetcher,
        identity: Option<Did>,
        warnings: &mut Vec<GqlWarning>,
    ) -> Result<JsonValue> {
        use crate::mapper::AggregateType;

        // Get the aggregate info
        let agg = match select.fields.first() {
            Some(Requestable::Aggregate(a)) => a,
            _ => return Ok(JsonValue::Null),
        };
        let output_name = agg.output_name().to_string();
        let target = agg.targets.first();
        let target_filter = target.and_then(|t| t.filter.as_ref());
        let field_name = target.and_then(|t| t.field_name.as_ref());
        let group_by = target.and_then(|t| t.group_by.as_ref());
        let reads_dates = agg.aggregate_type.is_date_extreme()
            || target.is_some_and(|target| target.duration.is_some());

        // Create a modified select that fetches the collection with the filter applied.
        // This select returns documents (not aggregates), so the planner will build
        // a proper join plan with the relation filter.
        let collection_name = target
            .map(|t| t.host_name.clone())
            .unwrap_or_else(|| select.collection_name.clone());

        let collections_map = self.collections_map().await?;
        let group_fields = match group_by {
            Some(gb) => gb.resolved_fields(
                collections_map
                    .get(&collection_name)
                    .ok_or_else(|| QueryError::collection_not_found(&collection_name))?,
            )?,
            None => Vec::new(),
        };

        let mut select_fields = if let Some(spec) = target.and_then(|t| t.duration.as_ref()) {
            // A duration is computed into a column of its own.
            vec![Requestable::Duration(
                crate::mapper::DurationField::new(Default::default())
                    .with_spec(spec.clone())
                    .with_alias(spec.column_name()),
            )]
        } else if let Some(fname) = field_name {
            // For sum/avg/etc., we need the field value
            vec![Requestable::Field(crate::mapper::Field::new(fname.clone()))]
        } else {
            // For count, we just need any field to count docs
            vec![Requestable::Field(crate::mapper::Field::new(
                "_docID".to_string(),
            ))]
        };
        // Grouped targets need the grouped fields available to build group keys.
        for name in &group_fields {
            let already_selected = select_fields
                .iter()
                .any(|f| matches!(f, Requestable::Field(existing) if existing.name == *name));
            if !already_selected {
                select_fields.push(Requestable::Field(crate::mapper::Field::new(name.clone())));
            }
        }

        let filter_select = Select {
            collection_name: collection_name.clone(),
            field: crate::mapper::Field::new(collection_name.clone()),
            fields: select_fields,
            filter: target_filter.cloned(),
            // The documents a date calculation reads are the ones the
            // target's order, limit and offset choose.
            order_by: reads_dates
                .then(|| target.and_then(|t| t.order.clone()))
                .flatten(),
            limit: reads_dates
                .then(|| target.and_then(|t| t.limit.clone()))
                .flatten(),
            group_by: None,
            general_join: None,
            doc_ids: None,
            cid: None,
            depth: None,
            arrival_collection: None,
            arrival_after: 0,
            json_field: None,
            show_deleted: false,
            is_encrypted: false,
            exhaustive: false,
            selection_type: crate::mapper::SelectionType::Object,
            document_mapping: crate::document::DocumentMapping::default(),
            is_cursor: false,
            cursor_params: None,
            cursor_page_info: crate::mapper::CursorPageInfoFields::default(),
            cursor_aliases: crate::mapper::CursorAliases::default(),
        };

        // Execute with the planner to get filtered documents
        let index_estimates = match collections_map.get(&filter_select.collection_name) {
            Some(collection) => estimate_select(fetcher, collection, &filter_select).await?,
            None => None,
        };
        let fetcher_arc = FetcherWrapper::new(fetcher);
        let collections: Vec<CollectionVersion> =
            collections_map.values().map(|c| (**c).clone()).collect();

        let mut planner = Planner::new(collections)
            .with_request_time(self.request_time)
            .with_query_limits(self.query_limits)
            .with_fetcher(Arc::new(fetcher_arc))
            .with_acp(self.acp.clone(), identity)
            .with_dac_bypass(self.context().dac_bypass())
            .with_strict_access(self.context().strict_access_reads())
            .with_acp_registration_projection(self.acp_registration_projection.clone())
            .with_read_validator(self.read_validator.clone())
            .with_retry_inputs(self.retry_inputs.clone())
            .with_chunk_cut_cache(self.chunk_cuts.clone())
            .with_cutters(self.cutters.clone())
            .with_index_estimates(index_estimates);
        if let Some(ref lens_store) = self.lens_store {
            planner = planner.with_lens_store(lens_store.clone());
        }
        let plan_result = planner.plan_with_index_info(&filter_select)?;
        warnings.extend(plan_result.warnings);
        let mut plan = plan_result.plan;
        let mapping = plan.document_map().clone();

        // Execute the plan and collect results
        let outcome = async {
            plan.init().await?;
            plan.start().await?;

            let mut docs = Vec::new();
            while plan.next().await? {
                docs.push(plan.take_value());
            }
            Ok(docs)
        }
        .await;

        let docs = plan_drive::close_after(plan.as_mut(), outcome).await?;

        // A duration column is named by the render key it was selected under.
        let value_index = |name: &str| {
            mapping
                .first_index_of_name(name)
                .or_else(|| mapping.try_find_index_from_render_key(name))
        };

        // Compute the aggregate based on type
        let value = match agg.aggregate_type {
            AggregateType::Count => {
                let count = if group_by.is_some() {
                    distinct_group_count(docs.iter(), &mapping, &group_fields)
                } else {
                    docs.len() as i64
                };
                JsonValue::Number(count.into())
            }
            AggregateType::Sum => {
                if let Some(fname) = field_name {
                    if let Some(field_idx) = value_index(fname) {
                        let float = collections_map
                            .get(&collection_name)
                            .zip(target)
                            .is_some_and(|(collection, target)| {
                                crate::plan::aggregate::target_stores_floats(collection, target)
                            });
                        let mut total = crate::plan::aggregate::SumTotal::default();
                        for number in docs
                            .iter()
                            .filter_map(|doc| doc.get(field_idx))
                            .filter_map(JsonValue::as_number)
                        {
                            total.offer_as(number, float);
                        }
                        total.to_integral_json()
                    } else {
                        JsonValue::Number(0.into())
                    }
                } else {
                    JsonValue::Number(0.into())
                }
            }
            AggregateType::Average => {
                if let Some(fname) = field_name {
                    if let Some(field_idx) = value_index(fname) {
                        let mut sum = 0.0;
                        let mut count = 0usize;
                        for value in docs
                            .iter()
                            .filter_map(|doc| doc.get(field_idx))
                            .filter_map(JsonValue::as_f64)
                        {
                            sum += value;
                            count += 1;
                        }
                        if count == 0 {
                            JsonValue::Number(0.into())
                        } else {
                            let avg = sum / count as f64;
                            JsonValue::Number(
                                serde_json::Number::from_f64(avg).unwrap_or_else(|| 0.into()),
                            )
                        }
                    } else {
                        JsonValue::Number(0.into())
                    }
                } else {
                    JsonValue::Number(0.into())
                }
            }
            AggregateType::Min => {
                if let Some(fname) = field_name {
                    if let Some(field_idx) = value_index(fname) {
                        let mut min = Extremum::new(Extreme::Min);
                        for value in docs.iter().filter_map(|doc| doc.get(field_idx)) {
                            min.offer(value);
                        }
                        min.to_integral_json()
                    } else {
                        JsonValue::Null
                    }
                } else {
                    JsonValue::Null
                }
            }
            AggregateType::Max => {
                if let Some(fname) = field_name {
                    if let Some(field_idx) = value_index(fname) {
                        let mut max = Extremum::new(Extreme::Max);
                        for value in docs.iter().filter_map(|doc| doc.get(field_idx)) {
                            max.offer(value);
                        }
                        max.to_integral_json()
                    } else {
                        JsonValue::Null
                    }
                } else {
                    JsonValue::Null
                }
            }
            AggregateType::Earliest | AggregateType::Latest => {
                let mut extremum = DateExtremum::new(agg.aggregate_type == AggregateType::Latest);
                if let Some(field_idx) = field_name.and_then(|name| value_index(name)) {
                    for value in docs.iter().filter_map(|doc| doc.get(field_idx)) {
                        extremum.offer(value);
                    }
                }
                extremum.to_json()
            }
        };

        // Return just the value (not wrapped in an object with output_name)
        // The caller will insert this with the correct key
        let _ = output_name; // suppress unused warning
        Ok(value)
    }
}
