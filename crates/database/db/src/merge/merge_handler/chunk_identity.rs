//! Generation-scoped DocID derivation for chunk genesis blocks on the merge path.
//!
//! Resolves the block's *exact* `CollectionVersion` (never the active version)
//! so a late old-generation chunk always derives its old-generation DocID and
//! an unknown future-generation chunk waits for its schema version instead of
//! falling back to a CID-derived ID.

use defra_core::block::DAGLink;
use schema::{CHUNK_HASH_FIELD, CHUNK_SOURCE_CID_FIELD, CHUNK_SOURCE_ID_FIELD};

use super::*;

impl<S, B> DbMergeHandler<S, B>
where
    S: Store,
    B: blockstore::Blockstore,
{
    /// Exact `CollectionVersion` stored under `version_id` (not redirected to
    /// the collection's active version).
    pub(super) async fn exact_collection_version(
        &self,
        version_id: &str,
        systemstore: Option<&NamespaceView>,
    ) -> std::result::Result<Option<CollectionVersion>, MergeError> {
        if let Some(collection) = self.db.get_collection_by_version_id(version_id)? {
            if collection.version_id() == version_id {
                return Ok(Some(collection.schema().clone()));
            }
        }
        if let Some(systemstore) = systemstore {
            return crate::definition::loader::get_collection_by_version_id(
                systemstore,
                version_id,
            )
            .await
            .map_err(MergeError::Database);
        }
        Ok(self
            .db
            .get_collection_by_version_id_full(version_id)
            .await?
            .map(|collection| collection.schema().clone()))
    }

    /// The DocID the genesis composite `block`, stored under `cid`, starts.
    pub(super) async fn genesis_doc_id(
        &self,
        systemstore: Option<&NamespaceView>,
        cid: &Cid,
        block: &Block,
    ) -> std::result::Result<String, MergeError> {
        match self.chunk_genesis_id(systemstore, block).await? {
            Some(doc_id) => Ok(doc_id),
            None => Ok(crate::block::builder::derive_doc_id(cid)),
        }
    }

    /// Computes the generation-scoped chunk DocID from the block's exact
    /// collection version and its linked `_sourceID`, `sourceCID`, and `hash`
    /// field blocks — ignoring the vector.
    async fn chunk_genesis_id(
        &self,
        systemstore: Option<&NamespaceView>,
        block: &Block,
    ) -> std::result::Result<Option<String>, MergeError> {
        let CrdtDelta::Composite(payload) = &block.delta else {
            return Ok(None);
        };
        if block.encryption.is_some() || block.signature.is_some() {
            return Ok(None);
        }
        let links = block.links.as_deref().unwrap_or_default();
        let has_chunk_links = [
            CHUNK_SOURCE_ID_FIELD,
            CHUNK_SOURCE_CID_FIELD,
            CHUNK_HASH_FIELD,
        ]
        .iter()
        .all(|field| links.iter().any(|link| link.name == *field));
        if !has_chunk_links {
            return Ok(None);
        }
        let Some(version) = self
            .exact_collection_version(&payload.collection_version_id, systemstore)
            .await?
            .filter(|version| !version.is_placeholder)
        else {
            return Err(MergeError::MissingMetadata(format!(
                "collection version {} for chunk genesis is not stored locally",
                payload.collection_version_id
            )));
        };
        if version.chunk_of.is_none() {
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
        let generation = version.embedding_generation.as_deref().unwrap_or("");
        let doc_id = crate::chunk::id::chunk_doc_id(
            &version.collection_id,
            generation,
            &parts[0],
            &parts[1],
            &parts[2],
        )
        .map_err(MergeError::Database)?;
        Ok(Some(doc_id.to_string()))
    }

    /// Plain string value held by the linked field block `field`, or `None`
    /// when encrypted or non-string (encrypted chunks keep their genesis CID ID).
    /// Rejects duplicate links for `field` and links whose underlying delta
    /// names a different field (preventing DocID squatting).
    async fn plain_string(
        &self,
        links: &[DAGLink],
        field: &str,
    ) -> std::result::Result<Option<String>, MergeError> {
        let mut matching = links.iter().filter(|link| link.name == field);
        let Some(link) = matching.next() else {
            return Ok(None);
        };
        if matching.next().is_some() {
            return Err(MergeError::ChunkRejected(format!(
                "chunk genesis block has duplicate '{field}' links"
            )));
        }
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
        let Some(delta) = field_block.delta.field() else {
            return Err(MergeError::ChunkRejected(format!(
                "chunk link '{field}' does not point to a field delta"
            )));
        };
        if delta.field_name != field {
            return Err(MergeError::ChunkRejected(format!(
                "chunk link '{field}' points to mismatched field '{}'",
                delta.field_name
            )));
        }
        let value = ciborium::from_reader::<NormalValue, _>(delta.data).ok();
        match value {
            Some(NormalValue::String(value)) => Ok(Some(value)),
            _ => Ok(None),
        }
    }
}
