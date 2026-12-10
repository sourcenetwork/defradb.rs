//! Index scan implementation for LensedAutoCommitFetcher.

use rapidhash::{HashSetExt, RapidHashSet};

use defra_core::thread_bounds::MaybeBoxFuture;
use query::planner::index_selection::{IndexScanParams, IndexScanType};
use storage::corekv::Store;
use storage::index::IndexIterator;

use crate::error::index_read_query_error;
use crate::index::IndexManager;
use crate::read::seek::apply_cursor_seek_to_iterator;

use super::super::index_prefix::read_index_prefix;
use super::LensedAutoCommitFetcher;

/// Fails with [`query::error::QueryError::IndexOwed`] when `collection` owes a
/// reindex at the snapshot of `systemstore`. The query planned its index from
/// the cached collection, and a merge may have owed the reindex since; the
/// index then no longer holds what reads see, so the select re-plans as a
/// collection scan.
pub(super) async fn refuse_owed_index(
    systemstore: &datastore::NamespaceView,
    collection: &crate::collection::Collection,
) -> query::error::Result<()> {
    let collection_id = &collection.schema().collection_id;
    let owed = crate::definition::migration::reindex_owed(systemstore, collection_id)
        .await
        .map_err(|e| query::error::QueryError::execution(format!("owed reindex read: {e}")))?;
    if owed {
        return Err(query::error::QueryError::IndexOwed(
            collection.schema().name.clone(),
        ));
    }
    Ok(())
}

impl<S> LensedAutoCommitFetcher<S>
where
    S: Store + 'static,
{
    pub(super) fn get_by_index_prefix_with_values_impl<'a>(
        &'a self,
        collection_name: &'a str,
        index_name: &'a str,
        prefix_values: &'a [document::NormalValue],
    ) -> MaybeBoxFuture<'a, query::error::Result<Option<Vec<query::fetcher::IndexScanEntry>>>> {
        Box::pin(async move {
            let collection = self
                .db
                .get_collection(collection_name)
                .map_err(|e| query::error::QueryError::execution(format!("db error: {e}")))?
                .ok_or_else(|| query::error::QueryError::collection_not_found(collection_name))?;
            let txn = self.db.new_txn(true).await.map_err(|e| {
                query::error::QueryError::execution(format!("failed to create txn: {e}"))
            })?;
            let datastore = txn.datastore().map_err(|e| {
                query::error::QueryError::execution(format!("failed to get datastore: {e}"))
            })?;
            let systemstore = txn.systemstore().map_err(|e| {
                query::error::QueryError::execution(format!("failed to get systemstore: {e}"))
            })?;
            let entries = read_index_prefix(
                &collection,
                &datastore,
                &systemstore,
                self.db.lens_store(),
                index_name,
                prefix_values,
            )
            .await?;
            let _ = txn.discard();
            Ok(entries)
        })
    }

    pub(super) fn get_by_index_scan_impl<'a>(
        &'a self,
        collection_name: &'a str,
        params: &'a IndexScanParams,
    ) -> MaybeBoxFuture<'a, query::error::Result<query::fetcher::IndexScanResult>> {
        Box::pin(self.get_by_index_scan_inner(collection_name, params))
    }

    async fn get_by_index_scan_inner(
        &self,
        collection_name: &str,
        params: &IndexScanParams,
    ) -> query::error::Result<query::fetcher::IndexScanResult> {
        let collection = self
            .db
            .get_collection(collection_name)
            .map_err(|e| query::error::QueryError::execution(format!("db error: {}", e)))?
            .ok_or_else(|| query::error::QueryError::collection_not_found(collection_name))?;

        let txn = self.db.new_txn(true).await.map_err(|e| {
            query::error::QueryError::execution(format!("failed to create txn: {}", e))
        })?;

        let datastore = txn.datastore().map_err(|e| {
            query::error::QueryError::execution(format!("failed to get datastore: {}", e))
        })?;
        let systemstore = txn.systemstore().map_err(|e| {
            query::error::QueryError::execution(format!("failed to get systemstore: {}", e))
        })?;
        refuse_owed_index(&systemstore, &collection).await?;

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
            .read_index(
                &datastore,
                &systemstore,
                Some(self.db.lens_store()),
                &collection,
                &params.index_name,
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

            Ok((entries, total_iterated))
        }

        let vf = params.value_filter.as_ref();
        let mut budget = workers::Budget::new(crate::read::doc::INDEX_SCAN_BUDGET);
        let (raw_doc_short_ids, raw_fetches): (Vec<u64>, u64) = match &params.scan_type {
            IndexScanType::ExactMatch { values } => {
                // Cursor seek is intentionally not applied: ExactMatch fetches a single
                // value; pagination over a single value is meaningless.
                let mut iter = index
                    .get(&datastore, values)
                    .await
                    .map_err(|e| index_read_query_error(e, Some("index error")))?;
                // The full equal-key set, so indexFetches counts every entry; its page is cut below.
                let (ids, n) = collect_with_limit(&mut iter, None, 0, vf, &mut budget).await?;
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
                        iter.collect_all_with_budget(&mut budget)
                            .await
                            .map_err(|e| {
                                index_read_query_error(e.into(), Some("index iteration error"))
                            })?
                    } else if is_composite {
                        let mut iter = index
                            .scan_prefix(&datastore, std::slice::from_ref(value), false)
                            .await
                            .map_err(|e| index_read_query_error(e, Some("index error")))?;
                        iter.collect_all_with_budget(&mut budget)
                            .await
                            .map_err(|e| {
                                index_read_query_error(e.into(), Some("index iteration error"))
                            })?
                    } else {
                        let mut iter = index
                            .get(&datastore, std::slice::from_ref(value))
                            .await
                            .map_err(|e| index_read_query_error(e, Some("index error")))?;
                        iter.collect_all_with_budget(&mut budget)
                            .await
                            .map_err(|e| {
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
                let (ids, n) =
                    collect_with_limit(&mut iter, limit, offset, vf, &mut budget).await?;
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
                let (ids, n) =
                    collect_with_limit(&mut iter, limit, offset, vf, &mut budget).await?;
                (ids, n)
            }
            IndexScanType::OrScan { branches } => {
                // Cursor seek is intentionally not applied: each branch gets cursor_seek: None
                // because OrScan merges independent sets; applying a cursor to individual
                // branches would arbitrarily exclude results from other branches.
                let _ = txn.discard();
                let mut all_doc_ids = Vec::new();
                let mut total_raw_fetches = 0u64;
                for branch in branches {
                    let branch_params = IndexScanParams {
                        index_name: params.index_name.clone(),
                        scan_type: branch.clone(),
                        limit: None,
                        offset: 0,
                        value_filter: None,
                        cursor_seek: None,
                    };
                    let branch_result = self
                        .get_by_index_scan_impl(collection_name, &branch_params)
                        .await?;
                    let raw_fetches = branch_result.raw_fetches();
                    total_raw_fetches += raw_fetches;
                    let work = raw_fetches.max(branch_result.doc_ids().len() as u64).max(1);
                    budget.spend(u32::try_from(work).unwrap_or(u32::MAX)).await;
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
        let resolved = crate::docid::map::resolve_doc_id_pairs(
            &systemstore,
            &doc_short_ids,
            bound,
            &mut budget,
        )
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

        let _ = txn.discard();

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
