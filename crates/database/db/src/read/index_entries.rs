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

/// The entries of `index_name` under each of `prefixes`, with their indexed
/// values, all read from one index handle.
/// `None` when a reindex is owed, so the caller reads the documents instead.
pub(crate) async fn prefix_entries(
    index_manager: &IndexManager,
    datastore: &NamespaceView,
    systemstore: &NamespaceView,
    lens_store: Option<&Arc<dyn TransformStore>>,
    collection: &Collection,
    index_name: &str,
    prefixes: &[Vec<NormalValue>],
) -> query::error::Result<Option<Vec<Vec<IndexEntryValues>>>> {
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
    let mut found = Vec::with_capacity(prefixes.len());
    for prefix in prefixes {
        let entries = index
            .scan_prefix(datastore, prefix, false)
            .await
            .map_err(|e| index_read_query_error(e, Some("index error")))?
            .collect_all()
            .await
            .map_err(|e| QueryError::execution(format!("index iteration error: {e}")))?;
        found.push(entries.into_iter().map(values_of).collect());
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
