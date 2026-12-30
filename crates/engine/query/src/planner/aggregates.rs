//! Aggregate and similarity node building utilities
//!
//! Contains methods for adding aggregate nodes (count, sum, avg, min, max)
//! and similarity nodes to query plans.

use rapidhash::RapidHashMap;

use crate::document::DocumentMapping;
use crate::error::{QueryError, Result};
use crate::mapper::{
    Aggregate, AggregateTarget, AggregateType, Filter, Limit, OrderBy, Requestable, Select,
};
use crate::plan::aggregate::{
    target_stores_floats_in, AggregateNode, AggregateOp, NumericSourceMeta,
};
use crate::plan::{
    AverageNode, AvgSourceMeta, BM25Node, CountNode, CountSourceMeta, DurationNode, EarliestNode,
    LatestNode, MaxNode, MaxSourceMeta, MinNode, MinSourceMeta, SimilarityNode, SumNode,
    SumSourceMeta,
};
use crate::planner::PlanNode;
use schema::{FieldKind, ScalarArrayKind};

use super::builder::Planner;

impl Planner {
    /// Add SimilarityNode(s) to the plan for each _similarity field in the select.
    ///
    /// Each one scores the document's vector field against the query vector
    /// under the metric that field's vector index was built with, so a query
    /// that misses the routed shape still ranks the collection the way the
    /// index would have. A field whose embedding lives on the collection's
    /// chunks is left to [`Self::add_chunk_similarity_nodes`].
    pub(super) fn add_similarity_nodes(
        &self,
        mut plan: Box<dyn PlanNode>,
        select: &Select,
        mapping: &DocumentMapping,
        collection: &schema::CollectionVersion,
    ) -> Result<Box<dyn PlanNode>> {
        let indexes = &collection.indexes;
        for field in &select.fields {
            if let Requestable::Similarity(sim) = field {
                if self.chunk_target(collection, sim).is_some() {
                    continue;
                }
                let field_index =
                    mapping
                        .first_index_of_name(&sim.target_field)
                        .ok_or_else(|| {
                            QueryError::internal(format!(
                                "similarity target field '{}' not found in mapping",
                                sim.target_field
                            ))
                        })?;

                let similarity_index = mapping
                    .try_find_index_from_render_key(sim.output_name())
                    .ok_or_else(|| {
                        QueryError::internal(format!(
                            "similarity output '{}' not found in mapping render keys",
                            sim.output_name()
                        ))
                    })?;

                plan = Box::new(SimilarityNode::new(
                    plan,
                    mapping.clone(),
                    field_index,
                    similarity_index,
                    sim.vector.clone(),
                    crate::planner::vector_routing::scoring_metric(
                        indexes,
                        &sim.target_field,
                        sim.metric,
                    )
                    .engine_metric(),
                    collection
                        .field_by_name(&sim.target_field)
                        .is_some_and(|field| {
                            matches!(
                                field.kind,
                                FieldKind::ScalarArray(
                                    ScalarArrayKind::Float32Array
                                        | ScalarArrayKind::NillableFloat32Array
                                )
                            )
                        }),
                ));
            }
        }
        Ok(plan)
    }

    /// Add a DurationNode to the plan for each duration the select computes
    /// over its own documents: each `DURATION` field, and each aggregate of a
    /// duration over the collection or its groups.
    ///
    /// They are added after the permission filter, so a duration is only ever
    /// measured on a row the reader may read.
    pub(super) fn add_duration_nodes(
        &self,
        plan: Box<dyn PlanNode>,
        select: &Select,
        mapping: &DocumentMapping,
    ) -> Result<Box<dyn PlanNode>> {
        let mut plan = self.add_duration_field_nodes(plan, select, mapping)?;
        let mut aggregated: Vec<String> = Vec::new();
        for (agg, host) in own_document_aggregates(select) {
            for target in &agg.targets {
                let Some(spec) = &target.duration else {
                    continue;
                };
                if !target_reads_own_documents(target, host) {
                    continue;
                }
                let column = spec.column_name();
                if aggregated.contains(&column) {
                    continue;
                }
                let index = mapping.first_index_of_name(&column).ok_or_else(|| {
                    QueryError::internal(format!("duration column '{column}' not found in mapping"))
                })?;
                plan = Box::new(DurationNode::new(
                    plan,
                    mapping.clone(),
                    spec.clone(),
                    self.request_now(),
                    index,
                )?);
                aggregated.push(column);
            }
        }
        Ok(plan)
    }

