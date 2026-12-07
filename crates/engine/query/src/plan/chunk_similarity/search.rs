//! The routed search: the nearest chunks first, widened until they rank `k` parents.

use async_trait::async_trait;
use defra_core::thread_bounds::MaybeSendSync;
use document::{Document, NormalValue};
use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};
use tracing::debug;

use super::best::{best_per_parent, passed_kth, top_with_ties};
use super::listed::{drain, rest_of, Held, Rest};
use super::target::{ChunkTarget, Reads};
use super::widen::{Candidates, GaveUp, Taken, Widened, Widening};
use crate::error::Result;
use crate::fetcher::DocFetcher;
use crate::plan::chunk_parent::{chunk_parent_id, verified_hash};

/// Whether the query may return a parent: its filter and requested document IDs.
pub(crate) trait ParentCheck: MaybeSendSync {
    fn accepts(&self, parent: &Document) -> Result<bool>;
}

/// What a routed search found.
pub(crate) enum Searched {
    /// At least `k` parents, each scored by the best listed chunk the index returned for it.
    Ranked(Vec<(Document, f64)>),
    /// The search gave up before naming `k` parents, keeping what it learned.
    Exhausted {
        gave_up: GaveUp,
        /// The stored chunks the index did not return, when they are known.
        rest: Option<Rest>,
        known: RapidHashMap<String, Known>,
    },
}

/// An accepted parent the search read, with the copies of its hashes it scored.
pub(crate) struct Known {
    pub parent: Document,
    pub listed: RapidHashSet<String>,
    pub held: RapidHashMap<String, Held>,
}

impl Known {
    /// The best listed chunk the index returned for this parent.
    pub(crate) fn returned_best(&self) -> Option<f64> {
        self.held.values().map(|held| held.best).reduce(f64::max)
    }
}

/// A finished search, with what it cost.
pub(crate) struct Search {
    pub searched: Searched,
    pub searches: u64,
    pub reads: Reads,
}

/// One routed search over a chunk collection's vector index.
pub(crate) struct ChunkSearch<'a> {
    pub fetcher: &'a dyn DocFetcher,
    pub target: &'a ChunkTarget,
    pub index_id: u32,
    /// How many distinct parents the page needs.
    pub k: usize,
}

/// The chunk hashes an accepted parent's current text lists; `None` for a
/// parent that is gone, deleted or filtered out.
type Listed = Option<RapidHashSet<String>>;

impl ChunkSearch<'_> {
    /// Finds `k` parents, each scored by the chunks the index returned, as a single-vector field is.
    pub(crate) async fn run<C>(&self, check: &C) -> Result<Search>
    where
        C: ParentCheck,
    {
        let can_scope = self.target.source_index.is_some()
            && self.fetcher.supports_index_queries()
            && self.fetcher.supports_vector_search_excluding();
        let mut found = Found {
            search: self,
            check,
            decided: RapidHashMap::new(),
            parents: RapidHashMap::new(),
            hits: Vec::new(),
            best: Vec::new(),
            held: RapidHashMap::new(),
            reads: Reads::default(),
            seen: RapidHashSet::new(),
            excluded: RapidHashSet::new(),
            can_scope,
            dropped: Dropped::default(),
        };
        let Widened { searches, gave_up } = Widening {
            fetcher: self.fetcher,
            chunks: &self.target.chunks,
            index_id: self.index_id,
            vector: &self.target.vector,
            k: self.k,
        }
        .run(&mut found)
        .await?;
        let mut reads = std::mem::take(&mut found.reads);
        let searched = match gave_up {
            None => Searched::Ranked(found.ranked()),
            Some(gave_up) => {
                // An index can miss a chunk or hold no entry for it, so only the collection knows the rest.
                let mut rest = match gave_up {
                    GaveUp::Budget => None,
                    _ => rest_of(self.fetcher, self.target, &found.seen, &mut reads).await?,
                };
                let known = found.known();
                if let Some(rest) = &mut rest {
                    rest.refused = found.decided.into_keys().collect();
                }
                Searched::Exhausted {
                    gave_up,
                    rest,
                    known,
                }
            }
        };
        Ok(Search {
            searched,
            searches,
            reads,
        })
    }
}

/// Why chunks the index returned ranked nothing.
#[derive(Debug, Default)]
struct Dropped {
    unlisted: usize,
    refused: usize,
    unvectored: usize,
}

/// The parents the chunks returned so far name, and what they were scored from.
struct Found<'a, C> {
    search: &'a ChunkSearch<'a>,
    check: &'a C,
    decided: RapidHashMap<String, Listed>,
    parents: RapidHashMap<String, Document>,
    hits: Vec<(String, f64)>,
    /// Each parent the hits name, with its best hit.
    best: Vec<(String, f64)>,
    held: RapidHashMap<String, RapidHashMap<String, Held>>,
    reads: Reads,
    /// Every chunk the index returned.
    seen: RapidHashSet<u64>,
    /// Chunks later scoped searches skip.
    excluded: RapidHashSet<u64>,
    can_scope: bool,
    dropped: Dropped,
}

