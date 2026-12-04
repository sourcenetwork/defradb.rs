//! Checks on chunk writes that arrive from peers.

use document::{Document, NormalValue};
use schema::{CHUNK_HASH_FIELD, CHUNK_SOURCE_CID_FIELD, CHUNK_SOURCE_ID_FIELD, CHUNK_TEXT_FIELD};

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
    #[error("a chunk must arrive with its vector. Field: {0}")]
    NoVector(String),
    #[error("a chunk vector must be a float array. Field: {0}")]
    InvalidVector(String),
    #[error("a chunk vector has {actual} dimensions, expected {expected}. Field: {field}")]
    DimensionMismatch {
        field: String,
        expected: usize,
        actual: usize,
    },
}

/// Refuses a change to any stored field of a chunk, a chunk whose text and hash
/// aren't a matching pair, one without its vector, or one whose vector length
/// disagrees with its vector index.
///
/// Only an `encrypted` merge may leave text/vector out, as fields this node
/// can't read. When `first_block` is true (two nodes independently created the
/// same chunk DocID in the same generation), their vectors may differ and LWW
/// picks the winner; any later update (`first_block == false`) may not change
/// the vector either.
pub fn check_chunk_merge(
    old: Option<&Document>,
    merged: &Document,
    encrypted: bool,
    first_block: bool,
) -> Result<(), ChunkMergeError> {
    let schema = merged.collection();
    let vectors = schema
        .vector_embeddings
        .iter()
        .map(|embedding| embedding.field_name.as_str());
    let is_vector_field = |field: &str| vectors.clone().any(|v| v == field);
    if let Some(old) = old {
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
            .chain(vectors.clone())
            .chain(old.field_names())
            .find(|field| {
                if first_block && is_vector_field(field) {
                    return false;
                }
                old.get(field) != merged.get(field)
            })
        {
            return Err(ChunkMergeError::Changed(field.to_string()));
        }
    }
    match (merged.get(CHUNK_TEXT_FIELD), merged.get(CHUNK_HASH_FIELD)) {
        (Some(NormalValue::String(text)), Some(NormalValue::String(hash))) => {
            if text_hash(text) != *hash {
                return Err(ChunkMergeError::HashMismatch);
            }
            if !encrypted {
                // A later write of the same text reuses this chunk, so its text would have no vector.
                for field in vectors {
                    let value = merged.get(field);
                    if value.is_none_or(|v| matches!(v, NormalValue::Null)) {
                        return Err(ChunkMergeError::NoVector(field.to_string()));
                    }
                    let Some(actual) = value.and_then(vector_len) else {
                        return Err(ChunkMergeError::InvalidVector(field.to_string()));
                    };
                    if let Some(expected) = indexed_dimensions(schema, field) {
                        if actual != expected {
                            return Err(ChunkMergeError::DimensionMismatch {
                                field: field.to_string(),
                                expected,
                                actual,
                            });
                        }
                    }
                }
            }
            Ok(())
        }
        // The read path checks the hash once this node can read the text.
        (None, None) if encrypted => Ok(()),
        _ => Err(ChunkMergeError::NotText),
    }
}

fn indexed_dimensions(schema: &schema::CollectionVersion, field: &str) -> Option<usize> {
    schema.indexes.iter().find_map(|index| {
        let vector = index.vector()?;
        if vector.dimensions == 0 {
            return None;
        }
        index
            .fields
            .first()
            .is_some_and(|indexed| indexed.name == field)
            .then_some(vector.dimensions as usize)
    })
}

fn vector_len(value: &NormalValue) -> Option<usize> {
    match value {
        NormalValue::Float32Array(v) => Some(v.len()),
        NormalValue::Float64Array(v) => Some(v.len()),
        _ => None,
    }
}
