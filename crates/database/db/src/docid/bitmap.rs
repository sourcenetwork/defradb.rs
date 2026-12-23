//! Per-collection DocID bitmap maintenance.
//!
//! The bitmap is opt-in: a collection keeps one only when its definition
//! carries `@docIDBitmap`, and its writes, its rebuild at open and its count
//! all read that one node-local flag. Without it nothing is written and no
//! count reads one.
//!
//! A new root builds an empty bitmap at creation. A reused root and a root
//! enabled by patch count from rows until the next open rebuilds their bitmap.
//! Disabling a root clears its bitmap and built marker in the patch transaction.
//!
//! The flag belongs to a collection root, not to one version: every version of
//! a root carries the same value, which `patch_collection` enforces, and the
//! open rebuilds the root's bitmap when any of its versions carries it.

use datastore::NamespaceView;
use schema::CollectionVersion;
use storage::corekv::Key;
use storage::keys::{DocIDBitmapBuiltKey, DocIDBitmapKey};
use storage::merge::docid_bitmap::{
    live_documents, mark_deleted, mark_live, operand_from_ids, state_from_ids,
};

use crate::collection::loader::get_collection_with_lazy_load_query;
use crate::error::{Error, Result};
use crate::txn::DbTxn;

const BACKFILL_MERGE_IDS: usize = 8_000;

fn key(collection_short_id: u32) -> Vec<u8> {
    DocIDBitmapKey::new(collection_short_id).bytes()
}

fn built_key(collection_short_id: u32) -> Vec<u8> {
    DocIDBitmapBuiltKey::new(collection_short_id).bytes()
}

/// Whether `schema` opts into the bitmap.
pub(crate) fn enabled(schema: &CollectionVersion) -> bool {
    schema.docid_bitmap
}

/// Mark a document live in its collection's bitmap, when the collection keeps
/// one.
pub(crate) async fn add(
    datastore: &NamespaceView,
    collection: &CollectionVersion,
    doc_short_id: u64,
) -> Result<()> {
    if !enabled(collection) {
        return Ok(());
    }
    datastore
        .merge(
            &key(collection.resolved_root_id()),
            &mark_live(doc_short_id),
        )
        .await
        .map_err(Error::from)
}

/// Mark a document deleted in its collection's bitmap, when the collection
/// keeps one.
pub(crate) async fn remove(
    datastore: &NamespaceView,
    collection: &CollectionVersion,
    doc_short_id: u64,
) -> Result<()> {
    if !enabled(collection) {
        return Ok(());
    }
    datastore
        .merge(
            &key(collection.resolved_root_id()),
            &mark_deleted(doc_short_id),
        )
        .await
        .map_err(Error::from)
}

/// Mark several documents deleted with one bitmap merge, when the collection
/// keeps a bitmap.
pub(crate) async fn remove_many<I>(
    datastore: &NamespaceView,
    collection: &CollectionVersion,
    doc_short_ids: I,
) -> Result<()>
where
    I: IntoIterator<Item = u64>,
{
    if !enabled(collection) {
        return Ok(());
    }
    datastore
        .merge(
            &key(collection.resolved_root_id()),
            &operand_from_ids(std::iter::empty::<u64>(), doc_short_ids),
        )
        .await
        .map_err(Error::from)
}

