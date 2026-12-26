//! Index scan implementation for LensedDocFetcher.

use rapidhash::{HashSetExt, RapidHashSet};

use defra_core::thread_bounds::MaybeBoxFuture;
use query::planner::index_selection::{IndexScanParams, IndexScanType};
use storage::index::IndexIterator;

use crate::collection::loader::get_collection_with_lazy_load_query;
use crate::error::index_read_query_error;
use crate::index::IndexManager;
use crate::read::seek::apply_cursor_seek_to_iterator;

use super::LensedDocFetcher;

impl LensedDocFetcher {
    /// Count the index entries `params` would visit, stopping at `cap`.
    pub(super) async fn estimate_index_scan_inner(
        &self,
        collection_name: &str,
        params: &IndexScanParams,
        cap: u64,
    ) -> query::error::Result<Option<u64>> {
        let (collection, datastore, systemstore) =
            get_collection_with_lazy_load_query(&*self.shared_txn()?, collection_name).await?;
        let index_manager = IndexManager::from_indexes(
            collection.resolved_root_id(),
            collection.schema(),
            collection.write_indexes(),
            collection.crdts(),
        )
        .map_err(|e| query::error::QueryError::execution(format!("index manager error: {}", e)))?;
        let index = match index_manager
            .read_index(
                &datastore,
                &systemstore,
                Some(&self.lens_store),
                &collection,
                &params.index_name,
            )
            .await
        {
            Ok(Some(index)) => index,
            Ok(None) | Err(crate::Error::DeferredIndexOverlayOutgrown { .. }) => return Ok(None),
            Err(error) => return Err(index_read_query_error(error, None)),
        };
        let count = crate::read::index_count::count_index_scan(
            &index,
            &datastore,
            &params.scan_type,
            usize::try_from(cap).unwrap_or(usize::MAX),
        )
        .await
        .map_err(|e| index_read_query_error(e, Some("index count error")))?;
        Ok(Some(count as u64))
    }

    pub(super) async fn index_prefix_entries_impl(
        &self,
        collection_name: &str,
        index_name: &str,
        prefixes: &[Vec<document::NormalValue>],
    ) -> query::error::Result<Option<Vec<Vec<query::fetcher::IndexEntryValues>>>> {
        let (collection, datastore, systemstore) =
            get_collection_with_lazy_load_query(&*self.shared_txn()?, collection_name).await?;
        let index_manager = IndexManager::from_indexes(
            collection.resolved_root_id(),
            collection.schema(),
            collection.write_indexes(),
            collection.crdts(),
        )
        .map_err(|e| query::error::QueryError::execution(format!("index manager error: {e}")))?;
        crate::read::index_entries::prefix_entries(
            &index_manager,
            &datastore,
            &systemstore,
            Some(&self.lens_store),
            &collection,
            index_name,
            prefixes,
        )
        .await
    }

    pub(super) async fn index_candidate_short_ids_impl(
        &self,
        collection_name: &str,
        params: &query::planner::index_selection::IndexScanParams,
    ) -> query::error::Result<Option<Vec<u64>>> {
        let (collection, datastore, systemstore) =
            get_collection_with_lazy_load_query(&*self.shared_txn()?, collection_name).await?;
        let index_manager = IndexManager::from_indexes(
            collection.resolved_root_id(),
            collection.schema(),
            collection.write_indexes(),
            collection.crdts(),
        )
        .map_err(|e| query::error::QueryError::execution(format!("index manager error: {e}")))?;
        crate::read::index_entries::scan_candidate_short_ids(
            &index_manager,
            &datastore,
            &systemstore,
            Some(&self.lens_store),
            &collection,
            &params.index_name,
            &params.scan_type,
        )
        .await
    }

    pub(super) async fn index_entries_outside_impl(
        &self,
        collection_name: &str,
        index_name: &str,
        known: &RapidHashSet<u64>,
        limit: usize,
    ) -> query::error::Result<Option<Vec<query::fetcher::IndexEntryValues>>> {
        let (collection, datastore, systemstore) =
            get_collection_with_lazy_load_query(&*self.shared_txn()?, collection_name).await?;
        let index_manager = IndexManager::from_indexes(
            collection.resolved_root_id(),
            collection.schema(),
            collection.write_indexes(),
            collection.crdts(),
        )
        .map_err(|e| query::error::QueryError::execution(format!("index manager error: {e}")))?;
        crate::read::index_entries::entries_outside(
            &index_manager,
            &datastore,
            &systemstore,
            Some(&self.lens_store),
            &collection,
            index_name,
            known,
            limit,
        )
        .await
    }

