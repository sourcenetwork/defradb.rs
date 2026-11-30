//! Checks whether a parent's current text uses a chunk.

use std::mem::size_of;
use std::sync::Arc;

use chunk_split::hash::text_hash;
use chunk_split::split::{split, ChunkConfig, UnknownSplitterVersion};
use cid::Cid;
use document::{Document, NormalValue};
use rapidhash::RapidHashSet;
use schema::{ChunkedField, CHUNK_HASH_FIELD, CHUNK_SOURCE_ID_FIELD, CHUNK_TEXT_FIELD};

pub(crate) struct ChunkFields {
    pub(crate) parent_id: String,
    text: String,
    hash: String,
}

impl ChunkFields {
    pub(crate) fn new(parent_id: &str, text: &str, hash: &str) -> Self {
        Self {
            parent_id: parent_id.to_owned(),
            text: text.to_owned(),
            hash: hash.to_owned(),
        }
    }

    pub(crate) fn from_document(chunk: &Document) -> Option<Self> {
        let field = |name| chunk.get(name).and_then(NormalValue::as_str);
        Some(Self::new(
            field(CHUNK_SOURCE_ID_FIELD)?,
            field(CHUNK_TEXT_FIELD)?,
            field(CHUNK_HASH_FIELD)?,
        ))
    }

    /// The chunk's hash, if it matches its text, so a chunk can't claim another's hash.
    pub(crate) fn verified_hash(&self) -> Option<&str> {
        (text_hash(&self.text) == self.hash).then_some(self.hash.as_str())
    }
}

/// The hashes of the chunks a live parent's current text uses.
pub(crate) fn parent_hashes(
    parent: &Document,
    chunked: &ChunkedField,
) -> Option<RapidHashSet<String>> {
    if parent.is_deleted() {
        return None;
    }
    let parent_text = parent
        .get(&chunked.field_name)
        .and_then(NormalValue::as_str)?;
    text_hashes(parent_text, chunked)
}

/// A parent head is immutable, so its cut is reusable across requests.
#[derive(Clone, PartialEq, Eq, Hash)]
struct CutKey {
    head: Cid,
    field: String,
    max_chars: u32,
    overlap: u32,
    splitter_version: u32,
}

impl CutKey {
    fn new(head: Cid, chunked: &ChunkedField) -> Self {
        Self {
            head,
            field: chunked.field_name.clone(),
            max_chars: chunked.max_chars,
            overlap: chunked.overlap,
            splitter_version: chunked.splitter_version,
        }
    }
}

/// The cut hashes of parent documents, bounded by bytes and shared by the
/// runners of one node.
pub(crate) struct ChunkCutCache {
    cuts: inputs::Cache<CutKey, Arc<RapidHashSet<String>>>,
}

impl Default for ChunkCutCache {
    fn default() -> Self {
        Self::new(8 * 1024 * 1024)
    }
}

impl ChunkCutCache {
    pub(crate) fn new(bytes: usize) -> Self {
        Self {
            cuts: inputs::Cache::new(bytes, None),
        }
    }

    pub(crate) fn get_or_cut(
        &self,
        parent: &Document,
        chunked: &ChunkedField,
    ) -> Option<Arc<RapidHashSet<String>>> {
        let Some(head) = parent.head().cloned() else {
            return parent_hashes(parent, chunked).map(Arc::new);
        };
        let key = CutKey::new(head, chunked);
        if let Some(hashes) = self.cuts.get(&key, 0) {
            return Some(hashes);
        }
        let hashes = Arc::new(parent_hashes(parent, chunked)?);
        let bytes = size_of::<CutKey>()
            .saturating_add(key.field.len())
            .saturating_add(hashes.iter().map(|hash| hash.len() + 32).sum::<usize>());
        self.cuts
            .insert(key, Arc::clone(&hashes), bytes, 0, self.cuts.generation());
        Some(hashes)
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.cuts.len()
    }

    #[cfg(test)]
    fn bytes(&self) -> usize {
        self.cuts.bytes()
    }
}

/// The hashes of the chunks `text` cuts into, or `None` when this node
/// can't run the field's splitter.
pub(crate) fn text_hashes(text: &str, chunked: &ChunkedField) -> Option<RapidHashSet<String>> {
    let config = match splitter(chunked) {
        Ok(config) => config,
        Err(error) => {
            tracing::warn!(
                field = %chunked.field_name,
                splitter_version = chunked.splitter_version,
                %error,
                "chunk splitter not supported on this node; this field's chunks are hidden"
            );
            return None;
        }
    };
    Some(cut_hashes(text, &config))
}

/// The splitter `chunked` cuts its text with, if this node can run it.
pub(crate) fn splitter(chunked: &ChunkedField) -> Result<ChunkConfig, UnknownSplitterVersion> {
    ChunkConfig::new(
        chunked.splitter_version,
        chunked.max_chars as usize,
        chunked.overlap as usize,
    )
}

/// The hashes of the chunks `config` cuts `text` into.
pub(crate) fn cut_hashes(text: &str, config: &ChunkConfig) -> RapidHashSet<String> {
    split(text, config)
        .into_iter()
        .map(|chunk| chunk.hash)
        .collect()
}

/// The parent a chunk names.
pub(crate) fn chunk_parent_id(chunk: &Document) -> Option<&str> {
    chunk
        .get(CHUNK_SOURCE_ID_FIELD)
        .and_then(NormalValue::as_str)
}

/// The chunk's hash, if it matches its text, so a chunk can't claim another's hash.
pub(crate) fn verified_hash(chunk: &Document) -> Option<&str> {
    let text = chunk.get(CHUNK_TEXT_FIELD).and_then(NormalValue::as_str)?;
    let hash = chunk.get(CHUNK_HASH_FIELD).and_then(NormalValue::as_str)?;
    (text_hash(text) == hash).then_some(hash)
}

pub(crate) fn chunk_fields() -> RapidHashSet<String> {
    [CHUNK_SOURCE_ID_FIELD, CHUNK_TEXT_FIELD, CHUNK_HASH_FIELD]
        .into_iter()
        .map(String::from)
        .collect()
}

pub(crate) fn parent_fields(chunked: &ChunkedField) -> RapidHashSet<String> {
    [chunked.field_name.clone()].into_iter().collect()
}

#[cfg(test)]
#[path = "chunk_parent_tests.rs"]
mod tests;
