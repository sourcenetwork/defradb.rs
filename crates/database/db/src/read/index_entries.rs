//! Reading index entries without the documents they point to.

use std::sync::Arc;

use datastore::NamespaceView;
use document::NormalValue;
use lens::TransformStore;
use query::fetcher::IndexEntryValues;
use query::QueryError;
use rapidhash::RapidHashSet;
use storage::index::{IndexEntry, IndexIterator};

use crate::collection::Collection;
use crate::error::index_read_query_error;
use crate::index::manager::IndexRead;
use crate::index::IndexManager;

/// How many entries a scan reads before it lets other tasks run.
const YIELD_EVERY: u32 = 256;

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
    )
    .await?
    else {
        return Ok(None);
    };
    let failed = |e| QueryError::execution(format!("index iteration error: {e}"));
    let mut found = Vec::with_capacity(prefixes.len());
    // The limit spans every prefix, so a full earlier prefix leaves the rest empty.
    let mut remaining = limit.unwrap_or(u64::MAX);
    for prefix in prefixes {
        let mut entries = Vec::new();
        if remaining > 0 {
            let mut iter = index
                .scan_prefix(datastore, prefix, false)
                .await
                .map_err(|e| index_read_query_error(e, Some("index error")))?;
            while remaining > 0 {
                let Some(entry) = iter.next().await.map_err(failed)? else {
                    break;
                };
                entries.push(values_of(entry));
                remaining -= 1;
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

/// The index to read entries from, or `None` when a reindex is owed.
async fn readable<'a>(
    index_manager: &'a IndexManager,
    datastore: &NamespaceView,
    systemstore: &NamespaceView,
    lens_store: Option<&Arc<dyn TransformStore>>,
    collection: &Collection,
    index_name: &str,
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
        .map_err(|e| QueryError::execution(e.to_string()))?
        .ok_or_else(|| {
            QueryError::execution(format!(
                "index '{index_name}' not found on collection '{collection_name}'"
            ))
        })?;
    Ok(Some(index))
}
