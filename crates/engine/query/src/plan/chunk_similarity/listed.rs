//! The exact score: the best of the chunks a parent's current text lists,
//! for a page of parents at a time.

use document::{Document, NormalValue};
use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};

use super::target::{ChunkTarget, Reads};
use crate::doc_stream::DocStream;
use crate::error::{QueryError, Result};
use crate::fetcher::{DocFetcher, IndexEntryValues};
use crate::plan::chunk_parent::{chunk_parent_id, verified_hash};

/// The most parents one page scores.
const PAGE_PARENTS: usize = 128;
/// The listed chunks past which a page takes no more parents.
const PAGE_CHUNKS: usize = 4096;

/// Whether a page of `parents` parents that list `chunks` chunks is full.
pub(crate) fn page_full(parents: usize, chunks: usize) -> bool {
    parents >= PAGE_PARENTS || chunks >= PAGE_CHUNKS
}

/// The most chunks a [`Rest`] holds.
pub(crate) const REST_CHUNKS: usize = PAGE_CHUNKS;

/// The stored chunks a search was not given.
#[derive(Debug, Default)]
pub(crate) struct Rest {
    /// The hash and short ID of each, by parent.
    pub chunks: RapidHashMap<String, Vec<(String, u64)>>,
    /// Parents the search could not use, so the chunks it was given for them were not scored.
    pub refused: RapidHashSet<String>,
}

impl Rest {
    /// The chunks that complete what the search scored for `parent`, when they can.
    pub(crate) fn of(&self, parent: &str) -> Option<&[(String, u64)]> {
        let chunks = self.chunks.get(parent).map_or(&[][..], Vec::as_slice);
        (!self.refused.contains(parent)).then_some(chunks)
    }
}

/// The stored chunks outside `returned`, or `None` when they are too many or can't be listed.
pub(crate) async fn rest_of(
    fetcher: &dyn DocFetcher,
    target: &ChunkTarget,
    returned: &RapidHashSet<u64>,
    reads: &mut Reads,
) -> Result<Option<Rest>> {
    let Some(index) = entry_index(fetcher, target) else {
        return Ok(None);
    };
    let Some(entries) = fetcher
        .index_entries_outside(&target.chunks, index, returned, REST_CHUNKS + 1)
        .await?
    else {
        return Ok(None);
    };
    reads.index_lookups += 1;
    // A list that was cut short would leave a chunk unscored.
    if entries.len() > REST_CHUNKS {
        return Ok(None);
    }
    let mut rest = Rest::default();
    for entry in &entries {
        if let (Some(parent), Some(hash)) =
            (entry_text(&entry.values, 0), entry_hash(&entry.values))
        {
            rest.chunks
                .entry(parent.to_string())
                .or_default()
                .push((hash.to_string(), entry.doc_short_id));
        }
    }
    Ok(Some(rest))
}

/// The `[_sourceID, hash, sourceCID]` index, when its entries can be read.
fn entry_index<'a>(fetcher: &dyn DocFetcher, target: &'a ChunkTarget) -> Option<&'a String> {
    target
        .source_index
        .as_ref()
        .filter(|_| fetcher.supports_index_queries())
}

/// The copies of one listed hash a search already scored.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Held {
    pub best: f64,
    pub copies: usize,
}

impl Held {
    pub(crate) fn new(score: f64) -> Self {
        Self {
            best: score,
            copies: 1,
        }
    }

    pub(crate) fn add(&mut self, score: f64) {
        self.best = self.best.max(score);
        self.copies += 1;
    }
}

/// One parent of a page: the hashes its text lists and the copies already scored.
pub(crate) struct Wanted<'a> {
    pub parent_id: &'a str,
    pub listed: &'a RapidHashSet<String>,
    pub held: &'a RapidHashMap<String, Held>,
    /// The parent's stored chunks `held` does not cover, when they are known.
    pub rest: Option<&'a [(String, u64)]>,
}

impl Wanted<'_> {
    fn held_best(&self) -> Option<f64> {
        self.held
            .iter()
            .filter(|(hash, _)| self.listed.contains(*hash))
            .map(|(_, held)| held.best)
            .reduce(f64::max)
    }
}

