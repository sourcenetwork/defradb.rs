//! Cached view plan builder for materialized views.
//!
//! Materialized views store query results in a cache. This module builds
//! execution plans that read from the cache instead of executing live queries.

use rapidhash::{HashMapExt, RapidHashMap};

use crate::error::Result;
use crate::mapper::Select;
use crate::plan::{CachedViewFetcher, LimitNode, OrderByNode, SelectNode};
use crate::planner::{PlanNode, PlanResult, Planner};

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
        self.validate_nested_select_fields(select, collection)?;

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
        let mut plan: Box<dyn PlanNode> = if let Some(ref filter) = select.filter {
            Box::new(
                SelectNode::new(Box::new(fetcher), mapping.clone()).with_filter(filter.clone()),
            )
        } else {
            Box::new(SelectNode::new(Box::new(fetcher), mapping.clone()))
        };

        if let Some(ref order_by) = select.order_by {
            let mut order = OrderByNode::new(plan, order_by.clone(), mapping.clone());
            if let Some(ref limit) = select.limit {
                order =
                    order.with_fetch_limit(limit.limit.filter(|limit| *limit > 0), limit.offset);
            }
            plan = Box::new(order);
        }

        if let Some(ref limit) = select.limit {
            let effective_limit = limit.limit.filter(|limit| *limit > 0);
            if effective_limit.is_some() || limit.offset > 0 {
                plan = Box::new(LimitNode::new(plan, effective_limit, limit.offset));
            }
        }

        Ok(PlanResult {
            plan,
            index_scan: None,
            ordering_only_fields: Vec::new(),
            aggregate_internal_keys: RapidHashMap::new(),
            warnings: Vec::new(),
        })
    }
}
