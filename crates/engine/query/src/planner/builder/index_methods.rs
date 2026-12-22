//! Index selection methods for query planning.
//!
//! Determines whether a query can use an index for filtering or ordering.

use schema::{CollectionVersion, IndexDescription};

use crate::mapper::{Filter, OrderBy, Select};
use crate::planner::index_selection::{
    can_be_ordered_by_filtered_index, can_be_ordered_by_index, filter_to_index_scan,
    filtered_index_order_prefix, or_filter_to_index_scan, select_best_index,
    select_best_index_with_estimates, IndexEstimates, IndexScanParams, IndexScanType,
};

impl super::Planner {
    /// The index scan the plan for `select` reads, chosen exactly as
    /// planning chooses it: by filter, upgraded to a compound index that
    /// serves more of the order, then by `_or`, then by order alone.
    pub(crate) fn select_index(
        &self,
        select: &Select,
        collection: &CollectionVersion,
    ) -> Option<IndexScanParams> {
        self.try_select_index(select, collection)
            .map(|(params, _)| params)
    }

    /// Try to select an index for the given query.
    ///
    /// Returns `Some((IndexScanParams, index_provides_ordering))` if an index
    /// can be used, `None` otherwise. Tries filter-based selection first,
    /// then falls back to ordering-based selection (matching Go behavior).
    /// Ordinary indexes drop logically deleted entries, so a select that
    /// includes deleted documents cannot use them as its source.
    pub(in crate::planner) fn try_select_index(
        &self,
        select: &Select,
        collection: &CollectionVersion,
    ) -> Option<(IndexScanParams, bool)> {
        let filter = select.filter.as_ref();
        let normalized =
            filter.and_then(|f| super::filter_prep::chunk_source_filter(f, collection));
        self.index_for_filter(select, collection, normalized.as_ref().or(filter))
    }

    pub(super) fn index_for_filter(
        &self,
        select: &Select,
        collection: &CollectionVersion,
        filter: Option<&Filter>,
    ) -> Option<(IndexScanParams, bool)> {
        if select.show_deleted || collection.indexes.is_empty() {
            return None;
        }

        // Rows dropped or merged after the scan would end the page short.
        let page_follows_scan =
            filter.is_none() && select.filter.is_none() && select.group_by.is_none();
        let (limit, offset) = match &select.limit {
            Some(page) if page_follows_scan => (page.limit, page.offset),
            _ => (None, 0),
        };

        // Try filter-based index selection.
        // Relation fields in the filter (e.g., `owner: {name: {_eq: "X"}}`) are
        // handled by TypeJoin nodes, but scalar/FK field conditions in the same
        // filter can still use indexes. `extract_field_conditions` only extracts
        // leaf-level conditions with operator values, so relation sub-objects
        // naturally map to their field names (not index field names) and won't
        // match any index. This means `select_best_index` safely ignores them.
        if let Some(filter) = filter {
            let no_estimates = IndexEstimates::default();
            let estimates = self
                .index_estimates
                .as_ref()
                .and_then(|estimates| estimates.for_select(select))
                .unwrap_or(&no_estimates);
            if let Some(best_index) =
                select_best_index_with_estimates(filter, &collection.indexes, estimates)
            {
                let best_index = if let Some(order) = select.order_by.as_ref() {
                    collection
                        .indexes
                        .iter()
                        .filter(|index| {
                            index.fields.len() >= best_index.fields.len()
                                && index
                                    .fields
                                    .iter()
                                    .zip(&best_index.fields)
                                    .all(|(candidate, selected)| candidate == selected)
                                && filter_to_index_scan(
                                    filter,
                                    index,
                                    Some(order),
                                    &collection.fields,
                                    None,
                                    0,
                                )
                                .is_some()
                        })
                        .max_by_key(|index| filtered_index_order_prefix(order, index, filter).0)
                        .filter(|index| {
                            filtered_index_order_prefix(order, index, filter).0
                                > filtered_index_order_prefix(order, best_index, filter).0
                        })
                        .unwrap_or(best_index)
                } else {
                    best_index
                };
                if let Some(params) = filter_to_index_scan(
                    filter,
                    best_index,
                    select.order_by.as_ref(),
                    &collection.fields,
                    limit,
                    offset,
                ) {
                    let provides_ordering = !is_merged(&params)
                        && select
                            .order_by
                            .as_ref()
                            .map(|o| can_be_ordered_by_filtered_index(o, best_index, filter).0)
                            .unwrap_or(false);
                    return Some((params, provides_ordering));
                }
            }
        }

        // Try OR filter index selection (e.g., {_or: [{age: {_eq: 55}}, {age: {_eq: 19}}]})
        if let Some(filter) = filter {
            if let Some(params) =
                or_filter_to_index_scan(filter, &collection.indexes, &collection.fields)
            {
                return Some((params, false));
            }
        }

        // Fallback: try ordering-based index selection (no filter needed)
        if let Some(ref order_by) = select.order_by {
            for index in &collection.indexes {
                let (can_order, needs_reverse) = can_be_ordered_by_index(order_by, index);
                if can_order {
                    let params = order_index_scan_params(index, needs_reverse, limit, offset);
                    return Some((params, true));
                }
            }
        }

        None
    }

