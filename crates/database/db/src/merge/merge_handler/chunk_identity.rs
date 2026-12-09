//! The DocID a document's first block starts, which for a plain chunk comes from its fields.

use defra_core::block::DAGLink;
use schema::{CHUNK_HASH_FIELD, CHUNK_SOURCE_CID_FIELD, CHUNK_SOURCE_ID_FIELD};

use super::*;

impl<S, B> DbMergeHandler<S, B>
where
    S: Store,
    B: blockstore::Blockstore,
{
    /// The DocID the genesis composite `block`, stored under `cid`, starts.
    pub(super) async fn genesis_doc_id(
        &self,
        cid: &Cid,
        block: &Block,
    ) -> std::result::Result<String, MergeError> {
        match self.chunk_genesis_id(block).await? {
            Some(doc_id) => Ok(doc_id),
            None => Ok(crate::block::builder::derive_doc_id(cid)),
        }
    }

    // The writer named the chunk the same way (`chunk::id`), so its vector plays no part.
    async fn chunk_genesis_id(
        &self,
        block: &Block,
    ) -> std::result::Result<Option<String>, MergeError> {
        // A protected parent's chunk is signed by its writer, so its first block's
        // CID is its ID, as the writer's own `ChunkWrites::create` leaves it.
        if block.signature.is_some() {
            return Ok(None);
        }
        let CrdtDelta::Composite(payload) = &block.delta else {
            return Ok(None);
        };
        let links = block.links.as_deref().unwrap_or_default();
        if !links.iter().any(|link| link.name == CHUNK_SOURCE_ID_FIELD) {
            return Ok(None);
        }
        let Some(collection) = self
            .block_collection(&payload.collection_version_id, None)
            .await?
        else {
            // Not held yet: the writer named the chunk from its fields, so wait
            // for the collection instead of falling back to the block CID.
            return Err(MergeError::MissingMetadata(format!(
                "schema version {} is not held; a chunk's ID needs its collection",
                payload.collection_version_id
            )));
        };
        if collection.schema().chunk_of.is_none() {
            return Ok(None);
        }
        let mut parts = Vec::with_capacity(3);
        for field in [
            CHUNK_SOURCE_ID_FIELD,
            CHUNK_SOURCE_CID_FIELD,
            CHUNK_HASH_FIELD,
        ] {
            match self.plain_string(links, field).await? {
                Some(value) => parts.push(value),
                None => return Ok(None),
            }
        }
        let doc_id = crate::chunk::id::chunk_doc_id(
            collection.collection_id(),
            &parts[0],
            &parts[1],
            &parts[2],
            collection.schema().embedding_generation.as_deref(),
        )
        .map_err(MergeError::Database)?;
        Ok(Some(doc_id.to_string()))
    }

    /// The string `field` holds in its linked block, or `None` when it has no
    /// readable one: an encrypted chunk keeps the ID of its first block.
    async fn plain_string(
        &self,
        links: &[DAGLink],
        field: &str,
    ) -> std::result::Result<Option<String>, MergeError> {
        let Some(link) = links.iter().find(|link| link.name == field) else {
            return Ok(None);
        };
        // Missing here means not fetched yet, so the merge waits and tries again.
        let bytes = self
            .blockstore
            .get(&link.link)
            .await
            .map_err(|e| MergeError::Storage(e.to_string()))?
            .ok_or_else(|| {
                MergeError::MissingMetadata(format!(
                    "a chunk's {field} block {} is missing",
                    link.link
                ))
            })?;
        let Ok(field_block) = Block::from_dag_cbor(&bytes) else {
            return Ok(None);
        };
        if field_block.encryption.is_some() {
            return Ok(None);
        }
        // The delta names the field the merge will store the value under, so a
        // block reached by the wrong link derives no ID.
        let delta = match field_block.delta.field() {
            Some(delta) if delta.field_name == field => delta,
            _ => return Ok(None),
        };
        let value = ciborium::from_reader::<NormalValue, _>(delta.data).ok();
        match value {
            Some(NormalValue::String(value)) => Ok(Some(value)),
            _ => Ok(None),
        }
    }
}