/// Each wanted parent's best score among its chunks with a listed hash, or
/// `None` when none has a vector. The page costs one index read and one chunk read.
pub(crate) async fn best_scores(
    fetcher: &dyn DocFetcher,
    target: &ChunkTarget,
    wanted: &[Wanted<'_>],
    reads: &mut Reads,
) -> Result<Vec<Option<f64>>> {
    let mut best: Vec<Option<f64>> = wanted.iter().map(Wanted::held_best).collect();
    let mut slots: RapidHashMap<&str, Vec<usize>> = RapidHashMap::new();
    for (slot, parent) in wanted.iter().enumerate() {
        if !parent.listed.is_empty() {
            slots.entry(parent.parent_id).or_default().push(slot);
        }
    }
    if slots.is_empty() {
        return Ok(best);
    }
    for chunk in page_chunks(fetcher, target, wanted, reads).await? {
        // A forged chunk, or one a peer has yet to delete, can be stored; only the current list counts.
        let (Some(parent), Some(hash)) = (chunk_parent_id(&chunk), verified_hash(&chunk)) else {
            continue;
        };
        let Some(slots) = slots.get(parent) else {
            continue;
        };
        if !slots.iter().any(|&slot| wanted[slot].listed.contains(hash)) {
            continue;
        }
        if !target.readable(&chunk).await? {
            continue;
        }
        let Some(score) = target.score(&chunk)? else {
            continue;
        };
        for &slot in slots {
            if wanted[slot].listed.contains(hash) {
                best[slot] = Some(best[slot].map_or(score, |best| best.max(score)));
            }
        }
    }
    Ok(best)
}

/// The stored chunks of the page's listed hashes, less the hashes a parent
/// holds every copy of.
async fn page_chunks(
    fetcher: &dyn DocFetcher,
    target: &ChunkTarget,
    wanted: &[Wanted<'_>],
    reads: &mut Reads,
) -> Result<Vec<Document>> {
    let mut ids: Vec<u64> = wanted
        .iter()
        .flat_map(|parent| {
            parent
                .rest
                .unwrap_or_default()
                .iter()
                .map(move |rest| (parent, rest))
        })
        .filter(|(parent, (hash, _))| parent.listed.contains(hash))
        .map(|(_, (_, id))| *id)
        .collect();
    let unknown: Vec<&Wanted<'_>> = wanted
        .iter()
        .filter(|parent| parent.rest.is_none())
        .collect();
    if unknown.is_empty() {
        return read_counted(fetcher, &target.chunks, &ids, reads).await;
    }
    if let Some(index) = entry_index(fetcher, target) {
        let mut parents: Vec<&str> = unknown.iter().map(|parent| parent.parent_id).collect();
        parents.sort_unstable();
        parents.dedup();
        // One prefix per parent: its entries are nearly all listed, so a seek
        // per listed hash would only cost more.
        let prefixes: Vec<Vec<NormalValue>> = parents
            .iter()
            .map(|parent| vec![NormalValue::String(parent.to_string())])
            .collect();
        if let Some(found) = fetcher
            .index_prefix_entries(&target.chunks, index, &prefixes, None)
            .await?
        {
            reads.index_lookups += 1;
            if found.len() != prefixes.len() {
                return Err(QueryError::internal(format!(
                    "{} answered {} of {} index prefixes",
                    target.chunks,
                    found.len(),
                    prefixes.len()
                )));
            }
            let entries: RapidHashMap<&str, &[IndexEntryValues]> = parents
                .iter()
                .copied()
                .zip(found.iter().map(Vec::as_slice))
                .collect();
            let mut seen = RapidHashSet::new();
            for parent in unknown {
                let Some(stored) = entries.get(parent.parent_id) else {
                    continue;
                };
                let mut by_hash: RapidHashMap<&str, Vec<u64>> = RapidHashMap::new();
                for entry in stored.iter() {
                    if let Some(hash) =
                        entry_hash(&entry.values).filter(|hash| parent.listed.contains(*hash))
                    {
                        by_hash.entry(hash).or_default().push(entry.doc_short_id);
                    }
                }
                for (hash, stored) in by_hash {
                    if !all_held(parent.held, hash, stored.len()) {
                        ids.extend(stored.into_iter().filter(|id| seen.insert(*id)));
                    }
                }
            }
            return read_counted(fetcher, &target.chunks, &ids, reads).await;
        }
    }
    // Without index entries one read of the chunk collection serves the whole page.
    let chunks = fetcher.get_all(&target.chunks).await?;
    chunks.iter().for_each(|chunk| reads.count(chunk));
    Ok(chunks)
}

/// The hash an entry of the `[_sourceID, hash, sourceCID]` index holds.
fn entry_hash(values: &[NormalValue]) -> Option<&str> {
    entry_text(values, 1)
}

/// The text an entry holds at `position`.
fn entry_text(values: &[NormalValue], position: usize) -> Option<&str> {
    // An index key does not record that the value was a string.
    match values.get(position)? {
        NormalValue::String(text) => Some(text),
        NormalValue::Bytes(text) => std::str::from_utf8(text).ok(),
        _ => None,
    }
}

/// Whether a search already scored every stored copy of `hash`.
fn all_held(held: &RapidHashMap<String, Held>, hash: &str, stored: usize) -> bool {
    held.get(hash).is_some_and(|held| held.copies >= stored)
}

async fn read_counted(
    fetcher: &dyn DocFetcher,
    collection: &str,
    ids: &[u64],
    reads: &mut Reads,
) -> Result<Vec<Document>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let stream = fetcher
        .stream_by_doc_short_ids(collection, ids, false)
        .await?;
    let chunks = drain(stream, ids.len()).await?;
    chunks.iter().for_each(|chunk| reads.count(chunk));
    Ok(chunks)
}

/// Every document `stream` yields, closing it even when a read fails.
pub(super) async fn drain(
    mut stream: Box<dyn DocStream>,
    capacity: usize,
) -> Result<Vec<Document>> {
    let mut docs = Vec::with_capacity(capacity);
    let read = loop {
        match stream.next().await {
            Ok(Some((doc, _))) => docs.push(doc),
            Ok(None) => break Ok(()),
            Err(error) => break Err(error),
        }
    };
    let closed = stream.close().await;
    read?;
    closed?;
    Ok(docs)
}

#[cfg(test)]
#[path = "listed_tests.rs"]
mod tests;
