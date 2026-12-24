//! Reading index entries without the documents they point to.

use std::sync::Arc;

use datastore::NamespaceView;
use document::NormalValue;
use lens::TransformStore;
use query::fetcher::IndexEntryValues;
use query::planner::index_selection::IndexScanType;
use query::QueryError;
use rapidhash::RapidHashSet;
use storage::index::{IndexEntry, IndexIterator};

use crate::collection::Collection;
use crate::error::index_read_query_error;
use crate::index::manager::IndexRead;
use crate::index::IndexManager;

/// How many entries a scan reads before it lets other tasks run.
const YIELD_EVERY: u32 = 256;

/// The document short IDs `scan` names on `index_name`, read from the index
/// alone.
///
/// `None` when the index cannot answer at this snapshot (a reindex is owed) or
/// the scan is one whose entries this reader does not walk; a caller then keeps
/// its own full scan, which is always right and only slower.
pub(crate) async fn scan_candidate_short_ids(
    index_manager: &IndexManager,
    datastore: &NamespaceView,
    systemstore: &NamespaceView,
    lens_store: Option<&Arc<dyn TransformStore>>,
    collection: &Collection,
    index_name: &str,
    scan: &IndexScanType,
) -> query::error::Result<Option<Vec<u64>>> {
    let prefixes = scan_prefixes(scan);
    match prefixes {
        Some(prefixes) if !prefixes.is_empty() => {
            candidate_short_ids(
                index_manager,
                datastore,
                systemstore,
                lens_store,
                collection,
                index_name,
                &prefixes,
            )
            .await
        }
        Some(_) => Ok(Some(Vec::new())),
        None => Ok(None),
    }
}

/// The prefix values of the scans whose entries are one contiguous run each, or
/// `None` for a scan that needs bounds or a value filter to name its entries.
fn scan_prefixes(scan: &IndexScanType) -> Option<Vec<Vec<NormalValue>>> {
    match scan {
        IndexScanType::ExactMatch { values } => Some(vec![values.clone()]),
        IndexScanType::InScan {
            values,
            suffix_values,
        } => Some(
            values
                .iter()
                .map(|value| {
                    let mut prefix = vec![value.clone()];
                    prefix.extend(suffix_values.iter().cloned());
                    prefix
                })
                .collect(),
        ),
        IndexScanType::PrefixScan { prefix_values, .. } => {
            (!prefix_values.is_empty()).then(|| vec![prefix_values.clone()])
        }
        // A bounded range needs its bounds, which this reader does not carry;
        // it keeps the full scan rather than reading the range's whole index.
        // A scan shape added later is the same: unproved, so not narrowed.
        _ => None,
    }
}

/// The document short IDs `index_name` holds for any of `prefixes`, each prefix
/// a full set of the index's leading values, read from the index alone.
///
/// `None` when the index cannot answer at this snapshot (a reindex is owed, or
/// it has no such entries to read), which leaves the caller its full scan.
pub(crate) async fn candidate_short_ids(
    index_manager: &IndexManager,
    datastore: &NamespaceView,
    systemstore: &NamespaceView,
    lens_store: Option<&Arc<dyn TransformStore>>,
    collection: &Collection,
    index_name: &str,
    prefixes: &[Vec<NormalValue>],
) -> query::error::Result<Option<Vec<u64>>> {
    // One still being built lacks entries, and a lacking entry reads as a
    // document the caller may skip, so it answers nothing yet.
    let answers = collection
        .queryable_indexes()
        .iter()
        .any(|index| index.name == index_name);
    if !answers {
        return Ok(None);
    }
    let Some(index) = readable(
        index_manager,
        datastore,
        systemstore,
        lens_store,
        collection,
        index_name,
        Presence::Optional,
    )
    .await?
    else {
        return Ok(None);
    };
    let mut seen = rapidhash::RapidHashSet::default();
    let mut short_ids = Vec::new();
    for prefix in prefixes {
        let entries = index
            .scan_prefix(datastore, prefix, false)
            .await
            .map_err(|e| index_read_query_error(e, Some("index error")))?;
        let mut entries = entries;
        let mut budget = workers::Budget::new(YIELD_EVERY);
        loop {
            let Some(entry) = entries
                .next()
                .await
                .map_err(|e| QueryError::execution(format!("index iteration error: {e}")))?
            else {
                break;
            };
            if seen.insert(entry.doc_short_id) {
                short_ids.push(entry.doc_short_id);
            }
            budget.spend(1).await;
        }
        entries
            .close()
            .await
            .map_err(|e| QueryError::execution(format!("index iteration error: {e}")))?;
    }
    Ok(Some(short_ids))
}

/// Which entries a prefix read wants: those of `index_name` under each of
/// `prefixes`, at most `limit` in all.
pub(crate) struct PrefixRead<'a> {
    pub(crate) index_name: &'a str,
    pub(crate) prefixes: &'a [Vec<NormalValue>],
    pub(crate) limit: Option<u64>,
}

