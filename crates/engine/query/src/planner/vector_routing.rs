//! Deciding whether a query can be answered by a vector index.
//!
//! Ported from Go's `tryRouteSimilarityToVectorIndex`. [`route`] never looks at
//! a filter; its callers decide what a filter means before calling it.
//!
//! A top-level select (`planner/builder/mod.rs`) is not routed when its filter
//! has conditions, as in Go. It reads its candidates through a secondary index
//! when one serves the filter, via a point read for an exact document ID, or by
//! scanning the collection. It scores every eligible match exactly, then sorts
//! and applies pagination. When the similarity field
//! has a vector index, the planner attaches the `VECTOR_INDEX_UNUSED` warning
//! with reason `filter`; a field without one never warns. That check runs
//! before [`route`], so a filtered query warns `filter` even when Go reports
//! `noLimit` or `multipleSimilarityFields`. An empty filter permits routing;
//! [`route`] still decides on the rest of its shape.
//!
//! An eligible one-to-many child select (`planner/joins/child_plan.rs`) can
//! route with a scalar filter. The child scan applies the filter and parent
//! scope before counting matches toward the page, widening the search when
//! necessary. Relation and `_alias` filters take the exact path. Child routing
//! decisions do not emit warnings.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use crate::executor::{GqlWarning, WARNING_CODE_VECTOR_INDEX_UNUSED};
use crate::mapper::{OrderDirection, Requestable, Select};
use schema::{DistanceMetric, IndexDescription, VectorIndexDescription};
use serde_json::Value as JsonValue;

/// The counters of one routed page: how many rows its read checks let through,
/// and how many it wants.
///
/// One page is shared by a routed scan and the read checks above it, through
/// two owners on opposite sides of the plan.
#[derive(Debug, Default)]
struct PageCounters {
    /// Rows the checks above the scan let through, this run.
    accepted: AtomicUsize,
    /// `limit + offset`, written by the scan when it opens its route. Zero
    /// until then, which reads as "no page counted yet".
    target: AtomicUsize,
}

/// How many rows of a routed page the read checks above the scan let through.
///
/// A routed scan fills a page of `k` candidates, but a document policy or an
/// app read check above it can hide some of them. Counting what the scan
/// emitted would leave the page short, because the scan cannot see the rows
/// that were dropped after it. The check above reports every row it yields
/// here instead, so the scan asks the index for more until this count reaches
/// `k`, and reads the collection when the index cannot supply them.
///
/// The page's size is here too, not only in the scan: the check above reads it
/// to decide whether pulling one more row could still fill the page.
#[derive(Debug, Clone, Default)]
pub struct AcceptedRows(Arc<PageCounters>);

impl AcceptedRows {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records one row the read checks above the scan let through.
    pub fn accept(&self) {
        self.0.accepted.fetch_add(1, Ordering::Relaxed);
    }

    /// The rows let through so far, this run.
    pub fn count(&self) -> usize {
        self.0.accepted.load(Ordering::Relaxed)
    }

    /// The page this counter fills, once the scan below has opened its route.
    pub fn target(&self) -> Option<usize> {
        match self.0.target.load(Ordering::Relaxed) {
            0 => None,
            target => Some(target),
        }
    }

    /// Say how many rows the page wants. The scan sets this when it opens its
    /// route, before the first row is pulled.
    pub fn set_target(&self, k: usize) {
        self.0.target.store(k, Ordering::Relaxed);
    }

    /// Drop the page size again, so the check above pulls freely: the scan
    /// stopped filling a page from the index and is reading the collection,
    /// where every row is a candidate and pipelining costs nothing.
    pub fn clear_target(&self) {
        self.0.target.store(0, Ordering::Relaxed);
    }

    /// Back to none, for the next run of the plan.
    pub fn reset(&self) {
        self.0.accepted.store(0, Ordering::Relaxed);
        self.0.target.store(0, Ordering::Relaxed);
    }
}

/// What a routable query resolved to.
#[derive(Debug, Clone, PartialEq)]
pub struct VectorRoute {
    /// The index to search.
    pub index_id: u32,
    /// The vector to search for.
    pub query_vector: Vec<f64>,
    /// How many documents the graph must return.
    ///
    /// `limit + offset`, because the offset skips results the graph still has
    /// to produce; the limit node applies the offset afterwards.
    pub k: usize,
}

