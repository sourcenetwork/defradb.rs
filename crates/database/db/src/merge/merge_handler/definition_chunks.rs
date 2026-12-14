//! Holds a peer's definition blocks to the `@chunk` rules a local schema follows.

use super::*;
use schema::SchemaError;

impl<S, B> DbMergeHandler<S, B>
where
    S: Store,
    B: blockstore::Blockstore,
{
    /// The rule a chunk collection breaks against its parent, when this node
    /// holds the parent. Without it there is nothing to check yet, and the
    /// chunk collection does nothing until a parent writes into it.
    pub(super) async fn chunk_parent_error(
        &self,
        systemstore: &NamespaceView,
        chunks: &CollectionVersion,
    ) -> Result<Option<SchemaError>, MergeError> {
        if chunks.chunk_of.is_none() {
            return Ok(None);
        }
        let Some(FieldKind::Relation { collection_id, .. }) = chunks
            .field_by_name(schema::CHUNK_SOURCE_FIELD)
            .map(|field| &field.kind)
        else {
            return Ok(None);
        };
        let held =
            crate::definition::loader::get_collections_by_collection_id(systemstore, collection_id)
                .await
                .map_err(MergeError::Database)?;
        Ok(held
            .iter()
            .find(|parent| !parent.is_placeholder)
            .and_then(|parent| schema::ensure_chunk_parent(parent, chunks).err()))
    }
}

/// The `@chunk` rule `version` breaks. A patch keeps the settings of the
/// version it supersedes; a first version follows the rules the SDL enforces.
pub(super) fn chunk_settings_error(
    previous: Option<&CollectionVersion>,
    version: &CollectionVersion,
) -> Option<SchemaError> {
    match previous {
        Some(previous) => schema::ensure_chunk_settings_kept(previous, version).err(),
        None => schema::chunk_settings_errors(version)
            .into_iter()
            .next()
            .map(Into::into),
    }
}

/// Validates the embedding-switch fields and field-immutability rules carried
/// by a synced collection definition block.
pub(super) fn validate_synced_embedding_switch(
    previous: Option<&CollectionVersion>,
    payload: &CollectionDefinitionDeltaPayload,
    version: &CollectionVersion,
    node_embedding_url: &str,
) -> Option<String> {
    if let Some(prev) = previous {
        if prev.is_generated() && prev.fields != version.fields {
            return Some(format!(
                "synced definition for generated chunk collection '{}' cannot mutate fields",
                version.name
            ));
        }
    }
    let Some(generation) = payload.embedding_generation.as_deref() else {
        if !payload.vector_embeddings.is_empty() || !payload.vector_index_dimensions.is_empty() {
            return Some(
                "synced definition carries embedding switch settings without embeddingGeneration"
                    .to_string(),
            );
        }
        return None;
    };
    let Some(prev) = previous else {
        return Some(
            "synced first collection version cannot declare an embeddingGeneration".to_string(),
        );
    };
    if payload.vector_embeddings.is_empty() {
        return Some("synced embedding switch is missing vectorEmbeddings".to_string());
    }
    let mut seen_embeddings = rapidhash::RapidHashSet::default();
    for embedding in &payload.vector_embeddings {
        if !seen_embeddings.insert(embedding.field_name.as_str()) {
            return Some(format!(
                "synced embedding switch has duplicate vectorEmbedding '{}'",
                embedding.field_name
            ));
        }
        if !embedding.url.is_empty()
            && (node_embedding_url.is_empty() || embedding.url != node_embedding_url)
        {
            let matches_prev_url = prev
                .vector_embeddings
                .iter()
                .find(|prev_emb| prev_emb.field_name == embedding.field_name)
                .is_some_and(|prev_emb| prev_emb.url == embedding.url);
            if !matches_prev_url {
                return Some(format!(
                    "synced embedding switch cannot set a different URL on '{}'; configure the node's embedding endpoint or leave url empty",
                    embedding.field_name
                ));
            }
        }
    }
    if seen_embeddings.len() != prev.vector_embeddings.len()
        || !prev
            .vector_embeddings
            .iter()
            .all(|emb| seen_embeddings.contains(emb.field_name.as_str()))
    {
        return Some(
            "synced embedding switch vectorEmbeddings do not match existing embedding fields"
                .to_string(),
        );
    }
    let mut seen_indexes = rapidhash::RapidHashSet::default();
    for update in &payload.vector_index_dimensions {
        if !seen_indexes.insert(update.name.as_str()) {
            return Some(format!(
                "synced embedding switch has duplicate vectorIndexDimensions '{}'",
                update.name
            ));
        }
        let matches_vector = prev
            .indexes
            .iter()
            .any(|index| index.name == update.name && index.is_vector());
        if !matches_vector {
            return Some(format!(
                "synced embedding switch names unknown or non-vector index '{}'",
                update.name
            ));
        }
        if update.dimensions == 0 {
            return Some(format!(
                "synced embedding switch sets zero dimensions on vector index '{}'",
                update.name
            ));
        }
    }
    let expected_vector_indexes = prev
        .indexes
        .iter()
        .filter(|index| index.is_vector())
        .count();
    if seen_indexes.len() != expected_vector_indexes {
        return Some(format!(
            "synced embedding switch specifies {} vectorIndexDimensions, expected {}",
            seen_indexes.len(),
            expected_vector_indexes
        ));
    }
    if prev.embedding_generation.as_deref() == Some(generation) {
        if schema::definition_validation::chunk_embedding_settings_unchanged(prev, version) {
            return None;
        }
        return Some(format!(
            "synced definition for '{}' changed embedding settings without advancing embeddingGeneration",
            version.name
        ));
    }
    if !schema::definition_validation::chunk_embedding_switch_settings(prev, version) {
        return Some(format!(
            "synced definition for '{}' is not a valid chunk embedding switch",
            version.name
        ));
    }
    match schema::embedding_generation_id(
        &prev.version_id,
        &version.vector_embeddings,
        &version.indexes,
    ) {
        Ok(expected) if expected == *generation => None,
        Ok(expected) => Some(format!(
            "synced embeddingGeneration '{}' does not match expected '{}'",
            generation, expected
        )),
        Err(error) => Some(format!(
            "failed to verify synced embeddingGeneration: {error}"
        )),
    }
}

/// Rejects the block, so the receiver quarantines it and no version of it is stored.
pub(super) fn reject_chunk_settings(
    version: &CollectionVersion,
    error: &SchemaError,
) -> MergeOutcome {
    tracing::warn!(
        collection_name = %version.name,
        version_id = %version.version_id,
        chunked_fields = ?version.chunked_fields,
        chunk_of = ?version.chunk_of,
        %error,
        "Synced collection definition rejected: its @chunk settings break the schema rules"
    );
    MergeOutcome::rejected(error.to_string())
}
