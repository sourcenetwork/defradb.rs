//! HNSW's SELECT-NEIGHBORS-HEURISTIC (paper Algorithm 4).

use super::EdgeSelector;
use crate::index::vector::engine::ann::Candidate;
use defra_core::vector::Metric;

/// Keeps a candidate when it is at least as close to the query as to every
/// neighbour already kept. Copies of an already selected vector can fill spare
/// slots after distinct candidates have had a chance to keep their links.
#[derive(Debug, Clone, Copy, Default)]
pub struct Heuristic;

impl EdgeSelector for Heuristic {
    fn select(
        &self,
        metric: Metric,
        _base: &[f32],
        candidates: &[Candidate],
        max: usize,
    ) -> Vec<Candidate> {
        let mut sorted: Vec<_> = candidates.iter().collect();
        sorted.sort();

        let mut selected: Vec<Candidate> = Vec::with_capacity(max.min(candidates.len()));
        let mut copies = 0;
        for index in 0..sorted.len() {
            if selected.len() >= max {
                break;
            }
            let candidate = sorted[index];
            let mut duplicate = false;
            let diverse = selected.iter().all(|kept| {
                if kept.distance == candidate.distance && kept.vector == candidate.vector {
                    duplicate = true;
                    true
                } else {
                    metric.distance_stored(&candidate.vector, &kept.vector) >= candidate.distance
                }
            });
            if !diverse {
                continue;
            }
            if duplicate {
                // Reuse the visited prefix to keep copies in their original order.
                sorted.swap(copies, index);
                copies += 1;
            } else {
                selected.push(candidate.clone());
            }
        }
        let spare = max - selected.len();
        selected.extend(sorted.into_iter().take(copies.min(spare)).cloned());
        selected
    }
}