/// Why a query was not routed. Diagnostic only, but it is what an explain
/// output needs in order to say something more useful than "no".
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{}", self.reason())]
pub enum NotRouted {
    /// No limit, so there is no `k` to ask for.
    NoLimit,
    /// No `_similarity` field, or more than one: with two, which drives the
    /// search is ambiguous.
    NotOneSimilarity,
    /// Not ordered by that similarity alone, descending. Descending because a
    /// larger cosine means nearer; alone because a second sort key would need
    /// documents beyond the `k` returned.
    NotOrderedBySimilarity,
    /// No vector index on the target field.
    NoVectorIndex,
    /// The query wants deleted documents; the index holds only live ones.
    ShowDeleted,
    /// The query vector's length does not match the index's declared
    /// dimensions. Scoring it would silently use the shared prefix only.
    DimensionMismatch { expected: u32, actual: usize },
    /// Several vector indexes on the field and no metric named to choose
    /// between them: which one answered would silently decide the results
    /// rather than just the cost.
    AmbiguousMetric,
    /// The query named a metric no vector index on the field was built with, so
    /// none of them ranks the way this query scores.
    MetricMismatch { requested: DistanceMetric },
}

impl NotRouted {
    /// The `reason` detail of a `VECTOR_INDEX_UNUSED` warning. Clients match on
    /// these, so they do not change once released. The first four are the
    /// reference's spellings; the last four are ours, for shapes it does not
    /// check.
    pub fn reason(&self) -> &'static str {
        match self {
            NotRouted::NoLimit => "noLimit",
            NotRouted::NotOneSimilarity => "multipleSimilarityFields",
            NotRouted::NotOrderedBySimilarity => "notOrderedBySimilarityDesc",
            NotRouted::NoVectorIndex => "noVectorIndex",
            NotRouted::ShowDeleted => "showDeleted",
            NotRouted::DimensionMismatch { .. } => "dimensionMismatch",
            NotRouted::AmbiguousMetric => "ambiguousMetric",
            NotRouted::MetricMismatch { .. } => "metricMismatch",
        }
    }
}

/// The query shape the decision is made from.
///
/// A plain description rather than a planner type, so the rule is testable
/// without building a plan, and so the caller decides how to extract it.
#[derive(Debug, Clone, Default)]
pub struct SimilarityQuery {
    /// `limit`, absent when the query has none.
    pub limit: Option<usize>,
    /// `offset`, zero when absent.
    pub offset: usize,
    /// Every `_similarity` field in the selection, by target field name and
    /// query vector.
    pub similarities: Vec<SimilarityField>,
    /// The sole order-by key, when the query has exactly one. Ordering by
    /// several keys is not routable, so anything else is represented as
    /// `None`.
    pub sole_order: Option<OrderKey>,
    /// Whether the query asks for deleted documents.
    pub show_deleted: bool,
}

/// One `_similarity` field in the selection.
#[derive(Debug, Clone, PartialEq)]
pub struct SimilarityField {
    /// The document field the vector is compared against.
    pub target_field: String,
    /// The vector to compare it to.
    pub vector: Vec<f64>,
    /// The name an order-by refers to: the alias when set, `SIMILARITY`
    /// otherwise. An alias-ordered query is therefore the same shape here as a
    /// directly-ordered one.
    pub output_name: String,
    /// The metric named by the query, selecting among several vector indexes on
    /// the field. `None` means the field's only index, or cosine when it has
    /// none.
    pub metric: Option<DistanceMetric>,
}

/// The single order-by key of a routable query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderKey {
    /// The name being ordered by.
    pub field: String,
    /// Descending is required.
    pub descending: bool,
}

