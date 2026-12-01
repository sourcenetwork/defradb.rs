//! The routed search: the nearest chunks first, widened until they rank `k` parents.

use document::{Document, NormalValue};
use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};
use tracing::debug;

use super::best::{best_per_parent, passed_kth, top_with_ties};
use super::listed::{best_scores, drain, page_full, Held, Wanted};
use super::target::{ChunkTarget, Reads};
use crate::error::Result;
use crate::fetcher::{DocFetcher, VectorSearchOptions};
use crate::plan::chunk_parent::{chunk_parent_id, verified_hash};
use crate::plan::scan::MAX_VECTOR_CANDIDATES;

/// The chunks the search may read for each parent the page needs. Edits and
/// long texts put many near chunks on one parent.
const CHUNKS_PER_PARENT: usize = MAX_VECTOR_CANDIDATES;

/// Whether the query may return a parent: its filter and requested document IDs.
pub(crate) trait ParentCheck {
    fn accepts(&self, parent: &Document) -> Result<bool>;
}

/// What a routed search found.
pub(crate) enum Searched {
    /// At least `k` parents, each with its exact best listed chunk's score.
    Ranked(Vec<(Document, f64)>),
    /// The search gave up before naming `k` parents, keeping what it learned.
    Exhausted {
        gave_up: GaveUp,
        known: RapidHashMap<String, Known>,
    },
}

/// An accepted parent the search read, with the copies of its hashes it scored.
pub(crate) struct Known {
    pub parent: Document,
    pub listed: RapidHashSet<String>,
    pub held: RapidHashMap<String, Held>,
}

/// Why a routed search gave up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GaveUp {
    /// Widening would pass the candidate budget.
    Budget,
    /// The index returned nothing it had not returned already.
    NothingNew,
    /// The index returned fewer chunks than asked for.
    RanOut,
}

