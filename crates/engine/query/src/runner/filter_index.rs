//! The documents a mutation's filter picks, read through an index.

use document::Document;
use rapidhash::RapidHashSet;
use schema::CollectionVersion;

use crate::error::{QueryError, Result};
use crate::mapper::Filter;
use crate::planner::index_selection::{
    filter_to_index_scan, or_filter_to_index_scan, select_best_index, IndexScanParams,
    IndexScanType,
};
use crate::txn::TransactionRegistry;

use super::{DocFetcher, QueryRunner};

impl<F, R> QueryRunner<F, R>
where
    F: DocFetcher + 'static,
    R: TransactionRegistry,
{
    /// The live documents of `collection` an index names for `filter`, in
    /// collection order, or `None` when no index answers it in that order.
    ///
    /// The index narrows the candidates; the caller still matches `filter`
    /// against each document. The scan is a query read and decides nothing,
    /// and neither does reading a candidate: the index may name documents
    /// the rest of the filter rejects, and a concurrent write of one of
    /// those is no conflict. The mutation decides on the documents it keeps
    /// when it reads them again to write them. A fetcher with no candidate
    /// read validates each document, over `decided_on` alone when it can
    /// narrow the check.
    pub(super) async fn index_filter_candidates(
        &self,
        collection: &CollectionVersion,
        filter: &Filter,
        decided_on: Option<&RapidHashSet<String>>,
        fetcher: &dyn crate::fetcher::DocFetcher,
    ) -> Result<Option<Vec<Document>>> {
        if !fetcher.supports_index_queries() {
            return Ok(None);
        }
        let Some(params) = filter_index_scan(filter, collection) else {
            return Ok(None);
        };
        let Some(ids) = in_collection_order(fetcher, &collection.name, &params).await? else {
            return Ok(None);
        };
        let name = &collection.name;
        if ids.is_empty() {
            return Ok(Some(Vec::new()));
        }
        if let Some(candidates) = fetcher.get_candidates_by_ids(name, &ids).await? {
            return Ok(Some(candidates));
        }
        let projected = match decided_on {
            Some(fields) => fetcher.get_by_ids_projected(name, &ids, fields).await?,
            None => None,
        };
        let found = match projected {
            Some(found) => found,
            None => fetcher.get_by_ids(name, &ids).await?,
        };
        Ok(Some(found.into_docs()))
    }
}

/// The scan a select's planner runs for `filter`, ordering aside.
fn filter_index_scan(filter: &Filter, collection: &CollectionVersion) -> Option<IndexScanParams> {
    select_best_index(filter, &collection.indexes)
        .and_then(|index| filter_to_index_scan(filter, index, None, &collection.fields, None, 0))
        .or_else(|| or_filter_to_index_scan(filter, &collection.indexes, &collection.fields))
}

/// The IDs the scan `params` names in storage (short ID) order: the order a
/// collection scan yields them, so the mutation's results keep it. An `_or`
/// scan runs branch by branch, because the merged scan concatenates its
/// branches in branch order and carries no short IDs. `None` when the index
/// owes documents, or names several without the short IDs that order them.
async fn in_collection_order(
    fetcher: &dyn crate::fetcher::DocFetcher,
    collection: &str,
    params: &IndexScanParams,
) -> Result<Option<Vec<String>>> {
    let branches: Vec<IndexScanParams>;
    let scans = match &params.scan_type {
        IndexScanType::OrScan {
            branches: scan_types,
        } => {
            branches = scan_types
                .iter()
                .map(|scan_type| IndexScanParams {
                    index_name: params.index_name.clone(),
                    scan_type: scan_type.clone(),
                    limit: None,
                    offset: 0,
                    value_filter: None,
                    cursor_seek: None,
                })
                .collect();
            branches.as_slice()
        }
        _ => std::slice::from_ref(params),
    };
    let mut ordered: Vec<(u64, String)> = Vec::new();
    for scan in scans {
        let (ids, short_ids) = match fetcher.get_by_index_scan(collection, scan).await {
            Ok(result) => result.into_parts(),
            Err(QueryError::IndexOwed(_)) => return Ok(None),
            Err(error) => return Err(error),
        };
        match short_ids {
            Some(short_ids) => ordered.extend(short_ids.into_iter().zip(ids)),
            None if scans.len() == 1 && ids.len() <= 1 => return Ok(Some(ids)),
            None => return Ok(None),
        }
    }
    ordered.sort_unstable_by_key(|(short_id, _)| *short_id);
    // A document two branches name appears once.
    ordered.dedup_by_key(|(short_id, _)| *short_id);
    Ok(Some(ordered.into_iter().map(|(_, id)| id).collect()))
}
