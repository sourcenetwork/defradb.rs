//! Reading a full-text search's matches best first, then the documents that
//! match nothing.

use rapidhash::{HashSetExt, RapidHashSet};

use crate::error::{QueryError, Result};
use crate::planner::fulltext_page::{best_first, RankedMatches};

/// Where a scan is in the matches it reads best first.
pub(super) struct RankedScan {
    ranked: RankedMatches,
    score_index: usize,
    /// The matches up to here are sorted and were handed to a stream.
    opened: usize,
    /// The first match the open stream can still return.
    next: usize,
    /// Whether the open stream is the collection's, for the unmatched rows.
    past_matches: bool,
    /// The matches read, which the collection's stream meets again.
    returned: RapidHashSet<String>,
}

/// The stream a [`RankedScan`] needs next.
pub(super) enum RankedRead {
    /// These documents, in this order.
    Matches(Vec<u64>),
    /// The whole collection, whose matches are already returned.
    Collection,
    Done,
}

impl RankedScan {
    pub(super) fn new(ranked: RankedMatches, score_index: usize) -> Self {
        Self {
            ranked,
            score_index,
            opened: 0,
            next: 0,
            past_matches: false,
            returned: RapidHashSet::new(),
        }
    }

    pub(super) fn score_index(&self) -> usize {
        self.score_index
    }

    pub(super) fn restart(&mut self) {
        self.opened = 0;
        self.next = 0;
        self.past_matches = false;
        self.returned.clear();
    }

    /// What to read once the open stream has ended.
    ///
    /// The page's rows come first and are the only matches sorted. More follow,
    /// as many as before each time, when that was not enough: an access check
    /// hid a row, or an entry named a document that is gone.
    pub(super) fn next_read(&mut self) -> RankedRead {
        let rest = &mut self.ranked.matches[self.opened..];
        if rest.is_empty() {
            if self.past_matches || !self.ranked.unmatched_rows {
                return RankedRead::Done;
            }
            self.past_matches = true;
            return RankedRead::Collection;
        }
        let batch = self.ranked.rows.max(self.opened).min(rest.len());
        if batch < rest.len() {
            rest.select_nth_unstable_by(batch, best_first);
        }
        let batch = &mut rest[..batch];
        batch.sort_unstable_by(best_first);
        let ids: Vec<u64> = batch.iter().map(|(short_id, _)| *short_id).collect();
        self.next = self.opened;
        self.opened += ids.len();
        RankedRead::Matches(ids)
    }

    /// The score of the document just read, `None` when it was returned before.
    ///
    /// `short_id` is the one the stream read it by.
    pub(super) fn score(&mut self, short_id: Option<u64>, doc_id: &str) -> Result<Option<f64>> {
        if self.past_matches {
            return Ok((!self.returned.contains(doc_id)).then_some(0.0));
        }
        let read = &self.ranked.matches[self.next..self.opened];
        let skipped = read
            .iter()
            .position(|(id, _)| Some(*id) == short_id)
            .ok_or_else(|| {
                QueryError::internal(format!(
                    "a ranked read returned document '{doc_id}', which it did not ask for"
                ))
            })?;
        let score = read[skipped].1;
        self.next += skipped + 1;
        if self.ranked.unmatched_rows {
            self.returned.insert(doc_id.to_owned());
        }
        Ok(Some(score))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matches(read: RankedRead) -> Vec<u64> {
        match read {
            RankedRead::Matches(ids) => ids,
            RankedRead::Collection | RankedRead::Done => panic!("the matches are not all read"),
        }
    }

    /// Two rows of the page, seven matches scored 1 to 7 by their short IDs.
    fn scan() -> RankedScan {
        let ranked = RankedMatches {
            output_name: "score".into(),
            matches: (1..=7).map(|id| (id, id as f64)).collect(),
            scored: 7,
            rows: 2,
            unmatched_rows: true,
        };
        RankedScan::new(ranked, 0)
    }

    #[test]
    fn a_page_not_yet_full_reads_as_many_again_each_time() {
        let mut scan = scan();
        assert_eq!(matches(scan.next_read()), [7, 6]);
        assert_eq!(matches(scan.next_read()), [5, 4]);
        assert_eq!(matches(scan.next_read()), [3, 2, 1]);
        assert!(matches!(scan.next_read(), RankedRead::Collection));
        assert!(matches!(scan.next_read(), RankedRead::Done));
    }

    #[test]
    fn a_scan_that_starts_again_returns_every_document_again() {
        let mut scan = scan();
        for _ in 0..2 {
            while let RankedRead::Matches(ids) = scan.next_read() {
                for id in ids {
                    let score = scan.score(Some(id), &format!("doc{id}")).unwrap();
                    assert_eq!(score, Some(id as f64));
                }
            }
            // The collection's scan meets the matches again, and one more.
            assert_eq!(scan.score(Some(7), "doc7").unwrap(), None);
            assert_eq!(scan.score(Some(8), "doc8").unwrap(), Some(0.0));
            scan.restart();
            assert!(scan.returned.is_empty());
        }
    }
}