    /// Add a DurationNode to the plan for each `DURATION` field of the select.
    pub(super) fn add_duration_field_nodes(
        &self,
        mut plan: Box<dyn PlanNode>,
        select: &Select,
        mapping: &DocumentMapping,
    ) -> Result<Box<dyn PlanNode>> {
        for field in &select.fields {
            let Requestable::Duration(duration) = field else {
                continue;
            };
            let spec = duration
                .spec
                .clone()
                .ok_or_else(|| QueryError::execution("DURATION needs a from, a to and a unit"))?;
            let index = mapping
                .try_find_index_from_render_key(duration.output_name())
                .ok_or_else(|| {
                    QueryError::internal(format!(
                        "duration output '{}' not found in mapping render keys",
                        duration.output_name()
                    ))
                })?;
            plan = Box::new(DurationNode::new(
                plan,
                mapping.clone(),
                spec,
                self.request_now(),
                index,
            )?);
        }
        Ok(plan)
    }

    /// Add BM25Node(s) to the plan for each BM25 field in the select.
    ///
    /// Scores are pre-computed from the inverted index and injected here.
    /// `reads_gated` is whether a permission filter below `plan` hides rows from
    /// the reader, which decides what a node may report of its search.
    pub(super) fn add_bm25_nodes(
        &self,
        mut plan: Box<dyn PlanNode>,
        select: &Select,
        mapping: &DocumentMapping,
        scope_path: &[String],
        reads_gated: bool,
    ) -> Result<Box<dyn PlanNode>> {
        for field in &select.fields {
            if let Requestable::FullTextSearch(fts) = field {
                let score_index = mapping
                    .try_find_index_from_render_key(fts.output_name())
                    .ok_or_else(|| {
                        QueryError::internal(format!(
                            "BM25 score output '{}' not found in mapping render keys",
                            fts.output_name()
                        ))
                    })?;

                let score_key = Planner::fts_score_key(scope_path, fts.output_name());
                let precomputed = self.fts_scores.get(&score_key).cloned().unwrap_or_default();

                plan = Box::new(BM25Node::new(
                    plan,
                    mapping.clone(),
                    score_index,
                    fts.query.clone(),
                    precomputed,
                    reads_gated,
                ));
            }
        }
        Ok(plan)
    }

