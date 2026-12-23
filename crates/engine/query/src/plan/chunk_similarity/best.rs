//! A parent's score is its best accepted chunk's.

use rapidhash::{HashMapExt, RapidHashMap};

/// Each parent once with its best score, in the order parents first appear.
pub(crate) fn best_per_parent<I>(hits: I) -> Vec<(String, f64)>
where
    I: IntoIterator<Item = (String, f64)>,
{
    let mut best: Vec<(String, f64)> = Vec::new();
    let mut position: RapidHashMap<String, usize> = RapidHashMap::new();
    for (parent, score) in hits {
        match position.get(&parent) {
            Some(&at) => {
                if score > best[at].1 {
                    best[at].1 = score;
                }
            }
            None => {
                position.insert(parent.clone(), best.len());
                best.push((parent, score));
            }
        }
    }
    best
}

/// The parents scoring at least the `k`-th best, in their order: the only
/// ones that can make a page of `k`.
pub(crate) fn top_with_ties(best: Vec<(String, f64)>, k: usize) -> Vec<(String, f64)> {
    // A NaN orders nothing, so with one every parent stays a candidate.
    if k == 0 || best.len() <= k || best.iter().any(|(_, score)| score.is_nan()) {
        return best;
    }
    let mut scores: Vec<f64> = best.iter().map(|(_, score)| *score).collect();
    scores.sort_unstable_by(|a, b| b.total_cmp(a));
    let cut = scores[k - 1];
    best.into_iter()
        .filter(|(_, score)| *score >= cut)
        .collect()
}

/// Whether one of `hits` scores below the `k`-th best parent. A search that
/// returns chunks nearest first and shows one below that cut has returned
/// every chunk that could tie with the page's last parent.
pub(crate) fn passed_kth(best: &[(String, f64)], hits: &[(String, f64)], k: usize) -> bool {
    // A NaN orders nothing, so no hit can be proven below the k-th best.
    if k == 0 || best.len() < k || best.iter().any(|(_, score)| score.is_nan()) {
        return false;
    }
    let mut scores: Vec<f64> = best.iter().map(|(_, score)| *score).collect();
    scores.sort_unstable_by(|a, b| b.total_cmp(a));
    let cut = scores[k - 1];
    hits.iter().any(|(_, score)| *score < cut)
}

#[cfg(test)]
#[path = "best_tests.rs"]
mod tests;
