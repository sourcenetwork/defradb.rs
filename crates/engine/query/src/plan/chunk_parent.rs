//! Checks whether a parent's current text uses a chunk.

use std::mem::size_of;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use chunk_split::hash::text_hash;
use chunk_split::split::{ChunkConfig, Cut, Cutters};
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
    cutters: &Cutters,
) -> Option<RapidHashSet<String>> {
    if parent.is_deleted() {
        return None;
    }
    let parent_text = parent
        .get(&chunked.field_name)
        .and_then(NormalValue::as_str)?;
    text_hashes(parent_text, chunked, cutters)
}

/// What a parent's cut depends on: the text digest, the rules, and the cutter's
/// name, version and hash. Keyed by the text that was read, an entry holds for
/// any snapshot, transaction, head set or collection version that reads it.
#[derive(Clone, PartialEq, Eq, Hash)]
struct CutKey {
    text: String,
    max_chars: u32,
    overlap: u32,
    splitter_version: u32,
    cutter: String,
    cutter_version: u32,
    cutter_hash: Option<String>,
}

impl CutKey {
    fn new(text: &str, chunked: &ChunkedField) -> Self {
        Self {
            text: text_hash(text),
            max_chars: chunked.max_chars,
            overlap: chunked.overlap,
            splitter_version: chunked.splitter_version,
            cutter: chunked.cutter.clone(),
            cutter_version: chunked.cutter_version,
            cutter_hash: chunked.cutter_hash.clone(),
        }
    }
}

/// How often the cut cache answered and missed, since the node started.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChunkCutStats {
    pub hits: u64,
    pub misses: u64,
}

/// The cut hashes of parent texts, bounded by bytes (oldest out first) and
/// shared by the runners of one node.
pub(crate) struct ChunkCutCache {
    cuts: inputs::Cache<CutKey, Arc<RapidHashSet<String>>>,
    hits: AtomicU64,
    misses: AtomicU64,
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
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
        }
    }

    /// The hashes of the chunks a live parent's current text uses, from the
    /// cache when an earlier read cut the same text with the same settings.
    pub(crate) fn get_or_cut(
        &self,
        parent: &Document,
        chunked: &ChunkedField,
        cutters: &Cutters,
    ) -> Option<Arc<RapidHashSet<String>>> {
        if parent.is_deleted() {
            return None;
        }
        let text = parent
            .get(&chunked.field_name)
            .and_then(NormalValue::as_str)?;
        let key = CutKey::new(text, chunked);
        if let Some(hashes) = self.cuts.get(&key, 0) {
            self.hits.fetch_add(1, Ordering::Relaxed);
            return Some(hashes);
        }
        self.misses.fetch_add(1, Ordering::Relaxed);
        let hashes = Arc::new(text_hashes(text, chunked, cutters)?);
        let bytes = size_of::<CutKey>()
            .saturating_add(key.text.len())
            .saturating_add(key.cutter.len())
            .saturating_add(key.cutter_hash.as_ref().map_or(0, String::len))
            .saturating_add(hashes.iter().map(|hash| hash.len() + 32).sum::<usize>());
        self.cuts
            .insert(key, Arc::clone(&hashes), bytes, 0, self.cuts.generation());
        Some(hashes)
    }

    pub(crate) fn stats(&self) -> ChunkCutStats {
        ChunkCutStats {
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
        }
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
/// can't run the field's cutter.
pub(crate) fn text_hashes(
    text: &str,
    chunked: &ChunkedField,
    cutters: &Cutters,
) -> Option<RapidHashSet<String>> {
    let cutter = match chunk_cutter(chunked, cutters) {
        Ok(cutter) => cutter,
        Err(error) => {
            tracing::warn!(
                field = %chunked.field_name,
                cutter = %chunked.cutter,
                splitter_version = chunked.splitter_version,
                %error,
                "chunk cutter not supported on this node; this field's chunks are hidden"
            );
            return None;
        }
    };
    cut_hashes(text, &cutter)
}

/// The cutter `chunked` cuts its text with, if this node provides it.
pub(crate) fn chunk_cutter(chunked: &ChunkedField, cutters: &Cutters) -> chunk_split::Result<Cut> {
    let config = ChunkConfig::new(
        chunked.splitter_version,
        chunked.max_chars as usize,
        chunked.overlap as usize,
    )?;
    cutters.resolve(
        &chunked.cutter,
        chunked.cutter_version,
        config,
        chunked.cutter_hash.as_deref(),
    )
}

/// The hashes of the chunks `cutter` cuts `text` into, or `None` when the cut
/// failed so its empty answer is not cached.
pub(crate) fn cut_hashes(text: &str, cutter: &Cut) -> Option<RapidHashSet<String>> {
    match cutter.cut(text) {
        Ok(chunks) => Some(chunks.into_iter().map(|chunk| chunk.hash).collect()),
        Err(error) => {
            tracing::warn!(
                cutter = cutter.name(),
                version = cutter.version(),
                hash = cutter.hash(),
                %error,
                "chunk cut failed; this field's chunks are hidden until a cut succeeds"
            );
            None
        }
    }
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
