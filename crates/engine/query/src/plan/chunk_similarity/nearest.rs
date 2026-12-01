//! The best `k` of the rows a scan scores, so it never holds them all.

use std::cmp::Ordering;
use std::collections::BinaryHeap;

/// Rows ordered as `OrderByNode` orders them by descending score: a row with
/// no score last, and equal scores in the order they were added.
pub(super) struct Nearest<T> {
    k: usize,
    added: u64,
    kept: BinaryHeap<Ranked<T>>,
}

impl<T> Nearest<T> {
    pub(super) fn new(k: usize) -> Self {
        Self {
            k,
            added: 0,
            kept: BinaryHeap::new(),
        }
    }

    pub(super) fn add(&mut self, score: Option<f64>, row: T) {
        self.kept.push(Ranked {
            // A score that isn't finite renders as null.
            score: score.filter(|score| score.is_finite()),
            added: self.added,
            row,
        });
        self.added += 1;
        if self.kept.len() > self.k {
            self.kept.pop();
        }
    }

    pub(super) fn len(&self) -> usize {
        self.kept.len()
    }

    /// The kept rows, best first.
    pub(super) fn into_rows(self) -> Vec<T> {
        self.kept
            .into_sorted_vec()
            .into_iter()
            .map(|ranked| ranked.row)
            .collect()
    }
}

/// A row that sorts before every row it ranks above, so the heap's top is the worst.
struct Ranked<T> {
    score: Option<f64>,
    added: u64,
    row: T,
}

impl<T> Ord for Ranked<T> {
    fn cmp(&self, other: &Self) -> Ordering {
        // `None` is below every score, and no score here is NaN.
        other
            .score
            .partial_cmp(&self.score)
            .unwrap_or(Ordering::Equal)
            .then(self.added.cmp(&other.added))
    }
}

impl<T> PartialOrd for Ranked<T> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl<T> PartialEq for Ranked<T> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl<T> Eq for Ranked<T> {}

#[cfg(test)]
#[path = "nearest_tests.rs"]
mod tests;
