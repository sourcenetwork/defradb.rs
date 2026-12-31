//! Vamana's RobustPrune (DiskANN, Algorithm 3 of the FreshDiskANN paper).

use super::EdgeSelector;
use crate::index::vector::engine::ann::Candidate;
use crate::index::vector::store::NodeId;
use defra_core::vector::{squared_euclidean, squared_euclidean_block, Metric};

/// Candidates checked together against the edges kept before them. The widened
/// block stays in L1 while each edge is read once for all of it; on the bench
/// machine 6 beat 4 and 8.
const BLOCK: usize = 6;

/// Keeps a candidate unless an edge already kept is `alpha` times closer to it
/// than the base is.
///
/// At `alpha = 1` the diversity comparison is HNSW's heuristic. Above 1 it keeps
/// longer edges, which is what lets a graph stay navigable across inserts and
/// deletes. Distances are Euclidean on the stored vectors whatever the index
/// metric, because that is the space `alpha` is defined in; under cosine the
/// stored vectors are unit length, so the ordering is the metric's.
///
/// An edge covers a candidate only when it is *strictly* closer, by the factor
/// `alpha`, than the base is. An exact copy of the base is never covered:
/// copies of a vector are separate nodes, so dropping all of them together
/// would strand every one of them; they keep their edges to one another
/// instead.
///
/// Copies of the base take at most half of the `max` slots, rounding up, and
/// which copies they are is the ones nearest the base's id in the copy
/// group's id order, so each copy holds its neighbours and is held by them. A
/// copy group of another vector contributes one representative, also chosen by
/// rotation with the base's id, which the cover test judges like any other neighbour. A large
/// group of identical vectors thus leaves slots for distinct neighbours and
/// still spreads its in-edges over every copy rather than always over the
/// lowest ids.
#[derive(Debug, Clone, Copy)]
pub struct RobustPrune {
    alpha_squared: f64,
}

/// How a candidate is decided: by the cover test, or by the base's
/// window over its copies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CopySlot {
    /// Decided by the cover test: a distinct vector, or the representative of
    /// a group of another vector's copies.
    Distinct,
    /// A copy of the base the window selects.
    Selected,
    /// A copy of the base the window leaves out, or a member of another
    /// vector's group that is not its representative.
    Left,
}

impl RobustPrune {
    pub fn new(alpha: f64) -> Self {
        Self {
            alpha_squared: alpha * alpha,
        }
    }

    /// RobustPrune over candidates whose `distance` is already their squared
    /// euclidean distance to the base, as [`select`](EdgeSelector::select)
    /// computes it: a caller that has that distance in hand skips computing it
    /// twice, and keeps the same edges. `base_id` places the window over
    /// a copy group, so different bases select different copies.
    pub fn select_ranked(
        &self,
        base_id: NodeId,
        candidates: &[Candidate],
        max: usize,
    ) -> Vec<Candidate> {
        self.keep(
            base_id,
            candidates
                .iter()
                .map(|candidate| (candidate.distance, candidate))
                .collect(),
            max,
        )
    }

    /// The copy group windows of `pool`, sorted by distance and id: for each
    /// candidate, whether it is a distinct vector (or the representative of
    /// a group of another vector's copies), a copy of the base the window
    /// selects, or a copy the window leaves out.
    ///
    /// Candidates of one vector share their squared distance to the base, so
    /// they lie in one run of equal distances. Each run is partitioned by
    /// vector equality; a group of two or more, or of exact copies of the base,
    /// is a copy group. Copies of the base take up to `copy_limit` slots; a
    /// group of copies of another vector contributes one representative, which
    /// is covered or kept as a lone neighbour would be, so duplicates of a
    /// neighbour do not crowd out distinct neighbours.
    ///
    /// For copies of the base the window is the members nearest `base_id` in
    /// id order, half of `copy_limit` on each side, the other side filling in
    /// for one that has too few: the last members when `base_id` is above
    /// every member, the first when it is below. A copy joining a group, by an
    /// insert or by an update to the group's vector, is thus linked to its
    /// neighbours in id order and they to it, whatever the ids already there.
    /// For another vector's copies the representative is member `base_id`
    /// modulo the group size. Either way bases with different ids spread the
    /// edges they keep over the group instead of all choosing its first
    /// members.
    fn copy_slots(
        &self,
        base_id: NodeId,
        pool: &[(f64, &Candidate)],
        copy_limit: usize,
    ) -> Vec<CopySlot> {
        let mut slots = vec![CopySlot::Distinct; pool.len()];
        let mut members = Vec::new();
        let mut run_start = 0;
        while run_start < pool.len() {
            let mut run_end = run_start + 1;
            while run_end < pool.len() && pool[run_end].0 == pool[run_start].0 {
                run_end += 1;
            }
            if run_end - run_start == 1 {
                // A lone candidate is a copy group only when it copies the base.
                if pool[run_start].0 == 0.0 {
                    slots[run_start] = if copy_limit > 0 {
                        CopySlot::Selected
                    } else {
                        CopySlot::Left
                    };
                }
                run_start = run_end;
                continue;
            }
            let mut used = vec![false; run_end - run_start];
            for at in 0..run_end - run_start {
                if used[at] {
                    continue;
                }
                let is_base = pool[run_start + at].0 == 0.0;
                let vector = &pool[run_start + at].1.vector;
                members.clear();
                members.push(at);
                for (other, slot) in used.iter_mut().enumerate().skip(at + 1) {
                    if !*slot && pool[run_start + other].1.vector == *vector {
                        *slot = true;
                        members.push(other);
                    }
                }
                if members.len() == 1 && !is_base {
                    continue;
                }
                let count = members.len();
                if is_base {
                    let below = members
                        .iter()
                        .filter(|&&member| pool[run_start + member].1.id < base_id)
                        .count();
                    // The members nearest the base in id order, half on each
                    // side; a side with too few leaves its share to the
                    // other. A copy that joins the group, whatever its id
                    // among the members, is then held by the members next to
                    // it, as it holds them.
                    let after = (count - below).min(copy_limit - below.min(copy_limit / 2));
                    let before = below.min(copy_limit - after);
                    let window = below - before..below + after;
                    for (pos, &member) in members.iter().enumerate() {
                        slots[run_start + member] = if window.contains(&pos) {
                            CopySlot::Selected
                        } else {
                            CopySlot::Left
                        };
                    }
                } else {
                    let representative = (base_id.0 % count as u64) as usize;
                    for (pos, &member) in members.iter().enumerate() {
                        slots[run_start + member] = if pos == representative {
                            CopySlot::Distinct
                        } else {
                            CopySlot::Left
                        };
                    }
                }
            }
            run_start = run_end;
        }
        slots
    }

