use super::*;
use blockstore::Blockstore;
use defra_core::block::generate_cid_from_bytes;
use std::sync::Arc;

/// Build IPLD blocks from a document for P2P sync.
///
/// This creates the proper Block structure that Go DefraDB expects:
/// 1. An LWW field block for each document field
/// 2. A Composite block linking all field blocks
///
/// # Arguments
///
/// * `doc` - The document to build blocks from
/// * `collection_version_id` - The collection version ID for CRDT deltas
/// * `blockstore` - Blockstore to store field blocks
///
/// # Returns
///
/// Returns `BlockResult` containing the composite block and metadata.
pub async fn build_blocks_from_document<B>(
    crdts: &crdt::Crdts,
    doc: &Document,
    schema: &CollectionVersion,
    blockstore: &Arc<B>,
) -> crate::Result<BlockResult>
where
    B: Blockstore,
{
    build_blocks_from_document_erased(crdts, doc, schema, blockstore.as_ref()).await
}

async fn build_blocks_from_document_erased(
    crdts: &crdt::Crdts,
    doc: &Document,
    schema: &CollectionVersion,
    blockstore: &dyn Blockstore,
) -> crate::Result<BlockResult> {
    doc.check_create_ops()?;
    let collection_version_id = schema.version_id.as_str();
    let mut field_links: Vec<DAGLink> = Vec::new();
    let mut field_cids: Vec<Cid> = Vec::new();
    // Each linked block's identity view CID, which the document's ID reads in
    // place of the stored one so a Blob's storage form never reaches the ID.
    let mut identity_links: Vec<(Cid, Cid)> = Vec::new();

    let immutable = compute_immutable_block(doc, schema, None, None, None)
        .map_err(|error| error.to_string())?;

    // Create a block for each field (LWW or Counter depending on CRDT type)
    for (field_name, field_value) in doc.values() {
        // Skip _docID (stored as the block key, not a CRDT field).
        // Other _-prefixed fields like _ownerID (foreign keys) DO get blocks.
        if field_name == "_docID"
            || immutable
                .as_ref()
                .is_some_and(|block| block.fields.contains(field_name))
        {
            continue;
        }

        let crdt = field_crdt_of(crdts, doc, field_name)?;
        let Some(value_bytes) = crdt
            .block_data(field_value.value(), None)
            .map_err(|error| error.to_string())?
        else {
            continue;
        };
        let delta = crdt.delta(crdt::DeltaParts {
            field_name,
            priority: 1, // Initial priority for new documents
            collection_version_id,
            nonce: 0, // Go uses nonce=0 for initial creation (deterministic CID)
            data: value_bytes,
        });

        // Create the field block
        let field_block = Block::new(delta, vec![], vec![]);

        // Serialize once, then derive CID from the same bytes
        let field_block_bytes = field_block
            .to_dag_cbor()
            .map_err(|e| format!("Failed to encode field block: {}", e))?;
        let field_cid = generate_cid_from_bytes(&field_block_bytes)
            .map_err(|e| format!("Failed to generate field CID: {}", e))?;

        // Store the field block in the blockstore
        blockstore
            .put(&field_cid, &field_block_bytes)
            .await
            .map_err(|e| format!("Failed to store field block: {}", e))?;

        tracing::debug!(
            field_name = %field_name,
            cid = %field_cid,
            crdt = %crdt.ctype(),
            "Stored field block"
        );

        // Add link to composite
        field_links.push(DAGLink::new(field_name.clone(), field_cid));
        field_cids.push(field_cid);
        if let Some(identity) = identity_cid(&field_block) {
            identity_links.push((field_cid, identity));
        }
    }

    if let Some(block) = immutable {
        blockstore
            .put(&block.cid, &block.bytes)
            .await
            .map_err(|e| format!("Failed to store immutable block: {}", e))?;
        field_links.push(block.link());
        field_cids.push(block.cid);
        if let Some(identity) = Block::from_dag_cbor(&block.bytes)
            .ok()
            .and_then(|parsed| identity_cid(&parsed))
        {
            identity_links.push((block.cid, identity));
        }
    }

    // Create the Composite delta payload
    let composite_payload = CompositeDeltaPayload {
        collection_version_id: collection_version_id.to_string(),
        priority: 1, // Initial priority
        status: 1,   // Active document
    };

    // Create the composite block with links to all field blocks
    let composite_block = Block::new(CrdtDelta::Composite(composite_payload), vec![], field_links);

    // Serialize once, then derive CID from the same bytes
    let composite_bytes = composite_block
        .to_dag_cbor()
        .map_err(|e| format!("Failed to encode composite block: {}", e))?;
    let composite_cid = generate_cid_from_bytes(&composite_bytes)
        .map_err(|e| format!("Failed to generate composite CID: {}", e))?;

    // Store the composite block
    blockstore
        .put(&composite_cid, &composite_bytes)
        .await
        .map_err(|e| format!("Failed to store composite block: {}", e))?;

    tracing::debug!(
        cid = %composite_cid,
        field_count = field_cids.len(),
        "Built composite block with field links"
    );

    Ok(BlockResult {
        cid: composite_cid,
        block: composite_bytes.into(),
        doc_id: derive_genesis_doc_id(&composite_cid, &composite_block, identity_links),
        field_cids,
        encryption_cids: vec![],
    })
}
