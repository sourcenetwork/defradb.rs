//! Checks on chunk writes that arrive from peers.

use document::{Document, NormalValue};
use schema::{
    CollectionVersion, CHUNK_HASH_FIELD, CHUNK_SOURCE_CID_FIELD, CHUNK_SOURCE_ID_FIELD,
    CHUNK_TEXT_FIELD,
};

use super::hash::text_hash;

/// Why a merged chunk is refused.
#[derive(Debug, thiserror::Error)]
pub enum ChunkMergeError {
    #[error("a chunk cannot change after it is created. Field: {0}")]
    Changed(String),
    #[error("a chunk's hash does not match its text")]
    HashMismatch,
    #[error("a chunk's text and hash must both be strings")]
    NotText,
    #[error("a chunk's vector must be {numbers}. Field: {field}", numbers = numbers(*.dimensions))]
    NotVector { field: String, dimensions: usize },
}

fn numbers(dimensions: usize) -> String {
    match dimensions {
        0 => "a list of numbers".to_string(),
        n => format!("{n} numbers"),
    }
}

/// Refuses a delta of a chunk's vector that is no vector of the length its
/// index declares. The delta alone decides, so every node decides the same
/// whatever its chunk holds.
pub fn check_vector_delta(
    chunks: &CollectionVersion,
    field: &str,
    value: &NormalValue,
) -> crate::Result<()> {
    if chunks.chunk_of.is_none()
        || !chunks
            .vector_embeddings
            .iter()
            .any(|embedding| embedding.field_name == field)
    {
        return Ok(());
    }
    let dimensions = chunks
        .indexes
        .iter()
        .filter(|index| {
            index
                .fields
                .first()
                .is_some_and(|first| first.name == field)
        })
        .find_map(|index| index.vector().map(|vector| vector.dimensions as usize))
        .unwrap_or(0);
    let length = match value {
        NormalValue::Float32Array(vector) | NormalValue::NillableFloat32Array(Some(vector)) => {
            vector.iter().all(|v| v.is_finite()).then_some(vector.len())
        }
        NormalValue::Float64Array(vector) | NormalValue::NillableFloat64Array(Some(vector)) => {
            vector.iter().all(|v| v.is_finite()).then_some(vector.len())
        }
        NormalValue::IntArray(vector) | NormalValue::NillableIntArray(Some(vector)) => {
            Some(vector.len())
        }
        _ => None,
    };
    match length {
        Some(length) if length > 0 && (dimensions == 0 || length == dimensions) => Ok(()),
        _ => Err(ChunkMergeError::NotVector {
            field: field.to_string(),
            dimensions,
        }
        .into()),
    }
}

/// Refuses a change to any field of a chunk but its vectors, and a chunk whose
/// text and hash aren't a matching pair. Only an `encrypted` merge may leave
/// them out, as fields this node can't read. A vector may come later than its
/// chunk, and may change: every node that made the chunk embeds it, and the
/// vector's register keeps one on every node, so the writer's own block need
/// not be the first.
pub fn check_chunk_merge(
    old: Option<&Document>,
    merged: &Document,
    encrypted: bool,
) -> crate::Result<()> {
    let schema = merged.collection();
    if let Some(old) = old {
        let is_vector = |field: &str| {
            schema
                .vector_embeddings
                .iter()
                .any(|embedding| embedding.field_name == field)
        };
        // The fixed fields count even when unset, so a merge can't fill one in.
        // Other unset fields don't: a field outside the schema is dropped later.
        let fixed = [
            CHUNK_SOURCE_ID_FIELD,
            CHUNK_TEXT_FIELD,
            CHUNK_HASH_FIELD,
            CHUNK_SOURCE_CID_FIELD,
        ];
        if let Some(field) = fixed
            .into_iter()
            .chain(old.field_names())
            .filter(|field| !is_vector(field))
            .find(|field| old.get(field) != merged.get(field))
        {
            return Err(ChunkMergeError::Changed(field.to_string()).into());
        }
    }
    match (merged.get(CHUNK_TEXT_FIELD), merged.get(CHUNK_HASH_FIELD)) {
        (Some(NormalValue::String(text)), Some(NormalValue::String(hash))) => {
            if text_hash(text) != *hash {
                return Err(ChunkMergeError::HashMismatch.into());
            }
            Ok(())
        }
        // The read path checks the hash once this node can read the text.
        (None, None) if encrypted => Ok(()),
        _ => Err(ChunkMergeError::NotText.into()),
    }
}
