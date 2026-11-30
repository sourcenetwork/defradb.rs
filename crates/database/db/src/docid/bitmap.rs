//! Per-collection DocID bitmap maintenance.

use datastore::NamespaceView;
use storage::corekv::Key;
use storage::keys::DocIDBitmapKey;
use storage::merge::docid_bitmap::{live_documents, mark_deleted, mark_live, operand_from_ids};

use crate::error::{Error, Result};

fn key(collection_short_id: u32) -> Vec<u8> {
    DocIDBitmapKey::new(collection_short_id).bytes()
}

/// Mark a document live in its collection's bitmap.
pub(crate) async fn add(
    datastore: &NamespaceView,
    collection_short_id: u32,
    doc_short_id: u64,
) -> Result<()> {
    datastore
        .merge(&key(collection_short_id), &mark_live(doc_short_id))
        .await
        .map_err(Error::Storage)
}

/// Mark a document deleted in its collection's bitmap.
pub(crate) async fn remove(
    datastore: &NamespaceView,
    collection_short_id: u32,
    doc_short_id: u64,
) -> Result<()> {
    datastore
        .merge(&key(collection_short_id), &mark_deleted(doc_short_id))
        .await
        .map_err(Error::Storage)
}

/// Seed a collection's bitmap from its existing document rows and deletion
/// markers. This runs only when the bitmap key is absent, so an open after the
/// first one reads no collection rows.
pub(crate) async fn backfill(
    datastore: &NamespaceView,
    collection_short_id: u32,
    present: impl IntoIterator<Item = u64>,
    deleted: impl IntoIterator<Item = u64>,
) -> Result<()> {
    let key = key(collection_short_id);
    if datastore.get(&key).await.map_err(Error::Storage)?.is_some() {
        return Ok(());
    }
    let operand = operand_from_ids(present, deleted);
    datastore
        .merge(&key, &operand)
        .await
        .map_err(Error::Storage)
}

/// Number of live documents in a collection's bitmap.
pub(crate) async fn live_count(datastore: &NamespaceView, collection_short_id: u32) -> Result<u64> {
    let value = datastore
        .get_parts(&key(collection_short_id), &[])
        .await
        .map_err(Error::Storage)?;
    live_documents(value.as_deref())
        .map(|bitmap| bitmap.len())
        .ok_or_else(|| Error::Other("invalid DocID bitmap value".into()))
}
