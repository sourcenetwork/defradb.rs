//! Creates and deletes single chunk documents in the parent's transaction.

use defra_core::encryption::EncryptionConfig;
use document::{DocID, Document, NormalValue};
use query::error::{QueryError, Result};
use query::mutator::DerivedWrite;
use query::prepared::{PreparedInputKind, PreparedInputRequest};
use rapidhash::RapidHashSet;
use schema::{CHUNK_HASH_FIELD, CHUNK_SOURCE_CID_FIELD, CHUNK_SOURCE_ID_FIELD, CHUNK_TEXT_FIELD};
use storage::corekv::Store;

use storage::keys::doc_id_index::DocRef;

use crate::block::builder::{build_document_blocks, insert_computed_blocks, BuildError};
use crate::collection::Collection;
use crate::event::emission::register_update_event_callback;
use crate::owed::Asks;
use crate::write::autocommit::helpers::{register_created_doc, write_local_create};

use super::remove::{remove, remove_superseded, Removed};
use super::{json, ChunkCollection, ChunkWrites};

/// The chunk of `parent` holding `text`, not yet written.
pub(crate) fn chunk_document(
    collection: &Collection,
    parent: &str,
    text: String,
    hash: &str,
) -> Result<Document> {
    let mut doc = Document::new(collection.schema_arc());
    let invalid = |e: document::Error| QueryError::execution(format!("chunk document: {e}"));
    doc.set(
        CHUNK_SOURCE_ID_FIELD,
        NormalValue::String(parent.to_string()),
    )
    .map_err(invalid)?;
    doc.set(CHUNK_TEXT_FIELD, NormalValue::String(text))
        .map_err(invalid)?;
    doc.set(CHUNK_HASH_FIELD, NormalValue::String(hash.to_string()))
        .map_err(invalid)?;
    Ok(doc)
}

