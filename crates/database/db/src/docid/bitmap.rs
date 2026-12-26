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
//! a root carries the same value, which `patch_collection` and a re-add enforce, and the
//! open rebuilds the root's bitmap when any of its versions carries it.

use datastore::NamespaceView;
use schema::CollectionVersion;
use storage::corekv::Key;
use storage::keys::systemstore::CollectionKey;
use storage::keys::{DocIDBitmapBuiltKey, DocIDBitmapKey};
use storage::merge::docid_bitmap::{
    live_documents, mark_deleted, mark_live, operand_from_ids, state_from_ids,
};

use crate::collection::loader::get_collection_with_lazy_load_query;
use crate::error::{Error, Result};
use crate::txn::DbTxn;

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

/// Replace a collection's bitmap with an empty one and write the marker that
/// lets a count read it. The open seeds the root's documents on top, in the
/// same transaction, so marks an earlier build left never survive.
pub(crate) async fn reset(datastore: &NamespaceView, collection_short_id: u32) -> Result<()> {
    let empty = state_from_ids(std::iter::empty::<u64>(), std::iter::empty::<u64>());
    datastore
        .set(&key(collection_short_id), &empty)
        .await
        .map_err(Error::from)?;
    datastore
        .set(&built_key(collection_short_id), b"1")
        .await
        .map_err(Error::from)
}

/// Delete the bitmap state a collection root has: its value and built marker.
pub(crate) async fn disable(datastore: &NamespaceView, collection_short_id: u32) -> Result<()> {
    for key in [key(collection_short_id), built_key(collection_short_id)] {
        if datastore.get(&key).await.map_err(Error::from)?.is_some() {
            datastore.delete(&key).await.map_err(Error::from)?;
        }
    }
    Ok(())
}

/// Start the root of `added`, a collection added again, without the bitmap its
/// earlier life left, and give the versions that survived it `added`'s flag.
pub(crate) async fn restart_root(
    systemstore: &NamespaceView,
    datastore: &NamespaceView,
    added: &CollectionVersion,
) -> Result<()> {
    disable(datastore, added.resolved_root_id()).await?;
    let versions = crate::definition::loader::get_collections_by_collection_id(
        systemstore,
        &added.collection_id,
    )
    .await?;
    for mut version in versions {
        if version.docid_bitmap == added.docid_bitmap {
            continue;
        }
        version.docid_bitmap = added.docid_bitmap;
        let data = serde_json::to_vec(&version).map_err(|error| {
            Error::collection_schema_json(
                format!(
                    "failed to serialize schema version '{}'",
                    version.version_id
                ),
                error,
            )
        })?;
        systemstore
            .set(&CollectionKey::new(&version.version_id).bytes(), &data)
            .await
            .map_err(Error::from)?;
    }
    Ok(())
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
