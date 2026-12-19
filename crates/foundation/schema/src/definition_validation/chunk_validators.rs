//! Validators for `@chunk` settings and generated chunk collections.

use super::DefinitionState;
use crate::{chunk_settings_change, chunk_settings_errors, ChunkSettingsError, CollectionVersion};

fn previous<'a>(
    old_state: &'a DefinitionState,
    new_col: &CollectionVersion,
) -> Option<&'a CollectionVersion> {
    old_state
        .collections_by_id
        .get(&new_col.version_id)
        .or_else(|| {
            old_state
                .active_by_collection_id
                .get(&new_col.collection_id)
        })
        .filter(|old| !old.is_placeholder)
}

/// Chunk settings and chunk collections can't change after the schema is
/// added, because existing chunks were cut with them.
pub(super) fn validate_chunks_not_modified(
    new_state: &DefinitionState,
    old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    for new_col in &new_state.collections {
        let Some(old_col) = previous(old_state, new_col) else {
            // Only the SDL can add chunk settings, since it also generates the chunk collection.
            if !new_col.is_placeholder
                && (!new_col.chunked_fields.is_empty() || new_col.chunk_of.is_some())
            {
                errs.push(format!(
                    "chunk settings cannot be added by a patch. Collection: {}",
                    new_col.name
                ));
            }
            continue;
        };
        if let Some(changed) = chunk_settings_change(old_col, new_col) {
            errs.push(format!(
                "collection chunk settings cannot be mutated. Collection: {}, Changed: {changed}",
                new_col.name
            ));
        } else if old_col.is_generated() && new_col.fields != old_col.fields {
            errs.push(format!(
                "a generated chunk collection's fields cannot be mutated. Collection: {}",
                new_col.name
            ));
        } else if old_col.is_generated()
            && new_col.vector_embeddings != old_col.vector_embeddings
            && !chunk_embedding_switch(old_col, new_col)
        {
            errs.push(format!(
                "a generated chunk collection's embeddings cannot be mutated. Collection: {}",
                new_col.name
            ));
        }
        // The SDL moves such an embedding onto the chunks; on the parent it would embed the whole text.
        for embedding in &new_col.vector_embeddings {
            if new_col
                .chunked_fields
                .iter()
                .any(|chunked| embedding.reads(&chunked.field_name))
            {
                errs.push(format!(
                    "an embedding over a chunked field belongs to its chunk collection. Field: {}.{}",
                    new_col.name, embedding.field_name
                ));
            }
        }
        // The SDL moves it onto the chunks for the same reason: there are the passages.
        for fulltext in &new_col.fulltext_indexes {
            if new_col
                .chunked_fields
                .iter()
                .any(|chunked| chunked.field_name == fulltext.field_name)
            {
                errs.push(format!(
                    "a full-text index over a chunked field belongs to its chunk collection. Field: {}.{}",
                    new_col.name, fulltext.field_name
                ));
            }
        }
        for chunked in &old_col.chunked_fields {
            if new_col.field_by_name(&chunked.field_name).is_none() {
                errs.push(format!(
                    "a chunked field cannot be removed. Field: {}.{}",
                    new_col.name, chunked.field_name
                ));
            }
        }
    }
    errs
}

/// A view's documents come from its query, so there is no write to cut chunks on.
pub(super) fn chunks_in_views(collections: &[CollectionVersion]) -> Vec<String> {
    collections
        .iter()
        .filter(|col| col.query.is_some() || col.downsample_source.is_some())
        .flat_map(|col| {
            col.chunked_fields.iter().map(move |chunked| {
                ChunkSettingsError::InView {
                    field: format!("{}.{}", col.name, chunked.field_name),
                }
                .to_string()
            })
        })
        .collect()
}

/// New collections follow the `@chunk` rules the SDL enforces, however they were built.
pub(super) fn validate_chunk_settings(
    new_state: &DefinitionState,
    _old_state: &DefinitionState,
) -> Vec<String> {
    new_state
        .collections
        .iter()
        .flat_map(chunk_settings_errors)
        .map(|error| error.to_string())
        .collect()
}

/// Structural check shared by single-step and multi-hop chunk embedding switches:
/// both versions are generated, keep identical fields, keep the same embedding
/// target fields/templates, and only change dimensions of existing vector indexes
/// on those embedding fields.
fn chunk_embedding_switch_compatible(old: &CollectionVersion, new: &CollectionVersion) -> bool {
    if !old.is_generated()
        || !new.is_generated()
        || old.fields != new.fields
        || old.vector_embeddings.is_empty()
        || old.vector_embeddings.len() != new.vector_embeddings.len()
        || old.indexes.len() != new.indexes.len()
    {
        return false;
    }
    old.vector_embeddings
        .iter()
        .zip(&new.vector_embeddings)
        .all(|(before, after)| {
            before.field_name == after.field_name
                && before.fields == after.fields
                && before.template == after.template
        })
        && old.indexes.iter().zip(&new.indexes).all(|(before, after)| {
            if before == after {
                return true;
            }
            let (Some(before_vector), Some(mut after_vector)) =
                (before.vector(), after.vector().copied())
            else {
                return false;
            };
            if after_vector.dimensions == 0 {
                return false;
            }
            if !new.vector_embeddings.iter().any(|embedding| {
                before
                    .fields
                    .first()
                    .is_some_and(|field| field.name == embedding.field_name)
            }) {
                return false;
            }
            after_vector.dimensions = before_vector.dimensions;
            let mut normalized = after.clone().as_vector(after_vector);
            // Local activation allocates a fresh index ID per switch, so synced
            // descendants (e.g. V2 synced while V0 was active) carry an older ID
            // until activated. Normalize the ID when comparing compatibility.
            normalized.id = before.id;
            before == &normalized
        })
}

/// Whether `old` and `new` carry identical embedding configurations and index
/// descriptions (ignoring runtime index IDs allocated per local activation).
pub fn chunk_embedding_settings_unchanged(
    old: &CollectionVersion,
    new: &CollectionVersion,
) -> bool {
    old.vector_embeddings == new.vector_embeddings
        && old.indexes.len() == new.indexes.len()
        && old.indexes.iter().zip(&new.indexes).all(|(before, after)| {
            if before == after {
                return true;
            }
            let mut normalized = after.clone();
            normalized.id = before.id;
            before == &normalized
        })
}

/// Whether `new` differs from `old` only in replacement embedding settings and
/// dimensions of existing vector indexes on those embedding fields, ignoring
/// whether either version is active (used both by local patches and synced
/// definition validation).
pub fn chunk_embedding_switch_settings(old: &CollectionVersion, new: &CollectionVersion) -> bool {
    chunk_embedding_switch_compatible(old, new) && !chunk_embedding_settings_unchanged(old, new)
}

/// Whether a forward multi-hop activation (`V0 -> V1 -> V2`) may switch from
/// `old` to `new`: permits returning to `old`'s embedding/index settings when
/// `new` carries a distinct forward `embedding_generation`.
pub fn chunk_embedding_switch_forward(old: &CollectionVersion, new: &CollectionVersion) -> bool {
    chunk_embedding_switch_compatible(old, new)
        && (old.embedding_generation != new.embedding_generation
            || !chunk_embedding_settings_unchanged(old, new))
}

/// Whether the difference in an active patch is confined to replacement
/// embedding settings and dimensions of their existing vector indexes.
pub fn chunk_embedding_switch(old: &CollectionVersion, new: &CollectionVersion) -> bool {
    old.is_active && new.is_active && chunk_embedding_switch_settings(old, new)
}