impl<C> Found<'_, C>
where
    C: ParentCheck,
{
    fn ranked(mut self) -> Vec<(Document, f64)> {
        top_with_ties(self.best, self.search.k)
            .into_iter()
            .filter_map(|(id, score)| Some((self.parents.remove(&id)?, score)))
            .collect()
    }

    fn known(&mut self) -> RapidHashMap<String, Known> {
        std::mem::take(&mut self.parents)
            .into_iter()
            .filter_map(|(id, parent)| {
                let listed = self.decided.remove(&id).flatten()?;
                let held = self.held.remove(&id).unwrap_or_default();
                Some((
                    id,
                    Known {
                        parent,
                        listed,
                        held,
                    },
                ))
            })
            .collect()
    }

    async fn read_chunks(&mut self, short_ids: &[u64]) -> Result<Vec<Document>> {
        let stream = self
            .search
            .fetcher
            .stream_by_doc_short_ids(&self.search.target.chunks, short_ids, false)
            .await?;
        let chunks = drain(stream, short_ids.len()).await?;
        for chunk in &chunks {
            self.reads.count(chunk);
        }
        Ok(chunks)
    }

    /// Reads, in one batch, each parent these chunks name for the first time.
    async fn decide_parents(&mut self, chunks: &[Document]) -> Result<()> {
        let mut new: Vec<String> = chunks
            .iter()
            .filter_map(chunk_parent_id)
            .filter(|parent| !self.decided.contains_key(*parent))
            .map(str::to_string)
            .collect();
        new.sort_unstable();
        new.dedup();
        if new.is_empty() {
            return Ok(());
        }
        for parent in self
            .search
            .fetcher
            .get_by_ids(&self.search.target.parent, &new)
            .await?
            .into_docs()
        {
            self.reads.count(&parent);
            let Some(id) = parent.id().map(ToString::to_string) else {
                continue;
            };
            let listed = match self.search.target.listed(&parent) {
                Some(listed) if self.check.accepts(&parent)? => Some(listed),
                _ => None,
            };
            if listed.is_some() {
                self.parents.insert(id.clone(), parent);
            }
            self.decided.insert(id, listed);
        }
        for parent in new {
            self.decided.entry(parent).or_insert(None);
        }
        Ok(())
    }

    /// Adds every chunk of the `found` parents to the excluded set, reading at
    /// most `remaining` index entries. `false` when the chunks cannot all be
    /// listed, so the search must stop scoping.
    async fn exclude_found(&mut self, found: &[String], remaining: usize) -> Result<bool> {
        let Some(index) = &self.search.target.source_index else {
            return Ok(false);
        };
        if remaining == 0 {
            return Ok(false);
        }
        let prefixes: Vec<_> = found
            .iter()
            .map(|parent| vec![NormalValue::String(parent.clone())])
            .collect();
        let Some(entries) = self
            .search
            .fetcher
            .index_prefix_entries(
                &self.search.target.chunks,
                index,
                &prefixes,
                Some(remaining as u64),
            )
            .await?
        else {
            return Ok(false);
        };
        self.reads.index_lookups += 1;
        // A lookup that filled its limit may have left chunks of these parents
        // unlisted: a scoped search would return them again.
        if entries.iter().map(Vec::len).sum::<usize>() >= remaining {
            return Ok(false);
        }
        self.excluded.extend(
            entries
                .into_iter()
                .flatten()
                .map(|entry| entry.doc_short_id),
        );
        Ok(true)
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl<C> Candidates for Found<'_, C>
where
    C: ParentCheck,
{
    async fn take(&mut self, fresh: &[u64]) -> Result<Taken> {
        let target = self.search.target;
        self.seen.extend(fresh);
        let chunks = self.read_chunks(fresh).await?;
        let batch_start = self.hits.len();
        let mut new_parents = Vec::new();
        self.decide_parents(&chunks).await?;
        for chunk in &chunks {
            let accepted = match (chunk_parent_id(chunk), verified_hash(chunk)) {
                (Some(parent), Some(hash)) => self
                    .decided
                    .get(parent)
                    .and_then(Option::as_ref)
                    .is_some_and(|listed| listed.contains(hash))
                    .then_some((parent, hash)),
                _ => None,
            };
            let Some((parent, hash)) = accepted else {
                self.dropped.unlisted += 1;
                continue;
            };
            if !target.readable(chunk).await? {
                self.dropped.refused += 1;
                continue;
            }
            let Some(score) = target.score(chunk)? else {
                self.dropped.unvectored += 1;
                continue;
            };
            self.hits.push((parent.to_string(), score));
            let copies = self.held.entry(parent.to_string()).or_default();
            if copies.is_empty() {
                new_parents.push(parent.to_string());
            }
            copies
                .entry(hash.to_string())
                .and_modify(|held| held.add(score))
                .or_insert_with(|| Held::new(score));
        }
        self.best = best_per_parent(self.hits.iter().cloned());
        let passed_cut = passed_kth(&self.best, &self.hits[batch_start..], self.search.k);
        debug!(chunks = %target.chunks, dropped = ?self.dropped, "chunks that ranked nothing");
        Ok(Taken {
            results: self.best.len(),
            new_parents,
            passed_cut,
        })
    }

    fn excluded(&self) -> Option<&RapidHashSet<u64>> {
        (!self.excluded.is_empty()).then_some(&self.excluded)
    }

    async fn scope(
        &mut self,
        seen: &RapidHashSet<u64>,
        fresh: &[u64],
        new_parents: &[String],
        was_scoped: bool,
        remaining: usize,
    ) -> Result<bool> {
        if !self.can_scope {
            return Ok(false);
        }
        if !new_parents.is_empty() && !self.exclude_found(new_parents, remaining).await? {
            self.can_scope = false;
            self.excluded.clear();
            return Ok(false);
        }
        if self.excluded.is_empty() {
            return Ok(false);
        }
        if was_scoped {
            self.excluded.extend(fresh.iter().copied());
        } else {
            self.excluded.extend(seen.iter().copied());
        }
        Ok(true)
    }
}

#[cfg(test)]
#[path = "search_tests.rs"]
mod tests;
