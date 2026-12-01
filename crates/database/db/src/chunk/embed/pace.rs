//! How many texts the model is asked for at once, and where asking starts
//! (`proofs/lean/ChunkEmbedPace.lean`).

/// The most texts asked for at once: what one page embeds.
pub(crate) const LARGEST: usize = 1024;

/// A model nobody asked yet gets one request's worth of texts.
const FIRST: usize = 256;

/// When texts come back without vectors, half as many are asked for next, so a
/// text the model refuses, or more than it answers in time, ends up on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Pace {
    texts: usize,
    /// The last chunk of the request that failed: the next pass starts after
    /// it, so it cannot hold up the chunks behind it.
    after: u64,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            texts: FIRST,
            after: 0,
        }
    }
}

impl Pace {
    pub(crate) fn texts(self) -> usize {
        self.texts
    }

    pub(crate) fn answered(self) -> Self {
        Self {
            texts: (self.texts * 2).min(LARGEST),
            ..self
        }
    }

    pub(crate) fn failed(self, request: &[u64]) -> Self {
        Self {
            texts: (request.len() / 2).max(1),
            after: request.last().copied().unwrap_or(self.after),
        }
    }

    /// `items`, in order, starting with those past the failed request.
    pub(crate) fn order(self, items: &mut [u64]) {
        items.sort_unstable();
        let first = items.partition_point(|item| *item <= self.after);
        items.rotate_left(first);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_halve_what_is_asked_down_to_one_text_and_answers_double_it_back() {
        let mut pace = Pace {
            texts: LARGEST,
            after: 0,
        };
        let mut sizes = Vec::new();
        for _ in 0..11 {
            pace = pace.failed(&vec![1; pace.texts()]);
            sizes.push(pace.texts());
        }
        assert_eq!(sizes, [512, 256, 128, 64, 32, 16, 8, 4, 2, 1, 1]);
        for _ in 0..11 {
            pace = pace.answered();
        }
        assert_eq!(pace.texts(), LARGEST);
    }

    #[test]
    fn the_next_pass_starts_past_the_request_that_failed() {
        let mut items = [4, 9, 2, 7];
        Pace::default().order(&mut items);
        assert_eq!(items, [2, 4, 7, 9]);
        Pace::default().failed(&[2, 4]).order(&mut items);
        assert_eq!(items, [7, 9, 2, 4]);
        Pace::default().failed(&[7, 9]).order(&mut items);
        assert_eq!(items, [2, 4, 7, 9]);
    }
}