/// The routable shape of a parsed query.
pub fn similarity_query(select: &Select) -> SimilarityQuery {
    SimilarityQuery {
        limit: select
            .limit
            .as_ref()
            .and_then(|limit| limit.limit)
            .map(|limit| limit as usize),
        offset: select
            .limit
            .as_ref()
            .map_or(0, |limit| limit.offset as usize),
        similarities: select
            .fields
            .iter()
            .filter_map(|field| match field {
                Requestable::Similarity(similarity) => Some(SimilarityField {
                    target_field: similarity.target_field.clone(),
                    vector: similarity.vector.clone(),
                    output_name: similarity.output_name().to_string(),
                    metric: similarity.metric,
                }),
                _ => None,
            })
            .collect(),
        sole_order: select
            .order_by
            .as_ref()
            .and_then(|order| match order.conditions.as_slice() {
                [condition] => condition.fields.first().map(|field| OrderKey {
                    field: field.clone(),
                    descending: condition.direction == OrderDirection::Desc,
                }),
                _ => None,
            }),
        show_deleted: select.show_deleted,
    }
}

/// Decides whether `query` can be answered by one of `indexes`.
pub fn route(query: &SimilarityQuery, indexes: &[IndexDescription]) -> crate::Result<VectorRoute> {
    route_raw(query, indexes).map_err(crate::error::QueryError::from)
}

pub(crate) fn route_raw(
    query: &SimilarityQuery,
    indexes: &[IndexDescription],
) -> Result<VectorRoute, NotRouted> {
    route_candidate(query, indexes).map(RouteCandidate::into_owned)
}

/// Borrow the query vector until the planner accepts the page.
pub(super) struct RouteCandidate<'a> {
    index_id: u32,
    query_vector: &'a [f64],
    k: usize,
}

impl RouteCandidate<'_> {
    pub(super) fn into_owned(self) -> VectorRoute {
        VectorRoute {
            index_id: self.index_id,
            query_vector: self.query_vector.to_vec(),
            k: self.k,
        }
    }
}

pub(super) fn route_candidate<'a>(
    query: &'a SimilarityQuery,
    indexes: &[IndexDescription],
) -> Result<RouteCandidate<'a>, NotRouted> {
    if query.show_deleted {
        return Err(NotRouted::ShowDeleted);
    }

    let limit = query
        .limit
        .filter(|limit| *limit > 0)
        .ok_or(NotRouted::NoLimit)?;

    let [similarity] = query.similarities.as_slice() else {
        return Err(NotRouted::NotOneSimilarity);
    };

    let order = query
        .sole_order
        .as_ref()
        .ok_or(NotRouted::NotOrderedBySimilarity)?;
    if !order.descending || order.field != similarity.output_name {
        return Err(NotRouted::NotOrderedBySimilarity);
    }

    let (index_id, vector) =
        vector_index_for_raw(indexes, &similarity.target_field, similarity.metric)?;

    // A wrong-length query would be scored on its shared leading elements
    // only, which is silently wrong rather than merely approximate. Zero
    // dimensions means an embedding model fixes the length, so nothing to
    // check against yet.
    if vector.dimensions > 0 && similarity.vector.len() != vector.dimensions as usize {
        return Err(NotRouted::DimensionMismatch {
            expected: vector.dimensions,
            actual: similarity.vector.len(),
        });
    }

    Ok(RouteCandidate {
        index_id,
        query_vector: &similarity.vector,
        k: limit.saturating_add(query.offset),
    })
}

/// The warning a declined routing raises, or `None` when there is nothing worth
/// saying.
///
/// `NoVectorIndex` produces nothing: a query scoring an unindexed field has no
/// index to miss, so warning about it would be noise on every ordinary
/// similarity query. That precision condition is the whole design; steady-state
/// noise has to be zero or the channel gets ignored.
pub fn vector_index_unused_warning(reason: &NotRouted, field: &str) -> Option<GqlWarning> {
    if matches!(reason, NotRouted::NoVectorIndex) {
        return None;
    }
    Some(build_warning(reason.reason(), field))
}

/// The `VECTOR_INDEX_UNUSED` warning for a query whose filter the vector index
/// path cannot serve, which keeps it from ever reaching `route()`. Go's own
/// planner calls this shape `filter`.
pub fn vector_index_unused_warning_for_filter(field: &str) -> GqlWarning {
    build_warning("filter", field)
}

/// A top-k scan would discard inputs needed to calculate the aggregate.
pub(super) fn vector_index_unused_warning_for_aggregate(field: &str) -> GqlWarning {
    build_warning("globalAggregate", field)
}