    /// Add aggregate nodes to the plan based on the select's aggregate fields.
    ///
    /// Handles three types of aggregates:
    /// - Simple field aggregates (e.g., _sum(field: age))
    /// - Group aggregates (e.g., _sum(_group: {field: age}))
    /// - Relation aggregates (e.g., _sum(articles: {field: pages}))
    ///
    /// Relation and inline-array aggregates are handled by iterating through
    /// the JSON array stored in the relation/array field.
    pub(super) fn add_aggregate_nodes(
        &self,
        mut plan: Box<dyn PlanNode>,
        select: &Select,
        mapping: &DocumentMapping,
        aggregate_internal_keys: &RapidHashMap<String, (String, String)>,
    ) -> Result<Box<dyn PlanNode>> {
        for field in &select.fields {
            if let Requestable::Aggregate(agg) = field {
                let agg_index = mapping
                    .try_find_index_from_render_key(agg.output_name())
                    .ok_or_else(|| {
                        QueryError::internal(format!(
                            "aggregate '{}' not found in document mapping render keys - this is a bug",
                            agg.output_name()
                        ))
                    })?;

                let mut is_array_aggregate = false;
                let mut array_field_index = 0usize;
                let mut target_field_name = String::new();
                let mut child_target = None;
                let mut field_index = 0usize;

                if !agg.targets.is_empty() {
                    let target = &agg.targets[0];
                    let host_name = &target.host_name;

                    if host_name == "GROUP" {
                        if let Some(ref fname) = target.field_name {
                            // A date calculation reads a stored date only, so a name
                            // it is given is a field, even one such as `EARLIEST`.
                            let is_aggregate_name = !agg.aggregate_type.is_date_extreme()
                                && matches!(
                                    fname.as_str(),
                                    "COUNT" | "SUM" | "AVG" | "MIN" | "MAX" | "EARLIEST" | "LATEST"
                                );
                            if is_aggregate_name || mapping.first_index_of_name(fname).is_none() {
                                is_array_aggregate = true;
                                array_field_index =
                                    mapping.first_index_of_name("GROUP").unwrap_or(0);
                                target_field_name = fname.clone();
                            } else {
                                field_index =
                                    mapping.first_index_of_name(fname).ok_or_else(|| {
                                        QueryError::execution(format!(
                                            "aggregate target field '{}' not found in mapping",
                                            fname
                                        ))
                                    })?;
                            }
                        }
                    } else if !host_name.is_empty() {
                        let internal_index = aggregate_internal_keys
                            .get(agg.output_name())
                            .and_then(|(_, key)| mapping.try_find_index_from_render_key(key));
                        if let Some(idx) =
                            internal_index.or_else(|| mapping.first_index_of_name(host_name))
                        {
                            is_array_aggregate = true;
                            array_field_index = idx;
                            target_field_name = target.field_name.clone().unwrap_or_default();
                            child_target = Some(target.clone());
                        }
                    } else if let Some(ref fname) = target.field_name {
                        field_index = mapping.first_index_of_name(fname).ok_or_else(|| {
                            QueryError::execution(format!(
                                "aggregate target field '{}' not found in mapping",
                                fname
                            ))
                        })?;
                    }
                }

                let target_filter = if !agg.targets.is_empty() {
                    agg.targets[0].filter.clone()
                } else {
                    None
                };
                let target_limit = if !agg.targets.is_empty() {
                    agg.targets[0].limit.clone()
                } else {
                    None
                };
                // The documents of a group are ordered before the limit takes its page.
                let target_order = agg
                    .targets
                    .first()
                    .filter(|target| target.host_name == "GROUP")
                    .and_then(|target| target.order.clone());

                match agg.aggregate_type {
                    AggregateType::Count => {
                        let mut node = CountNode::new(plan, mapping.clone(), agg_index);
                        if is_array_aggregate {
                            node = node.with_child_aggregate_source(
                                array_field_index,
                                target_field_name.clone(),
                            );
                            if let Some(target) = child_target.clone() {
                                node = node.with_child_aggregate_target(target);
                            }
                        }
                        if let Some(ref filter) = target_filter {
                            node = node.with_filter(filter.clone());
                        }
                        if let Some(limit) = target_limit {
                            node = node.with_limit(limit);
                        }
                        if let Some(order) = target_order.clone() {
                            node = node.with_order(order);
                        }
                        let sources: Vec<CountSourceMeta> = agg
                            .targets
                            .iter()
                            .map(|target| CountSourceMeta {
                                field_name: if !target.host_name.is_empty() {
                                    target.host_name.clone()
                                } else {
                                    select.collection_name.clone()
                                },
                                filter: target.filter.clone(),
                                is_inline_array: is_array_aggregate && target.field_name.is_none(),
                            })
                            .collect();
                        node = node.with_sources(sources);
                        plan = Box::new(node);
                    }
                    AggregateType::Sum => {
                        let mut node = SumNode::new(plan, mapping.clone(), field_index, agg_index);
                        if let Some(collection) = self.get_collection(&select.collection_name) {
                            let float = agg.targets.first().is_some_and(|target| {
                                target_stores_floats_in(select, &collection, target)
                            });
                            node = node.with_float(float);
                        }
                        if is_array_aggregate {
                            node = node.with_child_aggregate_source(
                                array_field_index,
                                target_field_name.clone(),
                            );
                            if let Some(target) = child_target.clone() {
                                node = node.with_child_aggregate_target(target);
                            }
                        }
                        if let Some(ref filter) = target_filter {
                            node = node.with_filter(filter.clone());
                        }
                        if let Some(limit) = target_limit {
                            node = node.with_limit(limit);
                        }
                        if let Some(order) = target_order.clone() {
                            node = node.with_order(order);
                        }
                        let sources: Vec<SumSourceMeta> = agg
                            .targets
                            .iter()
                            .map(|target| SumSourceMeta {
                                field_name: if !target.host_name.is_empty() {
                                    target.host_name.clone()
                                } else {
                                    select.collection_name.clone()
                                },
                                child_field_name: target.field_name.clone(),
                                filter: target.filter.clone(),
                                is_inline_array: is_array_aggregate && target.field_name.is_none(),
                            })
                            .collect();
                        node = node.with_sources(sources);
                        plan = Box::new(node);
                    }
                    AggregateType::Average => {
                        let mut node =
                            AverageNode::new(plan, mapping.clone(), field_index, agg_index)
                                .with_nulls_paged(
                                    agg.targets
                                        .first()
                                        .is_some_and(|target| target.duration.is_some()),
                                );
                        if is_array_aggregate {
                            node = node.with_child_aggregate_source(
                                array_field_index,
                                target_field_name.clone(),
                            );
                            if let Some(target) = child_target.clone() {
                                node = node.with_child_aggregate_target(target);
                            }
                        }
                        if let Some(ref filter) = target_filter {
                            node = node.with_filter(filter.clone());
                        }
                        if let Some(limit) = target_limit {
                            node = node.with_limit(limit);
                        }
                        if let Some(order) = target_order.clone() {
                            node = node.with_order(order);
                        }
                        let sources: Vec<AvgSourceMeta> = agg
                            .targets
                            .iter()
                            .map(|target| AvgSourceMeta {
                                field_name: if !target.host_name.is_empty() {
                                    target.host_name.clone()
                                } else {
                                    select.collection_name.clone()
                                },
                                child_field_name: target.field_name.clone(),
                                filter: target.filter.clone(),
                                is_inline_array: is_array_aggregate && target.field_name.is_none(),
                            })
                            .collect();
                        node = node.with_sources(sources);
                        plan = Box::new(node);
                    }
                    AggregateType::Min => {
                        let mut node = MinNode::new(plan, mapping.clone(), field_index, agg_index);
                        if is_array_aggregate {
                            node = node.with_child_aggregate_source(
                                array_field_index,
                                target_field_name.clone(),
                            );
                            if let Some(target) = child_target.clone() {
                                node = node.with_child_aggregate_target(target);
                            }
                        }
                        if let Some(ref filter) = target_filter {
                            node = node.with_filter(filter.clone());
                        }
                        if let Some(limit) = target_limit {
                            node = node.with_limit(limit);
                        }
                        if let Some(order) = target_order.clone() {
                            node = node.with_order(order);
                        }
                        let sources: Vec<MinSourceMeta> = agg
                            .targets
                            .iter()
                            .map(|target| MinSourceMeta {
                                field_name: if !target.host_name.is_empty() {
                                    target.host_name.clone()
                                } else {
                                    select.collection_name.clone()
                                },
                                child_field_name: target.field_name.clone(),
                                filter: target.filter.clone(),
                                is_inline_array: is_array_aggregate && target.field_name.is_none(),
                            })
                            .collect();
                        node = node.with_sources(sources);
                        plan = Box::new(node);
                    }
                    AggregateType::Max => {
                        let mut node = MaxNode::new(plan, mapping.clone(), field_index, agg_index);
                        if is_array_aggregate {
                            node = node.with_child_aggregate_source(
                                array_field_index,
                                target_field_name.clone(),
                            );
                            if let Some(target) = child_target.clone() {
                                node = node.with_child_aggregate_target(target);
                            }
                        }
                        if let Some(ref filter) = target_filter {
                            node = node.with_filter(filter.clone());
                        }
                        if let Some(limit) = target_limit {
                            node = node.with_limit(limit);
                        }
                        if let Some(order) = target_order.clone() {
                            node = node.with_order(order);
                        }
                        let sources: Vec<MaxSourceMeta> = agg
                            .targets
                            .iter()
                            .map(|target| MaxSourceMeta {
                                field_name: if !target.host_name.is_empty() {
                                    target.host_name.clone()
                                } else {
                                    select.collection_name.clone()
                                },
                                child_field_name: target.field_name.clone(),
                                filter: target.filter.clone(),
                                is_inline_array: is_array_aggregate && target.field_name.is_none(),
                            })
                            .collect();
                        node = node.with_sources(sources);
                        plan = Box::new(node);
                    }
                    AggregateType::Earliest | AggregateType::Latest => {
                        let source = DateAggregateSource {
                            array: is_array_aggregate.then_some((
                                array_field_index,
                                target_field_name.clone(),
                                child_target.clone(),
                            )),
                            filter: target_filter,
                            limit: target_limit,
                            order: target_order,
                            sources: agg
                                .targets
                                .iter()
                                .map(|target| NumericSourceMeta {
                                    field_name: if !target.host_name.is_empty() {
                                        target.host_name.clone()
                                    } else {
                                        select.collection_name.clone()
                                    },
                                    child_field_name: target.field_name.clone(),
                                    filter: target.filter.clone(),
                                    is_inline_array: is_array_aggregate
                                        && target.field_name.is_none(),
                                })
                                .collect(),
                        };
                        plan = if agg.aggregate_type == AggregateType::Earliest {
                            source.wrap(EarliestNode::new(
                                plan,
                                mapping.clone(),
                                field_index,
                                agg_index,
                            ))
                        } else {
                            source.wrap(LatestNode::new(
                                plan,
                                mapping.clone(),
                                field_index,
                                agg_index,
                            ))
                        };
                    }
                }
            }
        }
        Ok(plan)
    }
}