/// The entries `read` names, with their indexed values, all read from one
/// index handle.
/// `None` when a reindex is owed, so the caller reads the documents instead.
pub(crate) async fn prefix_entries(
    index_manager: &IndexManager,
    datastore: &NamespaceView,
    systemstore: &NamespaceView,
    lens_store: Option<&Arc<dyn TransformStore>>,
    collection: &Collection,
    read: PrefixRead<'_>,
) -> query::error::Result<Option<Vec<Vec<IndexEntryValues>>>> {
    let PrefixRead {
        index_name,
        prefixes,
        limit,
    } = read;
    let Some(index) = readable(
        index_manager,
        datastore,
        systemstore,
        lens_store,
        collection,
        index_name,
        Presence::Required,
    )
    .await?
    else {
        return Ok(None);
    };
    let failed = |e| QueryError::execution(format!("index iteration error: {e}"));
    let mut found = Vec::with_capacity(prefixes.len());
    // The limit spans every prefix, so a full earlier prefix leaves the rest empty.
    let mut remaining = limit.unwrap_or(u64::MAX);
    let mut budget = workers::Budget::new(YIELD_EVERY);
    for prefix in prefixes {
        let mut entries = Vec::new();
        if remaining > 0 {
            let mut iter = index
                .scan_prefix(datastore, prefix, false)
                .await
                .map_err(|e| index_read_query_error(e, Some("index error")))?;
            while remaining > 0 {
                match iter.next().await {
                    Ok(Some(entry)) => {
                        entries.push(values_of(entry));
                        remaining -= 1;
                        budget.spend(1).await;
                    }
                    Ok(None) => break,
                    Err(error) => {
                        let _ = iter.close().await;
                        return Err(failed(error));
                    }
                }
            }
            iter.close().await.map_err(failed)?;
        }
        found.push(entries);
    }
    Ok(Some(found))
}

/// The entries of `index_name` for documents outside `known`, stopping after
/// `limit` of them. `None` unless the index answers queries at this snapshot.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn entries_outside(
    index_manager: &IndexManager,
    datastore: &NamespaceView,
    systemstore: &NamespaceView,
    lens_store: Option<&Arc<dyn TransformStore>>,
    collection: &Collection,
    index_name: &str,
    known: &RapidHashSet<u64>,
    limit: usize,
) -> query::error::Result<Option<Vec<IndexEntryValues>>> {
    // One still being built lacks entries, and a lacking entry reads as a known document.
    let answers = collection
        .queryable_indexes()
        .iter()
        .any(|index| index.name == index_name);
    if !answers {
        return Ok(None);
    }
    let Some(index) = readable(
        index_manager,
        datastore,
        systemstore,
        lens_store,
        collection,
        index_name,
        Presence::Required,
    )
    .await?
    else {
        return Ok(None);
    };
    let failed = |e| QueryError::execution(format!("index iteration error: {e}"));
    let mut entries = index
        .scan(datastore, false)
        .await
        .map_err(|e| index_read_query_error(e, Some("index error")))?;
    let mut budget = workers::Budget::new(YIELD_EVERY);
    let mut outside = Vec::new();
    while outside.len() < limit {
        let Some(entry) = entries.next().await.map_err(failed)? else {
            break;
        };
        if !known.contains(&entry.doc_short_id) {
            outside.push(values_of(entry));
        }
        budget.spend(1).await;
    }
    entries.close().await.map_err(failed)?;
    Ok(Some(outside))
}

fn values_of(entry: IndexEntry) -> IndexEntryValues {
    IndexEntryValues {
        doc_short_id: entry.doc_short_id,
        values: entry.values,
    }
}

/// Whether an index the collection names must exist at the snapshot being read.
#[derive(Clone, Copy)]
enum Presence {
    /// A missing index is an error: the caller read the entries to answer.
    Required,
    /// A collection map can name an index this snapshot does not have (one
    /// created after the transaction began): the caller's full scan is the
    /// answer, not an error.
    Optional,
}

/// The index to read entries from, or `None` when a reindex is owed (or, for
/// [`Presence::Optional`], when the snapshot lacks the index).
async fn readable<'a>(
    index_manager: &'a IndexManager,
    datastore: &NamespaceView,
    systemstore: &NamespaceView,
    lens_store: Option<&Arc<dyn TransformStore>>,
    collection: &Collection,
    index_name: &str,
    presence: Presence,
) -> query::error::Result<Option<IndexRead<'a>>> {
    let collection_name = &collection.schema().name;
    let owed =
        crate::definition::migration::reindex_owed(systemstore, &collection.schema().collection_id)
            .await
            .map_err(|e| QueryError::execution(format!("owed reindex read: {e}")))?;
    if owed {
        return Ok(None);
    }
    let index = index_manager
        .read_index(datastore, systemstore, lens_store, collection, index_name)
        .await
        .map_err(|e| QueryError::execution(e.to_string()))?;
    match (index, presence) {
        (Some(index), _) => Ok(Some(index)),
        (None, Presence::Optional) => Ok(None),
        (None, Presence::Required) => Err(QueryError::execution(format!(
            "index '{index_name}' not found on collection '{collection_name}'"
        ))),
    }
}