/// The `VECTOR_INDEX_UNUSED` warning for a fetcher that does not support
/// vector search, which keeps the query from ever reaching `route()`. Ours:
/// the reference has no fetcher abstraction to decline through.
pub fn vector_index_unused_warning_for_unsupported_fetcher(field: &str) -> GqlWarning {
    build_warning("unsupportedFetcher", field)
}

fn build_warning(reason: &str, field: &str) -> GqlWarning {
    let mut detail = serde_json::Map::new();
    detail.insert("field".to_string(), JsonValue::String(field.to_string()));
    detail.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    GqlWarning {
        code: WARNING_CODE_VECTOR_INDEX_UNUSED.to_string(),
        message: format!("similarity query on field '{field}' did not use the vector index"),
        detail: Some(detail),
    }
}

/// The first entry in `similarities` whose field has a vector index, or `None`
/// when none do (including when `similarities` is empty).
///
/// This is the field a `VECTOR_INDEX_UNUSED` warning names: a field without an
/// index has no index to have missed, so nothing about it is worth reporting,
/// however the rest of the query is shaped.
pub fn first_indexed_similarity<'a>(
    similarities: &'a [SimilarityField],
    indexes: &[IndexDescription],
) -> Option<&'a str> {
    similarities
        .iter()
        .find(|field| !vector_indexes_on(indexes, &field.target_field).is_empty())
        .map(|field| field.target_field.as_str())
}

/// The metric a `SIMILARITY` on `field_name` is scored by.
///
/// The metric the query names, when it names one, whether or not the field
/// carries an index built with it: an unindexed or mismatched field still
/// scores by what the query asked for. Otherwise the field's vector index
/// metric, or cosine when it has none, matching the reference. A field
/// carrying several indexes and no named metric scores by the first, since
/// scoring has to produce something and routing has already declined for that
/// shape. Routing and the unrouted scan both resolve through here, so the
/// ranking a query gets does not depend on whether the index was used.
pub fn scoring_metric(
    indexes: &[IndexDescription],
    field_name: &str,
    requested: Option<DistanceMetric>,
) -> DistanceMetric {
    if let Some(metric) = requested {
        return metric;
    }
    vector_indexes_on(indexes, field_name)
        .first()
        .map(|(_, vector)| vector.metric)
        .unwrap_or_default()
}

/// The vector index that answers a `SIMILARITY` on `field_name` under
/// `requested`.
///
/// With no metric named, the field's only index answers; a field carrying
/// several is ambiguous, since which one answered would silently decide the
/// results rather than just the cost. With one named, the index built with that
/// metric answers, and no such index is a mismatch rather than a fallback.
pub fn vector_index_for(
    indexes: &[IndexDescription],
    field_name: &str,
    requested: Option<DistanceMetric>,
) -> crate::Result<(u32, VectorIndexDescription)> {
    vector_index_for_raw(indexes, field_name, requested).map_err(crate::error::QueryError::from)
}

fn vector_index_for_raw(
    indexes: &[IndexDescription],
    field_name: &str,
    requested: Option<DistanceMetric>,
) -> Result<(u32, VectorIndexDescription), NotRouted> {
    let candidates = vector_indexes_on(indexes, field_name);

    match requested {
        Some(metric) => candidates
            .iter()
            .find(|(_, vector)| vector.metric == metric)
            .copied()
            .ok_or(if candidates.is_empty() {
                NotRouted::NoVectorIndex
            } else {
                NotRouted::MetricMismatch { requested: metric }
            }),
        None => match candidates.as_slice() {
            [] => Err(NotRouted::NoVectorIndex),
            [only] => Ok(*only),
            _ => Err(NotRouted::AmbiguousMetric),
        },
    }
}

/// Every vector index on `field_name`, in index order.
fn vector_indexes_on(
    indexes: &[IndexDescription],
    field_name: &str,
) -> Vec<(u32, VectorIndexDescription)> {
    indexes
        .iter()
        .filter_map(|index| {
            let vector = index.vector()?;
            let indexes_field = index
                .fields
                .first()
                .is_some_and(|field| field.name == field_name);
            indexes_field.then_some((index.id, *vector))
        })
        .collect()
}
