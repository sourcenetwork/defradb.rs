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
}

/// Refuses a change to any field of a chunk but its vectors, and a chunk whose
/// text and hash aren't a matching pair. Only an `encrypted` merge may leave
/// them out, as fields this node can't read. A vector may come later than its
/// chunk, and may change: every node that made the chunk embeds it, and the
/// vector's register keeps one on every node.
pub fn check_chunk_merge(
    old: Option<&Document>,
    merged: &Document,
    encrypted: bool,
) -> Result<(), ChunkMergeError> {
    if let Some(old) = old {
        let is_vector = |field: &str| {
            merged
                .collection()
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
            return Err(ChunkMergeError::Changed(field.to_string()));
        }
    }
    match (merged.get(CHUNK_TEXT_FIELD), merged.get(CHUNK_HASH_FIELD)) {
        (Some(NormalValue::String(text)), Some(NormalValue::String(hash))) => {
            if text_hash(text) != *hash {
                return Err(ChunkMergeError::HashMismatch);
            }
            Ok(())
        }
        // The read path checks the hash once this node can read the text.
        (None, None) if encrypted => Ok(()),
        _ => Err(ChunkMergeError::NotText),
    }
}
