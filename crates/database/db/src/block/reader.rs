//! Reading committed blocks and their deltas through `DB` / `DbTxn`.

use crate::block::builder::{BlockResult, DocHeadsSnapshot};
use document::{DocID, Document};

/// Read a committed document by ID from a collection, in a `Send`-safe way.
///
/// Used by the SE artifact retry path to regenerate search tags from a
/// document's current field values (mirrors Go's
/// `Coordinator.retrySEArtifacts`). The read transaction is owned and discarded
/// internally; no transaction reference crosses an `.await`, so the returned
/// future is `Send` and can run on the background retry task.
pub async fn read_document_for_se(
    db: &crate::database::DB,
    collection_id: &str,
    doc_id: &str,
) -> crate::Result<Option<Document>> {
    let collection = match db
        .find_collection_by_id(collection_id)
        .map_err(|e| format!("failed to load collection: {e}"))?
    {
        Some(collection) => collection,
        None => return Ok(None),
    };

    let parsed_doc_id =
        DocID::from_string(doc_id).map_err(|e| format!("invalid doc id '{doc_id}': {e}"))?;

    let txn = db
        .new_txn(true)
        .await
        .map_err(|e| format!("failed to create read txn: {e}"))?;
    let datastore = txn
        .datastore()
        .map_err(|e| format!("failed to get datastore: {e}"))?;
    let systemstore = txn
        .systemstore()
        .map_err(|e| format!("failed to get systemstore: {e}"))?;

    let (doc_short_id, canonical_doc_id) = match collection
        .resolve_doc_identity(&systemstore, &parsed_doc_id)
        .await
        .map_err(|e| format!("failed to resolve doc short id: {e}"))?
    {
        Some(id) => id,
        None => {
            drop(datastore);
            drop(systemstore);
            let _ = txn.force_discard();
            return Ok(None);
        }
    };

    let doc_bytes = datastore
        .get(&collection.doc_key(doc_short_id))
        .await
        .map_err(|e| format!("failed to read document: {e}"))?;
    let version_bytes = datastore
        .get(&collection.version_key(doc_short_id))
        .await
        .map_err(|e| format!("failed to read document version: {e}"))?;
    drop(datastore);
    drop(systemstore);
    let _ = txn.force_discard();

    let Some(doc_bytes) = doc_bytes else {
        return Ok(None);
    };
    let mut document = crdt::stored::document_from_storage(
        &doc_bytes,
        collection.schema_arc(),
        collection.crdts(),
    )
    .map_err(|e| format!("failed to decode document: {e}"))?;
    document.set_id(canonical_doc_id);
    if let Some(version_bytes) = version_bytes {
        if let Ok(version) = String::from_utf8(version_bytes.into()) {
            document.set_collection_version_id(version);
        }
    }
    Ok(Some(document))
}

/// Read the latest composite block for a document from the committed store.
///
/// After a mutation (create/update/delete), the composite block and its CID
/// are written to the blockstore and headstore as part of the transaction.
/// This function reads the committed composite head CID from the headstore,
/// then fetches the corresponding block bytes from the blockstore.
///
/// Use this instead of `build_blocks_from_document` for P2P broadcast after
/// updates/deletes, since `build_blocks_from_document` recreates blocks from
/// scratch with wrong priority/heads.
///
/// A `@dagless` document has no block: the result's is empty.
pub async fn read_latest_composite_block(
    db: &crate::database::DB,
    doc_id: &str,
) -> crate::Result<BlockResult> {
    let txn = db
        .new_txn(true)
        .await
        .map_err(|e| format!("Failed to create read txn: {}", e))?;

    let headstore = txn
        .headstore()
        .map_err(|e| format!("Failed to get headstore: {}", e))?;
    let systemstore = txn
        .systemstore()
        .map_err(|e| format!("Failed to get systemstore: {}", e))?;

    let doc_ref = crate::docid::map::get_doc_ref(&systemstore, doc_id)
        .await
        .map_err(|e| format!("Failed to resolve doc ref: {}", e))?
        .ok_or_else(|| format!("No doc-ID mapping found for doc {}", doc_id))?;
    if db
        .find_collection_by_root_id(doc_ref.collection_short_id)
        .is_some_and(|collection| collection.schema().is_dagless)
    {
        return Ok(crate::write::dagless::changed(doc_id, 0)?);
    }
    let doc_short_id = doc_ref.doc_short_id;

    let composite_cid = DocHeadsSnapshot::load(&headstore, doc_short_id)
        .await?
        .field_heads("C")
        .first()
        .copied()
        .ok_or_else(|| format!("No composite head found for doc {}", doc_id))?;

    let blockstore = txn
        .blockstore()
        .map_err(|e| format!("Failed to get blockstore: {}", e))?;

    let block_bytes = blockstore
        .get(&composite_cid.to_bytes())
        .await
        .map_err(|e| format!("Failed to read composite block: {}", e))?
        .ok_or_else(|| format!("Composite block not found for CID {}", composite_cid))?;

    let _ = txn.force_discard();

    Ok(BlockResult {
        cid: composite_cid,
        block: block_bytes,
        doc_id: doc_id.to_string(),
        field_cids: vec![],
        encryption_cids: vec![],
        signature_cids: vec![],
    })
}
