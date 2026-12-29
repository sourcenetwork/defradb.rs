//! Cached view plan builder for materialized views.
//!
//! Materialized views store query results in a cache. This module builds
//! execution plans that read from the cache instead of executing live queries.

use rapidhash::{HashMapExt, RapidHashMap};

use crate::document::DocumentMapping;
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
        // Build the target (view) mapping
        Self::check_date_maths_of_view(select)?;
        let mut mapping = self.build_mapping(select, collection)?;
        Self::keep_view_duration_fields(select, collection, &mut mapping);

        // Create the cached view fetcher
        let mut fetcher =
            CachedViewFetcher::new(collection.root_id, collection.name.clone(), mapping.clone());

        // Attach the document fetcher if available (for loading cache entries)
        if let Some(doc_fetcher) = &self.fetcher {
            fetcher = fetcher.with_fetcher(doc_fetcher.clone());
        }

        let cached = self.add_duration_field_nodes(Box::new(fetcher), select, &mapping)?;

        // Wrap in SelectNode (matches Go's structure: selectNode -> scanNode)
        let plan: Box<dyn PlanNode> = if let Some(ref filter) = select.filter {
            Box::new(SelectNode::new(cached, mapping.clone()).with_filter(filter.clone()))
        } else {
            Box::new(SelectNode::new(cached, mapping.clone()))
        };

        Ok(PlanResult {
            plan: Self::order_and_limit_view(plan, select, &mapping),
            index_scan: None,
            ordering_only_fields: Vec::new(),
            aggregate_internal_keys: RapidHashMap::new(),
            warnings: Vec::new(),
        })
    }

    /// `plan` ordered, then limited, as the outer select of a query of a view asks.
    pub(super) fn order_and_limit_view(
        mut plan: Box<dyn PlanNode>,
        select: &Select,
        mapping: &DocumentMapping,
    ) -> Box<dyn PlanNode> {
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
        plan
    }
}