/// Rebuild a collection's bitmap from its document rows and deletion markers,
/// in the transaction of an open that no writer shares, then write the marker
/// that lets a count read it.
///
/// The rebuild never trusts a stored bitmap: a key an earlier build wrote
/// could hold marks of documents this store no longer has (a purge or a
/// truncate between opens), and the state it replaces is one value, so the
/// domain the merge folds over has no leftovers. `present` and `deleted` are
/// the short IDs of the collection's rows and of its deletion markers.
pub(crate) async fn rebuild(
    datastore: &NamespaceView,
    collection_short_id: u32,
    present: impl IntoIterator<Item = u64>,
    deleted: impl IntoIterator<Item = u64>,
) -> Result<()> {
    let key = key(collection_short_id);
    let mut present = present.into_iter();
    let mut deleted = deleted.into_iter();
    // The first write sets the whole value, so an earlier build's marks are
    // replaced rather than merged into: the domain the merge folds over has no
    // leftovers. Later chunks are blind merges, so each operand stays under
    // the store's value-size limit.
    let mut written = false;
    loop {
        let mut batch_present = Vec::new();
        let mut batch_deleted = Vec::new();
        while batch_present.len() + batch_deleted.len() < BACKFILL_MERGE_IDS {
            if let Some(doc_short_id) = present.next() {
                batch_present.push(doc_short_id);
            } else if let Some(doc_short_id) = deleted.next() {
                batch_deleted.push(doc_short_id);
            } else {
                break;
            }
        }
        if batch_present.is_empty() && batch_deleted.is_empty() {
            break;
        }
        if written {
            let operand = operand_from_ids(batch_present, batch_deleted);
            datastore.merge(&key, &operand).await.map_err(Error::from)?;
        } else {
            let value = state_from_ids(batch_present, batch_deleted);
            datastore.set(&key, &value).await.map_err(Error::from)?;
            written = true;
        }
    }
    if !written {
        let value = state_from_ids(std::iter::empty::<u64>(), std::iter::empty::<u64>());
        datastore.set(&key, &value).await.map_err(Error::from)?;
    }
    datastore
        .set(&built_key(collection_short_id), b"1")
        .await
        .map_err(Error::from)
}

/// Delete a collection's bitmap and marker, when it no longer keeps one.
///
/// Returns whether anything was deleted, so an open can skip the writes, and
/// the transaction, for a root that never had a bitmap: a collection that never
/// opted in costs nothing at open.
pub(crate) async fn disable(datastore: &NamespaceView, collection_short_id: u32) -> Result<bool> {
    let mut deleted = false;
    for key in [key(collection_short_id), built_key(collection_short_id)] {
        if datastore.get(&key).await.map_err(Error::from)?.is_some() {
            datastore.delete(&key).await.map_err(Error::from)?;
            deleted = true;
        }
    }
    Ok(deleted)
}

/// Whether a collection root has either bitmap state key.
pub(crate) async fn has_state(datastore: &NamespaceView, collection_short_id: u32) -> Result<bool> {
    for key in [key(collection_short_id), built_key(collection_short_id)] {
        if datastore.get(&key).await.map_err(Error::from)?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Live documents of the named collection, read in `txn` so an explicit
/// transaction counts its own uncommitted creates and deletes.
///
/// `None` when the collection does not keep a bitmap, when no open built one
/// (no marker), or when the marker holds no value: the caller then scans. An
/// absent value must not read as zero, which is the right count for a
/// collection whose bitmap was never built only by accident.
pub(crate) async fn count_in_txn(
    txn: &DbTxn,
    collection_name: &str,
) -> query::error::Result<Option<u64>> {
    let (collection, datastore, _) =
        get_collection_with_lazy_load_query(txn, collection_name).await?;
    if !enabled(collection.schema()) {
        return Ok(None);
    }
    let short_id = collection.resolved_root_id();
    let storage_error = |e: crate::error::Error| {
        query::error::QueryError::execution(format!("storage error: {}", e))
    };
    if datastore
        .get(&built_key(short_id))
        .await
        .map_err(|e| storage_error(Error::from(e)))?
        .is_none()
    {
        return Ok(None);
    }
    let value = datastore
        .get_parts(&key(short_id), &[])
        .await
        .map_err(|e| storage_error(Error::from(e)))?;
    let Some(value) = value else {
        return Ok(None);
    };
    let bitmap = live_documents(Some(&value)).ok_or_else(|| {
        query::error::QueryError::execution("invalid DocID bitmap value".to_string())
    })?;
    Ok(Some(bitmap.len()))
}
