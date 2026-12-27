//! Shared cursor-seek helper for index scan fetchers.

use crate::error::index_read_query_error;
use datastore::NamespaceView;
use query::planner::index_selection::CursorSeek;
use storage::index::{IndexIterator, RangeIterator};
use storage::keys::{doc_id_index::encode_doc_short_id, SEPARATOR};

/// Apply a cursor seek to a `RangeIterator` when `cursor_seek` is `Some`.
///
/// This is the single source of truth used by all three fetcher impls
/// (`DbDocFetcher`, `LensedDocFetcher`, `LensedAutoCommitFetcher`).
pub(crate) async fn apply_cursor_seek_to_iterator(
    iter: &mut RangeIterator,
    cursor_seek: &Option<CursorSeek>,
    systemstore: &NamespaceView,
    collection_short_id: u32,
) -> Result<(), query::error::QueryError> {
    if let Some(ref seek) = cursor_seek {
        let result = async {
            let key = resolve_cursor_seek_key_query(seek, systemstore, collection_short_id).await?;
            iter.apply_cursor_seek(key, seek.inclusive, seek.reversed)
                .await
                .map_err(|e| index_read_query_error(e.into(), Some("cursor seek error")))
        }
        .await;
        if result.is_err() {
            let _ = iter.close().await;
        }
        return result;
    }
    Ok(())
}

pub async fn resolve_cursor_seek_key(
    seek: &CursorSeek,
    systemstore: &NamespaceView,
    collection_short_id: u32,
) -> crate::Result<Vec<u8>> {
    resolve_cursor_seek_key_query(seek, systemstore, collection_short_id)
        .await
        .map_err(crate::Error::QueryBoundary)
}
pub(crate) async fn resolve_cursor_seek_key_query(
    seek: &CursorSeek,
    systemstore: &NamespaceView,
    collection_short_id: u32,
) -> Result<Vec<u8>, query::error::QueryError> {
    let mut key = seek.seek_key.clone();
    let Some(doc_id) = seek.boundary_doc_id.as_deref() else {
        return Ok(key);
    };

    let doc_short_id =
        crate::docid::map::get_doc_short_id(systemstore, collection_short_id, doc_id)
            .await
            .map_err(|e| {
                query::error::QueryError::execution(format!("doc ID resolution error: {e}"))
            })?
            .ok_or_else(query::error::QueryError::cursor_invalid)?;

    key.push(SEPARATOR);
    key.extend_from_slice(&encode_doc_short_id(doc_short_id));
    Ok(key)
}

pub(super) async fn collect_with_limit<I>(
    iter: &mut I,
    limit: Option<u64>,
    offset: u64,
    value_filter: Option<&query::planner::index_selection::ScanValueFilter>,
    budget: &mut workers::Budget,
) -> Result<(Vec<u64>, u64), query::error::QueryError>
where
    I: IndexIterator,
{
    let result: query::error::Result<_> = async {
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

            // Apply scan-level value filter (matches Go's indexLikeMatcher)
            if let Some(filter) = value_filter {
                if let Some(first_value) = entry.values.first() {
                    if !filter.matches_value(first_value) {
                        continue;
                    }
                }
            }

            // Skip offset entries
            if skipped < offset {
                skipped += 1;
                continue;
            }

            entries.push(entry.doc_short_id);

            // Early termination when limit reached
            if let Some(lim) = limit {
                if entries.len() >= lim as usize {
                    break;
                }
            }
        }

        Ok((entries, total_iterated))
    }
    .await;
    let closed = iter
        .close()
        .await
        .map_err(|e| index_read_query_error(e.into(), Some("index close error")));
    let entries = result?;
    closed?;
    Ok(entries)
}
