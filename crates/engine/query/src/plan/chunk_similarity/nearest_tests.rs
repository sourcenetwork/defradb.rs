use super::Nearest;

/// The rows kept of `scores`, by their place in it.
fn kept(k: usize, scores: &[Option<f64>]) -> Vec<usize> {
    let mut nearest = Nearest::new(k);
    for (place, score) in scores.iter().enumerate() {
        nearest.add(*score, place);
    }
    nearest.into_rows()
}

#[test]
fn the_best_rows_stay_and_equal_scores_keep_their_order() {
    let scores = [Some(1.0), Some(3.0), Some(2.0), Some(3.0), Some(1.0)];
    assert_eq!(kept(3, &scores), vec![1, 3, 2]);
    assert_eq!(kept(4, &scores), vec![1, 3, 2, 0]);
}

#[test]
fn a_row_without_a_finite_score_comes_last() {
    let scores = [
        None,
        Some(f64::NAN),
        Some(-5.0),
        Some(f64::INFINITY),
        Some(-0.0),
        Some(0.0),
    ];
    assert_eq!(kept(6, &scores), vec![4, 5, 2, 0, 1, 3]);
    assert_eq!(kept(4, &scores), vec![4, 5, 2, 0]);
}

#[test]
fn fewer_rows_than_asked_for_all_stay() {
    assert_eq!(kept(9, &[Some(1.0), None, Some(2.0)]), vec![2, 0, 1]);
    assert_eq!(kept(0, &[Some(1.0)]), Vec::<usize>::new());
}

#[test]
fn keeping_the_best_is_sorting_everything_and_taking_the_first() {
    for seed in 0..200u64 {
        let scores: Vec<Option<f64>> = (0..20)
            .map(|i| match (seed * 31 + i * i * 7) % 6 {
                0 => None,
                n => Some((n % 4) as f64),
            })
            .collect();
        let mut sorted: Vec<usize> = (0..scores.len()).collect();
        // A stable sort, as the order node's is.
        sorted.sort_by(|a, b| scores[*b].partial_cmp(&scores[*a]).unwrap());
        for k in [1, 3, 7, 20, 30] {
            let first: Vec<usize> = sorted.iter().take(k).copied().collect();
            assert_eq!(kept(k, &scores), first, "seed {seed}, k {k}");
        }
    }
}
