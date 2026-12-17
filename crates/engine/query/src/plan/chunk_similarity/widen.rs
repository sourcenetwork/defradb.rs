//! The widening search of a chunk vector index: the nearest chunks first, and
//! twice as many until they give enough results, or, when the chunks of the
//! results already found can be skipped, one more than the results still
//! needed.

use async_trait::async_trait;
use defra_core::thread_bounds::MaybeSend;
use rapidhash::{HashSetExt, RapidHashSet};
use tracing::debug;

use crate::error::Result;
use crate::fetcher::{DocFetcher, VectorSearchOptions};
use crate::plan::scan::MAX_VECTOR_CANDIDATES;

/// The chunks a search may ask for, for each result it needs. Refused chunks,
/// edits and long texts put many near chunks behind one result.
const CANDIDATES_PER_RESULT: usize = MAX_VECTOR_CANDIDATES;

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

/// What one batch of candidates gave the search.
pub(crate) struct Taken {
    /// How many results all the chunks taken so far give.
    pub results: usize,
    /// Whether this batch holds a hit that scores below the page's last
    /// result. A search returns chunks nearest first, so once it reads one it
    /// has read every chunk that could tie with that result.
    pub settled: bool,
}

/// What a search makes of the chunks the index returns.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub(crate) trait Candidates: MaybeSend {
    /// Takes the chunks no earlier search returned, nearest first. Answers how
    /// many results all the chunks taken so far give.
    async fn take(&mut self, fresh: &[u64]) -> Result<Taken>;

    /// The chunks of the results this batch put on the page, for later
    /// searches to skip, reading at most `remaining` index entries. `None` when
    /// they can't all be listed, which ends the skipping.
    async fn skip(&mut self, remaining: usize) -> Result<Option<RapidHashSet<u64>>> {
        let _ = remaining;
        Ok(None)
    }
}

/// A finished search: how often it asked the index, and why it gave up if it did.
pub(crate) struct Widened {
    pub searches: u64,
    pub gave_up: Option<GaveUp>,
}

pub(crate) struct Widening<'a> {
    pub fetcher: &'a dyn DocFetcher,
    pub chunks: &'a str,
    pub index_id: u32,
    pub vector: &'a [f64],
    /// How many results the page needs.
    pub k: usize,
    /// The index led by each result's chunks, when a search may skip them.
    pub source_index: Option<&'a str>,
}

impl Widening<'_> {
    pub(crate) async fn run<C>(&self, candidates: &mut C) -> Result<Widened>
    where
        C: Candidates,
    {
        let mut width = self.k.max(1);
        let budget = width.saturating_mul(CANDIDATES_PER_RESULT);
        let mut searches = 0;
        let mut results = 0;
        let mut seen: RapidHashSet<u64> = RapidHashSet::new();
        let mut excluded: RapidHashSet<u64> = RapidHashSet::new();
        // Only a search that can list a result's chunks, and ask the index to
        // skip them, can narrow its later searches to the results it still needs.
        let mut skipping = self.source_index.is_some()
            && self.fetcher.supports_index_queries()
            && self.fetcher.supports_vector_search_excluding();
        let gave_up = loop {
            if width == 0 || width > budget {
                break Some(GaveUp::Budget);
            }
            let was_scoped = !excluded.is_empty();
            let ids = if was_scoped {
                self.fetcher
                    .vector_search_with_options(
                        self.chunks,
                        self.index_id,
                        self.vector,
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
                    .vector_search(self.chunks, self.index_id, self.vector, width, None)
                    .await?
                    .short_ids
            };
            searches += 1;
            let ran_out = ids.len() < width;
            let fresh: Vec<u64> = ids.into_iter().filter(|id| seen.insert(*id)).collect();
            if fresh.is_empty() {
                // A scoped search that finds nothing new has seen every chunk
                // that could tie with the page's last result.
                if was_scoped && results >= self.k {
                    break None;
                }
                break Some(GaveUp::NothingNew);
            }
            let taken = candidates.take(&fresh).await?;
            results = taken.results;
            debug!(
                chunks = %self.chunks,
                width,
                fresh = fresh.len(),
                results,
                scoped = was_scoped,
                "chunk vector index candidates"
            );
            // A scoped search asks only for the results it still needs, so it
            // stops once its own batch settles the ties of the page's last
            // result: until then an unread chunk may tie with that result.
            if results >= self.k && (!was_scoped || ran_out || taken.settled) {
                break None;
            }
            if ran_out {
                break Some(GaveUp::RanOut);
            }
            let mut placed = false;
            if skipping {
                match candidates.skip(budget.saturating_sub(seen.len())).await? {
                    Some(chunks) => {
                        placed = !chunks.is_empty();
                        excluded.extend(chunks);
                    }
                    None => {
                        // A lookup cut short lists only some of a result's
                        // chunks: skipping from it would return the rest.
                        skipping = false;
                        excluded.clear();
                    }
                }
            }
            if excluded.is_empty() {
                width = width.saturating_mul(2).max(seen.len().saturating_add(1));
            } else {
                if was_scoped {
                    excluded.extend(fresh);
                } else {
                    excluded.extend(seen.iter().copied());
                }
                width = if placed {
                    self.k.saturating_sub(results) + 1
                } else {
                    width.saturating_mul(2)
                }
                .min(budget.saturating_sub(seen.len()));
            }
        };
        if let Some(gave_up) = gave_up {
            debug!(
                chunks = %self.chunks,
                ?gave_up,
                searches,
                "chunk vector index could not fill the page"
            );
        }
        Ok(Widened { searches, gave_up })
    }
}