    pub(super) fn get_by_index_scan_impl<'a>(
        &'a self,
        collection_name: &'a str,
        params: &'a IndexScanParams,
    ) -> MaybeBoxFuture<'a, query::error::Result<query::fetcher::IndexScanResult>> {
        Box::pin(async move {
            let mut budget = workers::Budget::new(crate::read::doc::INDEX_SCAN_BUDGET);
            self.get_by_index_scan_inner(collection_name, params, &mut budget)
                .await
        })
    }

    async fn get_by_index_scan_inner(
        &self,
        collection_name: &str,
        params: &IndexScanParams,
        budget: &mut workers::Budget,
    ) -> query::error::Result<query::fetcher::IndexScanResult> {
        let (collection, datastore, systemstore) =
            get_collection_with_lazy_load_query(&*self.shared_txn()?, collection_name).await?;

        let short_id = collection.resolved_root_id();
        let index_manager = IndexManager::from_indexes(
            short_id,
            collection.schema(),
            collection.write_indexes(),
            collection.crdts(),
        )
        .map_err(|e| {
            query::error::QueryError::execution(format!(
                "failed to create index manager for collection '{}': {}",
                collection_name, e
            ))
        })?;

        let index = index_manager
            .read_index_for_scan(
                &datastore,
                &systemstore,
                Some(&self.lens_store),
                &collection,
                &params.index_name,
                params.cursor_seek.as_ref(),
            )
            .await
            .map_err(|e| index_read_query_error(e, None))?
            .ok_or_else(|| {
                query::error::QueryError::execution(format!(
                    "index '{}' not found on collection '{}'",
                    params.index_name, collection_name
                ))
            })?;

        let limit = params.limit;
        let offset = params.offset;

        async fn collect_with_limit<I>(
            iter: &mut I,
            limit: Option<u64>,
            offset: u64,
            value_filter: Option<&query::planner::index_selection::ScanValueFilter>,
            budget: &mut workers::Budget,
        ) -> Result<(Vec<u64>, u64), query::error::QueryError>
        where
            I: IndexIterator,
        {
            let mut entries = Vec::new();
            let mut skipped = 0u64;
            let mut total_iterated = 0u64;

            loop {
                budget.spend(1).await;
                let Some(entry) = iter
                    .next()
                    .await
                    .map_err(|e| index_read_query_error(e.into(), Some("index iteration error")))?
                else {
                    break;
                };
                total_iterated += 1;

                if let Some(filter) = value_filter {
                    if let Some(first_value) = entry.values.first() {
                        if !filter.matches_value(first_value) {
                            continue;
                        }
                    }
                }

                if skipped < offset {
                    skipped += 1;
                    continue;
                }

                entries.push(entry.doc_short_id);

                if let Some(lim) = limit {
                    if entries.len() >= lim as usize {
                        break;
                    }
                }
            }

            iter.close()
                .await
                .map_err(|e| index_read_query_error(e.into(), Some("index close error")))?;
            Ok((entries, total_iterated))
        }

        let vf = params.value_filter.as_ref();
        let (raw_doc_short_ids, raw_fetches): (Vec<u64>, u64) = match &params.scan_type {
            IndexScanType::ExactMatch { values } => {
                // Cursor seek is intentionally not applied: ExactMatch fetches a single
                // value; pagination over a single value is meaningless.
                let mut iter = index
                    .get_matching(&datastore, values)
                    .await
                    .map_err(|e| index_read_query_error(e, Some("index error")))?;
                // The full equal-key set, so indexFetches counts every entry; its page is cut below.
                let (ids, n) = collect_with_limit(&mut iter, None, 0, vf, budget).await?;
                (ids, n)
            }
            IndexScanType::InScan {
                values,
                suffix_values,
            } => {
                // Cursor seek is intentionally not applied: InScan fetches a fixed set
                // of values; pagination over an unordered set is meaningless.
                let is_composite = index.description().fields.len() > 1;
                let has_full_key = !suffix_values.is_empty()
                    && suffix_values.len() == index.description().fields.len() - 1;
                let mut all_doc_short_ids = Vec::new();
                let mut seen_short_ids = RapidHashSet::new();
                let mut raw_count = 0u64;
                for value in values {
                    let entries = if has_full_key {
                        let mut key_values = vec![value.clone()];
                        key_values.extend(suffix_values.iter().cloned());
                        let mut iter = index
                            .get(&datastore, &key_values)
                            .await
                            .map_err(|e| index_read_query_error(e, Some("index error")))?;
                        iter.collect_all_with_budget(budget).await.map_err(|e| {
                            index_read_query_error(e.into(), Some("index iteration error"))
                        })?
                    } else if is_composite {
                        let mut iter = index
                            .scan_prefix(&datastore, std::slice::from_ref(value), false)
                            .await
                            .map_err(|e| index_read_query_error(e, Some("index error")))?;
                        iter.collect_all_with_budget(budget).await.map_err(|e| {
                            index_read_query_error(e.into(), Some("index iteration error"))
                        })?
                    } else {
                        let mut iter = index
                            .get(&datastore, std::slice::from_ref(value))
                            .await
                            .map_err(|e| index_read_query_error(e, Some("index error")))?;
                        iter.collect_all_with_budget(budget).await.map_err(|e| {
                            index_read_query_error(e.into(), Some("index iteration error"))
                        })?
                    };
                    raw_count += entries.len() as u64;
                    crate::read::index_order::extend_unique(
                        &mut all_doc_short_ids,
                        &mut seen_short_ids,
                        entries,
                    );
                }
                (all_doc_short_ids, raw_count)
            }
            IndexScanType::PrefixScan {
                prefix_values,
                reverse,
            } => {
                let mut iter = index
                    .scan_prefix(&datastore, prefix_values, *reverse)
                    .await
                    .map_err(|e| index_read_query_error(e, Some("index error")))?;
                apply_cursor_seek_to_iterator(
                    &mut iter,
                    &params.cursor_seek,
                    &systemstore,
                    short_id,
                )
                .await?;
                let (ids, n) = collect_with_limit(&mut iter, limit, offset, vf, budget).await?;
                (ids, n)
            }
            IndexScanType::RangeScan {
                prefix_values,
                lower,
                upper,
                reverse,
            } => {
                let mut iter = index
                    .scan_range(
                        &datastore,
                        prefix_values,
                        lower.clone(),
                        upper.clone(),
                        *reverse,
                    )
                    .await
                    .map_err(|e| index_read_query_error(e, Some("index error")))?;
                apply_cursor_seek_to_iterator(
                    &mut iter,
                    &params.cursor_seek,
                    &systemstore,
                    short_id,
                )
                .await?;
                let (ids, n) = collect_with_limit(&mut iter, limit, offset, vf, budget).await?;
                (ids, n)
            }
            IndexScanType::OrScan { branches } => {
                // Cursor seek is intentionally not applied: each branch gets cursor_seek: None
                // because OrScan merges independent sets; applying a cursor to individual
                // branches would arbitrarily exclude results from other branches.
                let mut all_doc_ids = Vec::new();
                let mut total_raw_fetches = 0u64;
                for branch in branches {
                    budget.spend(1).await;
                    let branch_params = IndexScanParams {
                        index_name: params.index_name.clone(),
                        scan_type: branch.clone(),
                        limit: None,
                        offset: 0,
                        value_filter: None,
                        cursor_seek: None,
                    };
                    let branch_result = Box::pin(self.get_by_index_scan_inner(
                        collection_name,
                        &branch_params,
                        budget,
                    ))
                    .await?;
                    let raw_fetches = branch_result.raw_fetches();
                    total_raw_fetches += raw_fetches;
                    all_doc_ids.extend(branch_result.doc_ids().iter().cloned());
                }
                let mut seen = RapidHashSet::new();
                let doc_ids: Vec<String> = all_doc_ids
                    .into_iter()
                    .filter(|id| seen.insert(id.clone()))
                    .collect();
                return Ok(query::fetcher::IndexScanResult::with_raw_count(
                    doc_ids,
                    total_raw_fetches,
                ));
            }
            _ => unreachable!(),
        };

        let mut seen = RapidHashSet::new();
        let doc_short_ids: Vec<u64> = raw_doc_short_ids
            .into_iter()
            .filter(|id| seen.insert(*id))
            .collect();

        let bound = crate::read::index_order::resolve_bound(&params.scan_type, offset, limit);
        let resolved =
            crate::docid::map::resolve_doc_id_pairs(&systemstore, &doc_short_ids, bound, budget)
                .await
                .map_err(|e| {
                    query::error::QueryError::execution(format!("doc ID resolution error: {}", e))
                })?;
        let short_ids_by_public = resolved
            .iter()
            .cloned()
            .collect::<rapidhash::RapidHashMap<_, _>>();
        let physical_ids_unique = short_ids_by_public.len() == resolved.len();
        let mut doc_ids = resolved.into_iter().map(|(id, _)| id).collect::<Vec<_>>();
        crate::read::index_order::apply_exact_match_page(
            &params.scan_type,
            &mut doc_ids,
            offset,
            limit,
        );

        if !physical_ids_unique {
            return Ok(query::fetcher::IndexScanResult::with_raw_count(
                doc_ids,
                raw_fetches,
            ));
        }
        let ordered_short_ids = doc_ids.iter().map(|id| short_ids_by_public[id]).collect();
        query::fetcher::IndexScanResult::with_raw_count(doc_ids, raw_fetches)
            .with_doc_short_ids(ordered_short_ids)
    }
}
