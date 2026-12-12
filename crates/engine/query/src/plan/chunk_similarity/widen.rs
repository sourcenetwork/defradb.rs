//! The widening search of a chunk vector index: the nearest chunks first, and
//! twice as many until they give enough results.

use async_trait::async_trait;
use defra_core::thread_bounds::MaybeSend;
use rapidhash::{HashSetExt, RapidHashSet};
use tracing::debug;

use crate::error::Result;
use crate::fetcher::DocFetcher;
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
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub(crate) trait Candidates: MaybeSend {
    /// Takes the chunks no earlier search returned, nearest first. Answers how
    /// many results all the chunks taken so far give.
    async fn take(&mut self, fresh: &[u64]) -> Result<usize>;
}

/// A finished search: how often it asked the index, and why it gave up if it did.
pub(crate) struct Widened {
    pub searches: u64,
    pub gave_up: Option<GaveUp>,
    pub left_out_pending: bool,
}

pub(crate) struct Widening<'a> {
    pub fetcher: &'a dyn DocFetcher,
    pub chunks: &'a str,
    pub index_id: u32,
    pub vector: &'a [f64],
    /// How many results the page needs.
    pub k: usize,
    /// Whether the index search reads the pending maintenance writes.
    pub include_pending: bool,
}

impl Widening<'_> {
    pub(crate) async fn run<C>(&self, candidates: &mut C) -> Result<Widened>
    where
        C: Candidates,
    {
        let mut width = self.k.max(1);
        let budget = width.saturating_mul(CANDIDATES_PER_RESULT);
        let mut searches = 0;
        let mut left_out_pending = false;
        let mut seen: RapidHashSet<u64> = RapidHashSet::new();
        let gave_up = loop {
            if width > budget {
                break Some(GaveUp::Budget);
            }
            let answer = self
                .fetcher
                .vector_search(
                    self.chunks,
                    self.index_id,
                    self.vector,
                    width,
                    None,
                    self.include_pending,
                )
                .await?;
            left_out_pending |= answer.left_out_pending;
            let ids = answer.short_ids;
            searches += 1;
            let ran_out = ids.len() < width;
            let fresh: Vec<u64> = ids.into_iter().filter(|id| seen.insert(*id)).collect();
            if fresh.is_empty() {
                break Some(GaveUp::NothingNew);
            }
            let results = candidates.take(&fresh).await?;
            debug!(
                chunks = %self.chunks,
                width,
                fresh = fresh.len(),
                results,
                "chunk vector index candidates"
            );
            if results >= self.k {
                break None;
            }
            if ran_out {
                break Some(GaveUp::RanOut);
            }
            width = width.saturating_mul(2);
        };
        if let Some(gave_up) = gave_up {
            debug!(
                chunks = %self.chunks,
                ?gave_up,
                searches,
                "chunk vector index could not fill the page"
            );
        }
        Ok(Widened {
            searches,
            gave_up,
            left_out_pending,
        })
    }
}
