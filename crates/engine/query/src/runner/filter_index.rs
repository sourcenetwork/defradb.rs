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

/// The documents an index names for a mutation's filter.
pub(super) struct IndexCandidates {
    /// The live candidates, in collection order.
    pub docs: Vec<Document>,
    /// Whether reading them decided nothing, so the mutation still owes a
    /// decision read of what its outcome rests on.
    pub undecided: bool,
}

impl<F, R> QueryRunner<F, R>
where
    F: DocFetcher + 'static,
    R: TransactionRegistry,
{
    /// The live documents of `collection` an index names for `filter`, in
    /// collection order, or `None` when no index answers it in that order.
    ///
    /// The index narrows the candidates; the caller still matches `filter`
    /// against each document. The scan is a query read and decides nothing.
    /// The candidate read validates the deletion marker and stored version,
    /// not the candidate fields. A concurrent delete of any candidate fails
    /// the commit, but a field write to a rejected candidate normally does
    /// not. An older candidate migrated and written back in a writable
    /// transaction is an exception: the writeback validates the stored value.
    /// The caller owes the decision: update, delete and matching upsert
    /// reread each document they keep, and [`Self::decide_no_match`] covers
    /// an upsert with no match before ACP filtering. A fetcher with no
    /// candidate read validates each document, over `decided_on` alone
    /// when it can narrow the check.
    pub(super) async fn index_filter_candidates(
        &self,
        collection: &CollectionVersion,
        filter: &Filter,
        decided_on: Option<&RapidHashSet<String>>,
        fetcher: &dyn crate::fetcher::DocFetcher,
    ) -> Result<Option<IndexCandidates>> {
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
            return Ok(Some(IndexCandidates {
                docs: Vec::new(),
                undecided: false,
            }));
        }
        if let Some(docs) = fetcher.get_candidates_by_ids(name, &ids).await? {
            return Ok(Some(IndexCandidates {
                docs,
                undecided: true,
            }));
        }
        let projected = match decided_on {
            Some(fields) => fetcher.get_by_ids_projected(name, &ids, fields).await?,
            None => None,
        };
        let found = match projected {
            Some(found) => found,
            None => fetcher.get_by_ids(name, &ids).await?,
        };
        Ok(Some(IndexCandidates {
            docs: found.into_docs(),
            undecided: false,
        }))
    }

    /// Decide that `filter` matches none of `candidates`, for an upsert that
    /// then adds a document and reads nothing again: each candidate is read
    /// validated over the fields the filter compares, or whole when the
    /// fetcher cannot narrow the check, so a concurrent change that makes
    /// one match fails the commit.
    pub(super) async fn decide_no_match(
        &self,
        collection: &CollectionVersion,
        filter: &Filter,
        candidates: &[Document],
        fetcher: &dyn crate::fetcher::DocFetcher,
    ) -> Result<()> {
        let ids: Vec<String> = candidates
            .iter()
            .filter_map(|doc| doc.id().map(ToString::to_string))
            .collect();
        if ids.is_empty() {
            return Ok(());
        }
        let name = &collection.name;
        let compared = crate::update_parts::compared(collection, filter)
            .map(|fields| fields.into_iter().collect::<RapidHashSet<String>>());
        let projected = match &compared {
            Some(fields) => fetcher.get_by_ids_projected(name, &ids, fields).await?,
            None => None,
        };
        if projected.is_none() {
            fetcher.get_by_ids(name, &ids).await?;
        }
        Ok(())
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