/// The aggregates that read the documents of `select` itself: its own, and
/// those inside its `GROUP`s, each with the select it is written in.
pub(crate) fn own_document_aggregates(select: &Select) -> Vec<(&Aggregate, &Select)> {
    let mut found = Vec::new();
    for field in &select.fields {
        match field {
            Requestable::Aggregate(agg) => found.push((agg, select)),
            Requestable::Select(group) if group.collection_name == "GROUP" => {
                found.extend(own_document_aggregates(group));
            }
            Requestable::Select(_)
            | Requestable::Field(_)
            | Requestable::Similarity(_)
            | Requestable::FullTextSearch(_)
            | Requestable::Duration(_) => {}
        }
    }
    found
}

/// Whether an aggregate target reads the documents of the select itself, its
/// own or its groups', rather than those of a relation.
pub(crate) fn target_reads_own_documents(target: &AggregateTarget, select: &Select) -> bool {
    target.host_name.is_empty()
        || target.host_name == "GROUP"
        || target.host_name == select.collection_name
}

/// What an EARLIEST or LATEST node reads, set on it as the other aggregates' are.
struct DateAggregateSource {
    array: Option<(usize, String, Option<AggregateTarget>)>,
    filter: Option<Filter>,
    limit: Option<Limit>,
    order: Option<OrderBy>,
    sources: Vec<NumericSourceMeta>,
}

impl DateAggregateSource {
    fn wrap<Op>(self, mut node: AggregateNode<Op>) -> Box<dyn PlanNode>
    where
        Op: AggregateOp<SourceMeta = NumericSourceMeta>,
    {
        if let Some((index, field_name, target)) = self.array {
            node = node.with_child_aggregate_source(index, field_name);
            if let Some(target) = target {
                node = node.with_child_aggregate_target(target);
            }
        }
        if let Some(filter) = self.filter {
            node = node.with_filter(filter);
        }
        if let Some(limit) = self.limit {
            node = node.with_limit(limit);
        }
        if let Some(order) = self.order {
            node = node.with_order(order);
        }
        Box::new(node.with_sources(self.sources))
    }
}
