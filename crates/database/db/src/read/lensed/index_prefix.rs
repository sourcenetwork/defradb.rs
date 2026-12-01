//! Reads a prefix of an index in the caller's snapshot.

use std::sync::Arc;

use datastore::NamespaceView;
use document::NormalValue;
use futures::stream::{self, StreamExt, TryStreamExt};
use lens::TransformStore;
use query::error::{QueryError, Result};
use query::fetcher::{IndexEntryValues, IndexScanEntry};

use crate::collection::Collection;
use crate::index::IndexManager;

pub(super) async fn read_index_prefix(
    collection: &Collection,
    datastore: &NamespaceView,
    systemstore: &NamespaceView,
    lens_store: &Arc<dyn TransformStore>,
    index_name: &str,
    prefix_values: &[NormalValue],
) -> Result<Option<Vec<IndexScanEntry>>> {
    let index_manager = IndexManager::from_indexes(
        collection.resolved_root_id(),
        collection.schema(),
        collection.write_indexes(),
        collection.crdts(),
    )
    .map_err(|e| QueryError::execution(format!("index manager error: {e}")))?;
    let entries = crate::read::index_entries::prefix_entries(
        &index_manager,
        datastore,
        systemstore,
        Some(lens_store),
        collection,
        crate::read::index_entries::PrefixRead {
            index_name,
            prefixes: &[prefix_values.to_vec()],
            limit: None,
        },
    )
    .await?
    .ok_or_else(|| QueryError::IndexOwed(collection.schema().name.clone()))?;
    let entries = stream::iter(entries.into_iter().flatten().map(
        |IndexEntryValues {
             doc_short_id,
             values,
         }| {
            async move {
                let doc_id = crate::docid::map::get_doc_id(systemstore, doc_short_id)
                    .await
                    .map_err(|e| QueryError::execution(format!("doc ID resolution error: {e}")))?;
                Ok::<_, QueryError>(
                    doc_id.map(|doc_id| query::fetcher::IndexScanEntry { doc_id, values }),
                )
            }
        },
    ))
    .buffered(32)
    .try_filter_map(|entry| async move { Ok(entry) })
    .try_collect()
    .await?;
    Ok(Some(entries))
}