impl GaveUp {
    /// The name explain reports.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Budget => "budget",
            Self::NothingNew => "nothingNew",
            Self::RanOut => "ranOut",
        }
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
    /// Finds `k` parents through the index; an approximate index may miss one, never mis-score it.
    pub(crate) async fn run<C>(&self, check: &C) -> Result<Search>
    where
        C: ParentCheck,
    {
        let mut width = self.k.max(1);
        let budget = self.k.max(1).saturating_mul(CHUNKS_PER_PARENT);
        let mut searches = 0;
        let mut reads = Reads::default();
        let mut unlisted = 0usize;
        let mut unvectored = 0usize;
        let mut refused = 0usize;
        let mut seen: RapidHashSet<u64> = RapidHashSet::new();
        let mut decided: RapidHashMap<String, Listed> = RapidHashMap::new();
        let mut parents: RapidHashMap<String, Document> = RapidHashMap::new();
        let mut hits: Vec<(String, f64)> = Vec::new();
        let mut held: RapidHashMap<String, RapidHashMap<String, Held>> = RapidHashMap::new();
        let mut excluded = RapidHashSet::new();
        let mut can_scope = self.target.source_index.is_some()
            && self.fetcher.supports_index_queries()
            && self.fetcher.supports_vector_search_excluding();
        let gave_up = loop {
            if width == 0 || width > budget {
                break GaveUp::Budget;
            }
            let was_scoped = !excluded.is_empty();
            let ids = if was_scoped {
                self.fetcher
                    .vector_search_with_options(
                        &self.target.chunks,
                        self.index_id,
                        &self.target.vector,
                        width,
                        VectorSearchOptions {
                            effort: None,
                            excluded: Some(&excluded),
                        },
                    )
                    .await?
                    .short_ids
            } else {
                self.fetcher
                    .vector_search(
                        &self.target.chunks,
                        self.index_id,
                        &self.target.vector,
                        width,
                        None,
                    )
                    .await?
                    .short_ids
            };
            searches += 1;
            let ran_out = ids.len() < width;
            let fresh: Vec<u64> = ids.into_iter().filter(|id| seen.insert(*id)).collect();
            if fresh.is_empty() {
                let best = best_per_parent(hits.iter().cloned());
                // A scoped search that finds nothing new has seen every chunk
                // that could tie with the page's last parent.
                if was_scoped && best.len() >= self.k {
                    let ranked = self.rank(best, &decided, &mut parents, &held, &mut reads);
                    return Ok(Search {
                        searched: Searched::Ranked(ranked.await?),
                        searches,
                        reads,
                    });
                }
                break GaveUp::NothingNew;
            }
            let batch_start = hits.len();
            let chunks = self.read_chunks(&fresh, &mut reads).await?;
            self.decide_parents(&chunks, check, &mut decided, &mut parents, &mut reads)
                .await?;
            let mut found = Vec::new();
            for chunk in &chunks {
                let accepted = match (chunk_parent_id(chunk), verified_hash(chunk)) {
                    (Some(parent), Some(hash)) => decided
                        .get(parent)
                        .and_then(Option::as_ref)
                        .is_some_and(|listed| listed.contains(hash))
                        .then_some((parent, hash)),
                    _ => None,
                };
                let Some((parent, hash)) = accepted else {
                    unlisted += 1;
                    continue;
                };
                if !self.target.readable(chunk).await? {
                    refused += 1;
                    continue;
                }
                let Some(score) = self.target.score(chunk)? else {
                    unvectored += 1;
                    continue;
                };
                hits.push((parent.to_string(), score));
                let copies = held.entry(parent.to_string()).or_default();
                if copies.is_empty() {
                    found.push(parent);
                }
                copies
                    .entry(hash.to_string())
                    .and_modify(|held| held.add(score))
                    .or_insert_with(|| Held::new(score));
            }
            let best = best_per_parent(hits.iter().cloned());
            debug!(
                chunks = %self.target.chunks,
                width,
                fresh = fresh.len(),
                unlisted,
                unvectored,
                refused,
                parents = best.len(),
                "chunk vector index candidates"
            );
            // A scoped search asks only for the parents it still needs, so it
            // stops once its own batch shows a chunk below the page's last
            // parent: until then an unread chunk may tie with that parent.
            if best.len() >= self.k
                && (!was_scoped || ran_out || passed_kth(&best, &hits[batch_start..], self.k))
            {
                let ranked = self.rank(best, &decided, &mut parents, &held, &mut reads);
                return Ok(Search {
                    searched: Searched::Ranked(ranked.await?),
                    searches,
                    reads,
                });
            }
            if ran_out {
                break GaveUp::RanOut;
            }
            if can_scope && !found.is_empty() {
                can_scope = self
                    .exclude_found(
                        &found,
                        &mut excluded,
                        &mut reads,
                        budget.saturating_sub(seen.len()),
                    )
                    .await?;
                if !can_scope {
                    excluded.clear();
                }
            }
            if can_scope && !excluded.is_empty() {
                if was_scoped {
                    excluded.extend(fresh);
                } else {
                    excluded.extend(seen.iter().copied());
                }
                width = if found.is_empty() {
                    width.saturating_mul(2)
                } else {
                    self.k.saturating_sub(best.len()) + 1
                }
                .min(budget.saturating_sub(seen.len()));
            } else {
                width = width.saturating_mul(2).max(seen.len().saturating_add(1));
            }
        };
        debug!(
            chunks = %self.target.chunks,
            ?gave_up,
            searches,
            unlisted,
            unvectored,
            refused,
            "chunk vector index could not fill the page, scoring every parent"
        );
        let known = parents
            .into_iter()
            .filter_map(|(id, parent)| {
                let listed = decided.remove(&id).flatten()?;
                let held = held.remove(&id).unwrap_or_default();
                Some((
                    id,
                    Known {
                        parent,
                        listed,
                        held,
                    },
                ))
            })
            .collect();
        Ok(Search {
            searched: Searched::Exhausted { gave_up, known },
            searches,
            reads,
        })
    }

    async fn exclude_found(
        &self,
        found: &[&str],
        excluded: &mut RapidHashSet<u64>,
        reads: &mut Reads,
        remaining: usize,
    ) -> Result<bool> {
        let Some(index) = &self.target.source_index else {
            return Ok(false);
        };
        if remaining == 0 {
            return Ok(false);
        }
        let prefixes: Vec<_> = found
            .iter()
            .map(|parent| vec![NormalValue::String((*parent).to_owned())])
            .collect();
        let Some(entries) = self
            .fetcher
            .index_prefix_entries(
                &self.target.chunks,
                index,
                &prefixes,
                Some(remaining as u64),
            )
            .await?
        else {
            return Ok(false);
        };
        reads.index_lookups += 1;
        excluded.extend(
            entries
                .into_iter()
                .flatten()
                .map(|entry| entry.doc_short_id),
        );
        Ok(true)
    }

    /// The parents that can make the page, with their exact scores.
    async fn rank(
        &self,
        best: Vec<(String, f64)>,
        decided: &RapidHashMap<String, Listed>,
        parents: &mut RapidHashMap<String, Document>,
        held: &RapidHashMap<String, RapidHashMap<String, Held>>,
        reads: &mut Reads,
    ) -> Result<Vec<(Document, f64)>> {
        let top = top_with_ties(best, self.k);
        self.rescore(top, decided, parents, held, reads).await
    }

    /// The exact scores of the parents that can make the page, read a page of parents at a time.
    async fn rescore(
        &self,
        top: Vec<(String, f64)>,
        decided: &RapidHashMap<String, Listed>,
        parents: &mut RapidHashMap<String, Document>,
        held: &RapidHashMap<String, RapidHashMap<String, Held>>,
        reads: &mut Reads,
    ) -> Result<Vec<(Document, f64)>> {
        let none = RapidHashMap::new();
        let mut kept = Vec::with_capacity(top.len());
        let mut wanted = Vec::with_capacity(top.len());
        for (id, found) in &top {
            let Some(Some(listed)) = decided.get(id) else {
                continue;
            };
            kept.push((id, *found));
            // The index may have missed a better chunk of this parent.
            wanted.push(Wanted {
                parent_id: id,
                listed,
                held: held.get(id).unwrap_or(&none),
            });
        }
        let mut exact = Vec::with_capacity(wanted.len());
        for page in pages(&wanted) {
            exact.extend(best_scores(self.fetcher, self.target, page, reads).await?);
        }
        Ok(kept
            .into_iter()
            .zip(exact)
            .filter_map(|((id, found), exact)| Some((parents.remove(id)?, exact.unwrap_or(found))))
            .collect())
    }

    async fn read_chunks(&self, short_ids: &[u64], reads: &mut Reads) -> Result<Vec<Document>> {
        let stream = self
            .fetcher
            .stream_by_doc_short_ids(&self.target.chunks, short_ids, false)
            .await?;
        let chunks = drain(stream, short_ids.len()).await?;
        for chunk in &chunks {
            reads.count(chunk);
        }
        Ok(chunks)
    }

    /// Reads, in one batch, each parent these chunks name for the first time.
    async fn decide_parents<C>(
        &self,
        chunks: &[Document],
        check: &C,
        decided: &mut RapidHashMap<String, Listed>,
        parents: &mut RapidHashMap<String, Document>,
        reads: &mut Reads,
    ) -> Result<()>
    where
        C: ParentCheck,
    {
        let mut new: Vec<String> = chunks
            .iter()
            .filter_map(chunk_parent_id)
            .filter(|parent| !decided.contains_key(*parent))
            .map(str::to_string)
            .collect();
        new.sort_unstable();
        new.dedup();
        if new.is_empty() {
            return Ok(());
        }
        for parent in self
            .fetcher
            .get_by_ids(&self.target.parent, &new)
            .await?
            .into_docs()
        {
            reads.count(&parent);
            let Some(id) = parent.id().map(ToString::to_string) else {
                continue;
            };
            let listed = match self.target.listed(&parent) {
                Some(listed) if check.accepts(&parent)? => Some(listed),
                _ => None,
            };
            if listed.is_some() {
                parents.insert(id.clone(), parent);
            }
            decided.insert(id, listed);
        }
        for parent in new {
            decided.entry(parent).or_insert(None);
        }
        Ok(())
    }
}

/// Splits the parents into runs that `page_full` allows, in order.
fn pages<'a, 'w>(wanted: &'a [Wanted<'w>]) -> impl Iterator<Item = &'a [Wanted<'w>]> {
    let mut rest = wanted;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let mut chunks = 0;
        let mut len = 0;
        while len < rest.len() && !page_full(len, chunks) {
            chunks += rest[len].listed.len();
            len += 1;
        }
        let (page, tail) = rest.split_at(len);
        rest = tail;
        Some(page)
    })
}

#[cfg(test)]
#[path = "search_tests.rs"]
mod tests;