    /// Try to select an index for a child collection scan.
    ///
    /// Returns the selected scan and whether it provides the requested order,
    /// or `None` when no index can service the filter or ordering.
    pub(in crate::planner) fn try_select_child_index(
        &self,
        filter: Option<&Filter>,
        order_by: Option<&OrderBy>,
        collection: &CollectionVersion,
        limit: Option<u64>,
        offset: u64,
    ) -> Option<(IndexScanParams, bool)> {
        if collection.indexes.is_empty() {
            return None;
        }
        // When a fetcher is available, require it to support index queries.
        // When no fetcher is present (explain-only mode), allow index selection
        // so the plan structure matches Go's explain output.
        if let Some(ref fetcher) = self.fetcher {
            if !fetcher.supports_index_queries() {
                return None;
            }
        }
        // Try filter-based index first
        if let Some(filter) = filter {
            if let Some(best_index) = select_best_index(filter, &collection.indexes) {
                if let Some(params) = filter_to_index_scan(
                    filter,
                    best_index,
                    order_by,
                    &collection.fields,
                    limit,
                    offset,
                ) {
                    let provides_ordering = !is_merged(&params)
                        && order_by
                            .map(|order| {
                                can_be_ordered_by_filtered_index(order, best_index, filter).0
                            })
                            .unwrap_or(false);
                    return Some((params, provides_ordering));
                }
            }
        }
        // Fallback: try ordering-based index selection (scan all in index order)
        if let Some(order_by) = order_by {
            for index in &collection.indexes {
                let (can_order, needs_reverse) = can_be_ordered_by_index(order_by, index);
                if can_order {
                    return Some((
                        order_index_scan_params(index, needs_reverse, limit, offset),
                        true,
                    ));
                }
            }
        }
        None
    }
}

/// A merge of scans, as `_all` adds its empty arrays, is in no index order.
fn is_merged(params: &IndexScanParams) -> bool {
    matches!(params.scan_type, IndexScanType::OrScan { .. })
}

fn order_index_scan_params(
    index: &IndexDescription,
    needs_reverse: bool,
    limit: Option<u64>,
    offset: u64,
) -> IndexScanParams {
    let fetch_limit = limit.map(|limit| offset.saturating_add(limit));
    IndexScanParams {
        index_name: index.name.clone(),
        scan_type: IndexScanType::PrefixScan {
            prefix_values: vec![],
            reverse: needs_reverse,
        },
        // The offset belongs to the LimitNode above the scan. Give the scan a
        // fetch budget that covers the rows that node will skip.
        limit: fetch_limit,
        offset: 0,
        value_filter: None,
        cursor_seek: None,
    }
}