impl<S> ChunkWrites<'_, S>
where
    S: Store + 'static,
{
    // Take the short ID from the memo when there is one, so a retried attempt
    // gives the chunk the same ID, keys and blocks as the first try.
    // The key names the collection and the commit: two fields can share a text,
    // and a revert inside one transaction makes a chunk again under a new commit.
    pub(super) async fn short_id(
        &self,
        chunks_col: u32,
        generation: &str,
        parent: &str,
        hash: &str,
        source: &str,
    ) -> Result<u64> {
        let draw = || async {
            self.db
                .next_doc_short_id()
                .await
                .map_err(|e| QueryError::execution(e.to_string()))
        };
        let Some(inputs) = self.prepared_inputs else {
            return draw().await;
        };
        let request = PreparedInputRequest::new(
            PreparedInputKind::Allocation,
            [
                b"chunk-short-id-v4".as_slice(),
                &chunks_col.to_be_bytes(),
                generation.as_bytes(),
                b"/",
                parent.as_bytes(),
                b"/",
                hash.as_bytes(),
                b"/",
                source.as_bytes(),
            ]
            .concat(),
        );
        let drawn = match inputs.get(&request) {
            Some(drawn) => drawn,
            None => {
                let short_id = draw().await?;
                inputs.insert(request, short_id.to_be_bytes().as_slice())
            }
        };
        <[u8; 8]>::try_from(drawn.as_ref())
            .map(u64::from_be_bytes)
            .map_err(|_| QueryError::execution("invalid prepared chunk short ID"))
    }

    /// The commit a backup being imported names for this chunk, so it keeps its ID.
    pub(super) fn imported_source(
        &self,
        target: &ChunkCollection,
        parent: &str,
        hash: &str,
    ) -> Result<Option<cid::Cid>> {
        let Some(inputs) = self.prepared_inputs else {
            return Ok(None);
        };
        let request = crate::chunk::source::imported_source_request(
            target.collection.resolved_root_id(),
            parent,
            hash,
        );
        inputs
            .get(&request)
            .map(|cid| {
                std::str::from_utf8(&cid)
                    .ok()
                    .and_then(|cid| cid.parse().ok())
                    .ok_or_else(|| QueryError::execution("invalid imported chunk sourceCID"))
            })
            .transpose()
    }

    /// The chunk of `parent` holding `text`, before its vectors.
    pub(super) fn chunk_document(
        target: &ChunkCollection,
        parent: &str,
        text: String,
        hash: String,
    ) -> Result<Document> {
        chunk_document(&target.collection, parent, text, &hash)
    }

    /// Gives the chunk the vectors a backup being imported holds for its
    /// text, and returns whether it is still owed one.
    pub(super) fn set_imported_vectors(
        &self,
        target: &ChunkCollection,
        doc: &mut Document,
        hash: &str,
    ) -> Result<bool> {
        let mut owed = false;
        for embedding in &target.collection.schema().vector_embeddings {
            let field = &embedding.field_name;
            let request = crate::chunk::source::imported_vector_request(
                target.collection.resolved_root_id(),
                field,
                hash,
            );
            let Some(vector) = self.prepared_inputs.and_then(|inputs| inputs.get(&request)) else {
                owed = true;
                continue;
            };
            let vector: Vec<f64> = serde_json::from_slice(&vector)
                .map_err(|e| QueryError::execution(format!("invalid imported vector: {e}")))?;
            doc.set(field, NormalValue::Float64Array(vector))
                .map_err(|e| QueryError::execution(e.to_string()))?;
        }
        Ok(owed)
    }

    /// Sets the chunk's vectors from the memo, or returns the first request
    /// it lacks. Every miss is noted in the memo, so one wave answers them all.
    pub(crate) fn embed(
        &self,
        collection: &Collection,
        doc: &mut Document,
    ) -> Result<Option<PreparedInputRequest>> {
        let embeddings = &collection.schema().vector_embeddings;
        if embeddings.is_empty() {
            return Ok(None);
        }
        // The model is never called inside the transaction, so with no memo
        // there is nowhere to take the vector from.
        let inputs = self.prepared_inputs.ok_or_else(|| {
            QueryError::execution(format!(
                "{} needs its embeddings prepared before the transaction",
                collection.name()
            ))
        })?;
        let config = self.db.options().embedding_config();
        // Schema checks make this unreachable today. A chunk is never written
        // again, so one stored without its vector would stay without one.
        for embedding in embeddings {
            if let Err(missing) =
                crate::search::embedding::resolve_embedding_config_checked(embedding, &config)
            {
                let missing = match missing {
                    crate::search::embedding::MissingEmbeddingConfig::Url => "URL",
                    crate::search::embedding::MissingEmbeddingConfig::Model => "model",
                };
                return Err(QueryError::execution(format!(
                    "a chunk embedding needs a {missing}: set it on the @embedding or in the node's embedding config. Field: {}.{}",
                    collection.name(),
                    embedding.field_name
                )));
            }
        }
        match crate::search::embedding::set_embedding_from_inputs(
            embeddings,
            doc,
            true,
            &RapidHashSet::default(),
            &config,
            inputs,
        ) {
            Ok(_) => Ok(None),
            Err(QueryError::NeedsInput(request)) => Ok(Some(request)),
            Err(error) => Err(error),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn create(
        &self,
        target: &ChunkCollection,
        parent: &str,
        mut doc: Document,
        hash: String,
        encrypt: bool,
        sign: bool,
        owes: Option<&Asks>,
    ) -> Result<DerivedWrite> {
        let collection = &target.collection;
        let encryption = encrypt.then(|| EncryptionConfig {
            encrypt_doc: true,
            encrypt_fields: Vec::new(),
        });
        let generation = collection
            .schema()
            .embedding_generation
            .as_deref()
            .unwrap_or("");
        let identity = DocRef::new(
            collection.resolved_root_id(),
            self.short_id(
                collection.resolved_root_id(),
                generation,
                parent,
                &hash,
                &source_of(&doc),
            )
            .await?,
        );
        let blockstore = self.blockstore()?;
        let headstore = self.headstore()?;
        // With a memo the block writer asks it for keys, so a retry reuses
        // them and nothing remote runs inside the attempt.
        match self.prepared_inputs {
            Some(_) => crate::write::create::seed_identity(self.db, &mut doc, identity),
            None => {
                crate::write::prepare::prepare_keys_with_stores(
                    self.db,
                    &mut doc,
                    identity,
                    None,
                    encryption.as_ref(),
                    Some((&blockstore, &headstore)),
                    None,
                )
                .await?
            }
        }
        let failed = |error: BuildError| {
            error.into_query_error_in(&format!(
                "failed to write chunk blocks on collection {}",
                collection.name()
            ))
        };
        // An unprotected parent's chunks are unsigned, so every node builds
        // the same blocks and DocID for a chunk.
        let signing = sign.then(|| self.context.signing()).flatten();
        let built = build_document_blocks(
            &blockstore,
            &headstore,
            &doc,
            collection.schema(),
            identity,
            None,
            encryption.as_ref(),
            signing,
            self.db.kms().as_ref(),
            self.prepared_inputs,
            None,
        )
        .await
        .map_err(failed)?;
        insert_computed_blocks(&blockstore, &headstore, &built, None)
            .await
            .map_err(|error| {
                crate::error::storage_query_error(
                    error,
                    &format!(
                        "failed to write chunk blocks on collection {}",
                        collection.name()
                    ),
                )
            })?;
        let mut block = built.block_result;
        // A peer can't read an encrypted chunk's fields and a signed chunk's
        // first block names its writer, so their IDs stay their first block's,
        // as the merge reads them. A plain chunk's ID leaves out its vector,
        // so two nodes of one embedding generation name it alike.
        if !encrypt && signing.is_none() {
            block.doc_id = crate::chunk::id::of_document(collection.schema(), &doc)
                .map_err(|e| QueryError::execution(e.to_string()))?
                .to_string();
        }
        let doc_id = register_created_doc(
            None,
            self.context,
            &target.systemstore,
            &target.datastore,
            collection,
            &doc,
            identity.doc_short_id,
            &block,
            Default::default(),
        )
        .await?;
        doc.set_id(doc_id.clone());
        write_local_create(
            &target.datastore,
            collection,
            &doc,
            identity.doc_short_id,
            &target.index_manager,
        )
        .await?;
        if let Some(asks) = owes {
            crate::chunk::embed::owe(target, identity.doc_short_id, asks).await?;
        }
        self.publish(
            collection,
            &doc_id,
            block.cid,
            block.block.clone(),
            json(&doc),
        )?;
        doc.clear_write_preparation();
        Ok(DerivedWrite {
            collection_name: collection.name().to_string(),
            collection_id: collection.collection_id().to_string(),
            doc_id,
            document: Some(doc),
            commit_cid: block.cid,
            commit_block: block.block,
        })
    }

    pub(crate) async fn delete(
        &self,
        target: &ChunkCollection,
        doc_short_id: u64,
    ) -> Result<Option<DerivedWrite>> {
        self.delete_checked(target, doc_short_id, true).await
    }

    pub(crate) async fn delete_superseded(
        &self,
        target: &ChunkCollection,
        doc_short_id: u64,
    ) -> Result<Option<DerivedWrite>> {
        self.delete_checked(target, doc_short_id, false).await
    }

    async fn delete_checked(
        &self,
        target: &ChunkCollection,
        doc_short_id: u64,
        require_current: bool,
    ) -> Result<Option<DerivedWrite>> {
        let collection = &target.collection;
        let removed = if require_current {
            remove(
                target,
                &self.blockstore()?,
                &self.headstore()?,
                doc_short_id,
            )
            .await?
        } else {
            remove_superseded(
                target,
                &self.blockstore()?,
                &self.headstore()?,
                doc_short_id,
            )
            .await?
        };
        let Some(Removed {
            doc_id,
            block,
            before,
        }) = removed
        else {
            return Ok(None);
        };
        // Published like a create, so the delete follows the parent to its peers.
        self.publish(collection, &doc_id, block.cid, block.block.clone(), before)?;
        Ok(Some(DerivedWrite {
            collection_name: collection.name().to_string(),
            collection_id: collection.collection_id().to_string(),
            doc_id,
            document: None,
            commit_cid: block.cid,
            commit_block: block.block,
        }))
    }

    pub(super) fn publish(
        &self,
        collection: &Collection,
        doc_id: &DocID,
        cid: cid::Cid,
        block: bytes::Bytes,
        document_json: Option<serde_json::Value>,
    ) -> Result<()> {
        register_update_event_callback(
            self.txn,
            self.db.event_bus(),
            self.broadcaster,
            self.db.local_commit_release(),
            collection.name().to_string(),
            collection.collection_id().to_string(),
            doc_id.to_string(),
            cid,
            block,
            document_json,
            None,
            None,
            self.follows.clone(),
            self.context.origin().map(str::to_owned),
        )
        .map_err(|e| {
            QueryError::execution(format!("failed to register chunk update callback: {e}"))
        })
    }

    pub(super) fn blockstore(&self) -> Result<datastore::NamespaceView> {
        self.txn
            .blockstore()
            .map_err(|e| QueryError::execution(format!("failed to get blockstore: {e}")))
    }

    pub(super) fn headstore(&self) -> Result<datastore::NamespaceView> {
        self.txn
            .headstore()
            .map_err(|e| QueryError::execution(format!("failed to get headstore: {e}")))
    }
}

fn source_of(doc: &Document) -> String {
    doc.get(CHUNK_SOURCE_CID_FIELD)
        .and_then(NormalValue::as_str)
        .unwrap_or_default()
        .to_string()
}