    /// `pool` is each candidate with its squared distance to the base.
    fn keep(
        &self,
        base_id: NodeId,
        mut pool: Vec<(f64, &Candidate)>,
        max: usize,
    ) -> Vec<Candidate> {
        pool.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.id.cmp(&b.1.id)));

        // Copies of the base take at most half the slots, so a group larger
        // than `R` leaves room for distinct neighbours.
        let copy_limit = max.div_ceil(2);
        let slots = self.copy_slots(base_id, &pool, copy_limit);

        // A candidate is covered by an edge kept before its block or by one kept
        // earlier in its block: the same `any` as checking each in turn, so the
        // same edges are kept. A candidate an edge has covered is not measured
        // against the edges after it: its answer can no longer change. A copy
        // of the base is never covered by another edge: whether it is kept
        // depends on its copy-group window, so the group is never dropped
        // together by an edge that covers its vector.
        let mut kept: Vec<Candidate> = Vec::with_capacity(max);
        let mut wide: Vec<Vec<f64>> = vec![Vec::new(); BLOCK];
        for (block_number, block) in pool.chunks(BLOCK).enumerate() {
            if kept.len() >= max {
                break;
            }
            let first = block_number * BLOCK;
            for (wide, (_, candidate)) in wide.iter_mut().zip(block) {
                wide.clear();
                wide.extend(candidate.vector.iter().map(|&x| f64::from(x)));
            }
            let mut covered = [false; BLOCK];
            // Only a distinct candidate is measured against the kept edges: a
            // base copy is kept or left by its window, never covered.
            let mut open = [0usize; BLOCK];
            let mut left = 0;
            for k in 0..block.len() {
                if slots[first + k] == CopySlot::Distinct {
                    open[left] = k;
                    left += 1;
                }
            }
            for edge in &kept {
                if left == 0 {
                    break;
                }
                let distances = distances(&edge.vector, &wide, &open[..left]);
                let mut still = 0;
                for (slot, distance) in distances.into_iter().take(left).enumerate() {
                    let k = open[slot];
                    if self.alpha_squared * distance < block[k].0 {
                        covered[k] = true;
                    } else {
                        open[still] = k;
                        still += 1;
                    }
                }
                left = still;
            }
            let before = kept.len();
            for (offset, (&(to_base, candidate), covered)) in block.iter().zip(covered).enumerate()
            {
                if kept.len() >= max {
                    break;
                }
                let slot = slots[first + offset];
                if slot == CopySlot::Left {
                    continue;
                }
                let mut covered = covered;
                if slot == CopySlot::Distinct {
                    for edge in &kept[before..] {
                        let distance = squared_euclidean(&edge.vector, &candidate.vector);
                        if self.alpha_squared * distance < to_base {
                            covered = true;
                            break;
                        }
                    }
                }
                if covered {
                    continue;
                }
                kept.push(candidate.clone());
            }
        }
        kept
    }
}

/// `edge`'s squared distance to each candidate of the block still open, in
/// `open`'s order: one block call sized to what is left, so a covered
/// candidate costs nothing more.
fn distances(edge: &[f32], wide: &[Vec<f64>], open: &[usize]) -> [f64; BLOCK] {
    match open.len() {
        1 => sized::<1>(edge, wide, open),
        2 => sized::<2>(edge, wide, open),
        3 => sized::<3>(edge, wide, open),
        4 => sized::<4>(edge, wide, open),
        5 => sized::<5>(edge, wide, open),
        _ => sized::<BLOCK>(edge, wide, open),
    }
}

fn sized<const B: usize>(edge: &[f32], wide: &[Vec<f64>], open: &[usize]) -> [f64; BLOCK] {
    let slots: [&[f64]; B] = std::array::from_fn(|k| wide[open[k]].as_slice());
    let mut out = [0.0; BLOCK];
    out[..B].copy_from_slice(&squared_euclidean_block(edge, slots));
    out
}

impl EdgeSelector for RobustPrune {
    fn select(
        &self,
        _metric: Metric,
        base: &[f32],
        candidates: &[Candidate],
        max: usize,
    ) -> Vec<Candidate> {
        // No base id: `NodeId(0)` is below every candidate, so the window over
        // the base's copies starts at the first of them.
        self.keep(
            NodeId(0),
            candidates
                .iter()
                .map(|candidate| (squared_euclidean(base, &candidate.vector), candidate))
                .collect(),
            max,
        )
    }
}
