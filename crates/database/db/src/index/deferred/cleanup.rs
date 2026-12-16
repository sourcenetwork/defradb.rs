//! Removing what a dropped deferred index keeps besides its entries.

use datastore::NamespaceView;
use storage::corekv::IterOptions;
use storage::keys::{index_pending_log, index_position_prefix};

use crate::index::error::Result;
use crate::owed::position;

/// Whether `key` is past the entries of the index: one of its records or
/// log entries, where a drop's cleanup carries on from.
pub(crate) fn past_entries(collection_short_id: u32, index_id: u32, key: &[u8]) -> bool {
    key.starts_with(&index_position_prefix(collection_short_id, index_id))
        || key.starts_with(index_pending_log(collection_short_id, index_id).entry_prefix())
}

/// Removes up to `limit` position records of the index after `after`, then,
/// once none is left, up to `limit` log entries. Returns the number of
/// keys visited in the last step and the last key, even on a page that
/// kept every visited key.
///
/// With `documents`, the records and log entries of documents that no longer
/// exist go: the check is a point read in the same transaction that would
/// delete them, so a create that commits after a truncate collected its
/// documents — or after an earlier page read them — keeps the work it owes.
/// `None` is a dropped index, whose every record goes.
pub(crate) async fn remove_page(
    datastore: &NamespaceView,
    collection_short_id: u32,
    index_id: u32,
    after: Option<&[u8]>,
    limit: usize,
    documents: Option<&str>,
) -> Result<(usize, Option<Vec<u8>>)> {
    let limit = limit.max(1);
    let log = index_pending_log(collection_short_id, index_id);
    let in_log = after.is_some_and(|after| after.starts_with(log.entry_prefix()));
    let mut last = None;
    if !in_log {
        let records = page(
            datastore,
            index_position_prefix(collection_short_id, index_id),
            after,
            limit,
        )
        .await?;
        for key in &records {
            let gone = match documents {
                Some(collection_id) => gone(datastore, key, collection_id).await?,
                None => true,
            };
            if gone {
                datastore.delete(key).await?;
            }
        }
        if records.len() == limit {
            return Ok((records.len(), records.last().cloned()));
        }
        last = records.last().cloned();
    }
    let entries = log_page(
        datastore,
        log.entry_prefix().to_vec(),
        after.filter(|_| in_log),
        limit,
        documents.is_some(),
    )
    .await?;
    // Only the positions still there: each one in a range costs a delete.
    let mut runs: Vec<(u64, u64)> = Vec::new();
    for (at, document, _) in &entries {
        // A document that still exists keeps the entry it owes; a dropped
        // index removes everything.
        let keep = match (documents, document) {
            (Some(collection_id), Some(document)) => {
                document_exists(datastore, collection_id, *document).await?
            }
            // An item written before the item was a document names nothing
            // that can exist.
            _ => false,
        };
        if keep {
            continue;
        }
        match runs.last_mut() {
            Some((_, end)) if *end + 1 == *at => *end = *at,
            _ => runs.push((*at, *at)),
        }
    }
    for (first, through) in runs {
        datastore.truncate_log(&log, first..=through).await?;
    }
    let visited = entries.len();
    let at = entries.last().map(|(_, _, key)| key.clone());
    Ok((visited, at.or(last)))
}

/// Whether the position record `key` names a document that is gone: its key
/// ends in the document's 8 big-endian bytes.
async fn gone(datastore: &NamespaceView, key: &[u8], collection_id: &str) -> Result<bool> {
    let document = key
        .len()
        .checked_sub(8)
        .and_then(|start| key.get(start..))
        .and_then(|bytes| <[u8; 8]>::try_from(bytes).ok())
        .map(u64::from_be_bytes);
    match document {
        Some(document) => Ok(!document_exists(datastore, collection_id, document).await?),
        None => Ok(false),
    }
}

/// Whether a document body exists, read in the caller's transaction.
async fn document_exists(
    datastore: &NamespaceView,
    collection_id: &str,
    document: u64,
) -> Result<bool> {
    datastore
        .has(&storage::keys::doc_key(collection_id, document))
        .await
        .map_err(Into::into)
}

/// Up to `limit` log entries after `after`, as their positions and — when
/// `selective` — the documents they name. The walk resumes after `after` in the
/// iterator itself and asks for values only when it needs them, so a sweep of
/// survivors stays linear and a drop reads keys alone.
async fn log_page(
    datastore: &NamespaceView,
    prefix: Vec<u8>,
    after: Option<&[u8]>,
    limit: usize,
    selective: bool,
) -> Result<Vec<(u64, Option<u64>, Vec<u8>)>> {
    let mut options = IterOptions::default()
        .with_prefix(prefix)
        .with_keys_only(!selective);
    if let Some(after) = after {
        let mut start = after.to_vec();
        start.push(0);
        options = options.with_start(start);
    }
    let mut iter = datastore.iterator(options).await?;
    let mut entries = Vec::with_capacity(limit);
    while entries.len() < limit {
        let Some(pair) = iter.next().await? else {
            break;
        };
        let at = position(&pair.key)?;
        let document = if selective {
            <[u8; 8]>::try_from(&pair.value[..])
                .ok()
                .map(u64::from_be_bytes)
        } else {
            None
        };
        entries.push((at, document, pair.key));
    }
    iter.close().await?;
    Ok(entries)
}

/// Up to `limit` keys under `prefix` after `after`.
async fn page(
    datastore: &NamespaceView,
    prefix: Vec<u8>,
    after: Option<&[u8]>,
    limit: usize,
) -> Result<Vec<Vec<u8>>> {
    let mut options = IterOptions::default()
        .with_prefix(prefix)
        .with_keys_only(true);
    if let Some(after) = after {
        let mut start = after.to_vec();
        start.push(0);
        options = options.with_start(start);
    }
    let mut keys = Vec::new();
    let mut iter = datastore.iterator(options).await?;
    while keys.len() < limit {
        let Some(pair) = iter.next().await? else {
            break;
        };
        keys.push(pair.key);
    }
    iter.close().await?;
    Ok(keys)
}
