//! How many texts the model is asked for at once, where asking starts, and how
//! many chunks a transaction writes (`proofs/lean/ChunkEmbedPace.lean`).

/// The most texts asked for at once: what one page embeds.
pub(crate) const LARGEST: usize = 1024;

/// A model nobody asked yet gets one request's worth of texts.
const FIRST: usize = 256;

/// `size`, halved `times` times, but at least one.
pub(super) fn halved(size: usize, times: u32) -> usize {
    size.checked_shr(times).unwrap_or(0).max(1)
}

/// When texts come back without vectors, half as many are asked for next, so
/// one the model refuses, or more than it answers in time, ends up on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Pace {
    texts: usize,
    /// The last chunk of a request the model did not answer: the next page
    /// starts after it, so it cannot hold up the chunks behind it.
    after: Option<u64>,
    writes: usize,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            texts: FIRST,
            after: None,
            writes: LARGEST,
        }
    }
}

impl Pace {
    pub(crate) fn texts(self) -> usize {
        self.texts
    }

    /// How many chunks the first run of a page's transaction writes.
    pub(crate) fn writes(self) -> usize {
        self.writes
    }

    pub(crate) fn answered(self) -> Self {
        Self {
            texts: (self.texts * 2).min(LARGEST),
            after: None,
            ..self
        }
    }

    /// The model refused some of the `texts` it was asked for.
    pub(crate) fn refused(self, texts: usize) -> Self {
        Self {
            texts: halved(texts, 1),
            after: None,
            ..self
        }
    }

    /// The model did not answer `request`.
    pub(crate) fn down(self, request: &[u64]) -> Self {
        Self {
            texts: halved(request.len(), 1),
            after: request.last().copied().or(self.after),
            ..self
        }
    }

    /// `items` starting past the request that got no answer, its last chunk last.
    pub(crate) fn order(self, items: &mut [u64]) {
        let failed = items.iter().position(|item| Some(*item) == self.after);
        if let Some(at) = failed {
            items.rotate_left(at + 1);
        }
    }

    /// The pace should a page lose its `run`th run, from zero. Nothing tells
    /// whether another follows, so the next page writes half as many chunks.
    pub(crate) fn lost(self, planned: usize, run: u32) -> Self {
        Self {
            writes: halved(planned, run.saturating_add(1)),
            ..self
        }
    }

    /// The pace once that run committed. Only a page that lost none grows.
    pub(crate) fn committed(self, planned: usize, run: u32) -> Self {
        Self {
            writes: match run {
                0 => (planned * 2).min(LARGEST),
                run => halved(planned, run),
            },
            ..self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_halve_what_is_asked_down_to_one_text_and_answers_double_it_back() {
        let mut pace = Pace {
            texts: LARGEST,
            ..Pace::default()
        };
        let mut sizes = Vec::new();
        for _ in 0..11 {
            pace = pace.refused(pace.texts());
            sizes.push(pace.texts());
        }
        assert_eq!(sizes, [512, 256, 128, 64, 32, 16, 8, 4, 2, 1, 1]);
        for _ in 0..11 {
            pace = pace.answered();
        }
        assert_eq!(pace.texts(), LARGEST);
        assert_eq!(pace.down(&[1, 2, 3, 4]).texts(), 2);
    }

    #[test]
    fn the_next_page_starts_past_the_request_that_got_no_answer() {
        let mut items = [4, 9, 2, 7];
        Pace::default().order(&mut items);
        assert_eq!(items, [4, 9, 2, 7]);
        Pace::default().down(&[4, 9]).order(&mut items);
        assert_eq!(items, [2, 7, 4, 9]);
        let mut items = [4, 9, 2, 7];
        Pace::default().down(&[2, 7]).order(&mut items);
        assert_eq!(items, [4, 9, 2, 7]);
        Pace::default().down(&[9]).answered().order(&mut items);
        assert_eq!(items, [4, 9, 2, 7], "an answer forgets it");
    }

    #[test]
    fn a_page_that_loses_gets_shorter_until_it_writes_one_chunk() {
        let mut pace = Pace::default();
        let mut sizes = Vec::new();
        for _ in 0..2 {
            let planned = pace.writes();
            for run in 0..6 {
                sizes.push(halved(planned, run));
                pace = pace.lost(planned, run);
            }
        }
        assert_eq!(sizes, [1024, 512, 256, 128, 64, 32, 16, 8, 4, 2, 1, 1]);
        assert_eq!(pace.committed(1, 0).writes(), 2, "it grows again");
        assert_eq!(pace.committed(1024, 2).writes(), 256, "it stays as it is");
    }

    #[test]
    fn a_page_with_a_single_run_gets_shorter_too() {
        let mut pace = Pace::default();
        let mut sizes = Vec::new();
        for _ in 0..12 {
            sizes.push(pace.writes());
            pace = pace.lost(pace.writes(), 0);
        }
        assert_eq!(sizes, [1024, 512, 256, 128, 64, 32, 16, 8, 4, 2, 1, 1]);
    }
}
