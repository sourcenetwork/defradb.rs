//! The widening search of a chunk vector index: the nearest chunks first, and
//! twice as many until they give enough results.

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

/// What a search makes of the chunks the index returns.
pub(crate) struct Taken {
    /// How many results all the chunks taken so far give.
    pub results: usize,
    /// Parents the newest chunks put on the page for the first time.
    pub new_parents: Vec<String>,
    /// Whether the newest chunks include one below the page's current cut.
    pub passed_cut: bool,
}

impl Taken {
    pub(crate) fn filled(results: usize) -> Self {
        Self {
            results,
            new_parents: Vec::new(),
            passed_cut: false,
        }
    }
}

/// What a search makes of the chunks the index returns.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub(crate) trait Candidates: MaybeSend {
    /// Takes the chunks no earlier search returned, nearest first.
    async fn take(&mut self, fresh: &[u64]) -> Result<Taken>;

    /// The chunks later searches skip, when this candidate search scopes.
    fn excluded(&self) -> Option<&RapidHashSet<u64>> {
        None
    }

    /// Updates the chunks later searches skip. Answers whether scoping is active.
    async fn scope(
        &mut self,
        _seen: &RapidHashSet<u64>,
        _fresh: &[u64],
        _new_parents: &[String],
        _was_scoped: bool,
        _remaining: usize,
    ) -> Result<bool> {
        Ok(false)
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
}

impl Widening<'_> {
    pub(crate) async fn run<C>(&self, candidates: &mut C) -> Result<Widened>
    where
        C: Candidates,
    {
        let mut width = self.k.max(1);
        let budget = width.saturating_mul(CANDIDATES_PER_RESULT);
        let mut searches = 0;
        let mut seen: RapidHashSet<u64> = RapidHashSet::new();
        let mut results = 0;
        let gave_up = loop {
            if width == 0 || width > budget {
                break Some(GaveUp::Budget);
            }
            let was_scoped = candidates.excluded().is_some();
            let ids = if was_scoped {
                self.fetcher
                    .vector_search_with_options(
                        self.chunks,
                        self.index_id,
                        self.vector,
                        width,
                        VectorSearchOptions {
                            effort: None,
                            excluded: candidates.excluded(),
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
                "chunk vector index candidates"
            );
            if results >= self.k && (!was_scoped || ran_out || taken.passed_cut) {
                break None;
            }
            if ran_out {
                break Some(GaveUp::RanOut);
            }
            let remaining = budget.saturating_sub(seen.len());
            let scoped = candidates
                .scope(&seen, &fresh, &taken.new_parents, was_scoped, remaining)
                .await?;
            width = if scoped {
                if taken.new_parents.is_empty() {
                    width.saturating_mul(2)
                } else {
                    self.k.saturating_sub(results) + 1
                }
                .min(remaining)
            } else {
                width.saturating_mul(2).max(seen.len().saturating_add(1))
            };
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
