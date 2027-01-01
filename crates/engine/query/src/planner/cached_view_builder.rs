//! Cached view plan builder for materialized views.
//!
//! Materialized views store query results in a cache. This module builds
//! execution plans that read from the cache instead of executing live queries.

use rapidhash::{HashMapExt, RapidHashMap};

use crate::document::DocumentMapping;
use crate::error::Result;
use crate::mapper::{Limit, OrderBy, Select};
use crate::plan::{CachedViewFetcher, LimitNode, OrderByNode, SelectNode};
use crate::planner::{PlanNode, PlanResult, Planner};

/// `plan`, the rows of a view, in the order and page a query of the view
/// asks for.
pub(super) fn order_and_limit(
    mut plan: Box<dyn PlanNode>,
    order_by: Option<&OrderBy>,
    limit: Option<&Limit>,
    mapping: &DocumentMapping,
) -> Box<dyn PlanNode> {
    // A limit of 0 is none.
    let count = limit.and_then(|limit| limit.limit.filter(|count| *count > 0));
    let offset = limit.map_or(0, |limit| limit.offset);
    if let Some(order_by) = order_by {
        plan = Box::new(
            OrderByNode::new(plan, order_by.clone(), mapping.clone())
                .with_fetch_limit(count, offset),
        );
    }
    if count.is_some() || offset > 0 {
        plan = Box::new(LimitNode::new(plan, count, offset));
    }
    plan
}

impl Planner {
    /// Build a plan for a materialized view.
    ///
    /// Instead of executing the view's query, this reads cached results
    /// from the view cache storage. The CachedViewFetcher loads pre-computed
    /// results and applies any user-specified filters.
    pub(crate) fn build_cached_view_plan(
        &self,
        select: &Select,
        collection: &schema::CollectionVersion,
    ) -> Result<PlanResult> {
        // Build the target (view) mapping
        let mapping = self.build_mapping(select, collection)?;

        // Create the cached view fetcher
        let mut fetcher =
            CachedViewFetcher::new(collection.root_id, collection.name.clone(), mapping.clone());

        // Attach the document fetcher if available (for loading cache entries)
        if let Some(doc_fetcher) = &self.fetcher {
            fetcher = fetcher.with_fetcher(doc_fetcher.clone());
        }

        // Wrap in SelectNode (matches Go's structure: selectNode -> scanNode)
        let plan: Box<dyn PlanNode> = if let Some(ref filter) = select.filter {
            Box::new(
                SelectNode::new(Box::new(fetcher), mapping.clone()).with_filter(filter.clone()),
            )
        } else {
            Box::new(SelectNode::new(Box::new(fetcher), mapping.clone()))
        };

        // Stored rows come in row key order, so an order with no keys of its
        // own is already theirs.
        let order_by = select.order_by.as_ref().filter(|order| !order.is_empty());
        let plan = order_and_limit(plan, order_by, select.limit.as_ref(), &mapping);

        Ok(PlanResult {
            plan,
            index_scan: None,
            ordering_only_fields: Vec::new(),
            aggregate_internal_keys: RapidHashMap::new(),
            warnings: Vec::new(),
        })
    }
}
