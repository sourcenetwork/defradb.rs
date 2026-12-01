//! Reading index entries without the documents they point to.

use std::sync::Arc;

use datastore::NamespaceView;
use document::NormalValue;
use lens::TransformStore;
use query::fetcher::IndexEntryValues;
use query::QueryError;
use storage::index::IndexIterator;

use crate::collection::Collection;
use crate::index::IndexManager;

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
    let mut found = Vec::with_capacity(prefixes.len());
    let mut remaining = limit.unwrap_or(u64::MAX);
    for prefix in prefixes {
        if remaining == 0 {
            found.push(Vec::new());
            continue;
        }
        let mut iter = index
            .scan_prefix(datastore, prefix, false)
            .await
            .map_err(|e| QueryError::execution(format!("index error: {e}")))?;
        let mut entries = Vec::new();
        while remaining > 0 {
            let Some(entry) = iter
                .next()
                .await
                .map_err(|e| QueryError::execution(format!("index iteration error: {e}")))?
            else {
                break;
            };
            entries.push(IndexEntryValues {
                doc_short_id: entry.doc_short_id,
                values: entry.values,
            });
            remaining -= 1;
        }
        found.push(entries);
    }
    Ok(Some(found))
}
