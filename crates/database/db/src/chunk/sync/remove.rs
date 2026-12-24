//! Deletes one chunk document, for a parent's write and for a merge alike.

use datastore::NamespaceView;
use document::DocID;
use query::error::{QueryError, Result};

use crate::block::builder::{write_delete_block_with_inputs, BlockResult};

use super::{json, ChunkCollection};

/// Removes the chunk `doc_short_id` from this node's own state (values, index
/// entries, owed embeddings) and writes no block. A parent's delete removes
/// its chunks with this, so only the parent's delete block replicates.
pub(crate) async fn purge(target: &ChunkCollection, doc_short_id: u64) -> Result<Option<DocID>> {
    let Some(doc_id) = doc_id_of(target, doc_short_id).await? else {
        return Ok(None);
    };
    if !remove_values_and_indexes(target, &doc_id, doc_short_id, true).await? {
        return Ok(None);
    }
    Ok(Some(doc_id))
}

pub(crate) struct Removed {
    pub(crate) doc_id: DocID,
    pub(crate) block: BlockResult,
    pub(crate) before: Option<serde_json::Value>,
}

/// Deletes the chunk `doc_short_id` if live, unsigned so every node writes the same block.
pub(crate) async fn remove(
    target: &ChunkCollection,
    blockstore: &NamespaceView,
    headstore: &NamespaceView,
    doc_short_id: u64,
) -> Result<Option<Removed>> {
    remove_checked(target, blockstore, headstore, doc_short_id, true).await
}

/// Like [`remove`], for deleting an old-generation chunk inside the same
/// transaction that just activated the superseding embedding-switch version.
pub(crate) async fn remove_superseded(
    target: &ChunkCollection,
    blockstore: &NamespaceView,
    headstore: &NamespaceView,
    doc_short_id: u64,
) -> Result<Option<Removed>> {
    remove_checked(target, blockstore, headstore, doc_short_id, false).await
}

async fn remove_checked(
    target: &ChunkCollection,
    blockstore: &NamespaceView,
    headstore: &NamespaceView,
    doc_short_id: u64,
    require_current: bool,
) -> Result<Option<Removed>> {
    let collection = &target.collection;
    let Some(doc_id) = doc_id_of(target, doc_short_id).await? else {
        return Ok(None);
    };
    let before = collection
        .get_with_datastore(&target.datastore, doc_short_id, &doc_id)
        .await
        .map_err(|e| QueryError::execution(format!("chunk read failed: {e}")))?
        .and_then(|doc| json(&doc));
    if !remove_values_and_indexes(target, &doc_id, doc_short_id, require_current).await? {
        return Ok(None);
    }
    let block = write_delete_block_with_inputs(
        blockstore,
        headstore,
        &doc_id.to_string(),
        storage::keys::doc_id_index::DocRef::new(collection.resolved_root_id(), doc_short_id),
        collection.version_id(),
        None,
        None,
        None,
        None,
        target.index_manager.owed_requests(),
    )
    .await
    .map_err(|error| {
        error.into_query_error_in(&format!(
            "failed to write chunk delete block on collection {}",
            collection.name()
        ))
    })?;
    crate::docid::map::set_block_doc_id_mapping(
        &target.systemstore,
        &block.cid.to_string(),
        &doc_id.to_string(),
    )
    .await
    .map_err(|e| QueryError::execution(e.to_string()))?;
    Ok(Some(Removed {
        doc_id,
        block,
        before,
    }))
}

async fn doc_id_of(target: &ChunkCollection, doc_short_id: u64) -> Result<Option<DocID>> {
    let Some(doc_id) = crate::docid::map::get_doc_id(&target.systemstore, doc_short_id)
        .await
        .map_err(|e| QueryError::execution(e.to_string()))?
    else {
        tracing::warn!(doc_short_id, chunks = %target.collection.name(), "chunk index names a document with no DocID");
        return Ok(None);
    };
    DocID::from_string(&doc_id)
        .map(Some)
        .map_err(|e| QueryError::execution(format!("invalid chunk DocID: {e}")))
}

/// Deletes the chunk's values and index entries; `false` if it was not live.
async fn remove_values_and_indexes(
    target: &ChunkCollection,
    doc_id: &DocID,
    doc_short_id: u64,
    require_current: bool,
) -> Result<bool> {
    let collection = &target.collection;
    let existed = if require_current {
        collection
            .delete_with_indexes(
                &target.datastore,
                doc_id,
                doc_short_id,
                &target.index_manager,
            )
            .await
    } else {
        collection
            .delete_superseded_with_indexes(
                &target.datastore,
                doc_id,
                doc_short_id,
                &target.index_manager,
            )
            .await
    }
    .map_err(|e| QueryError::execution(format!("chunk delete error: {e}")))?;
    Ok(existed)
}
