//! Standalone counters and full-text statistics: sums.

use regolith::MergeOperator;

use crate::corekv::Store;
use crate::merge::{counter_i64, DefraMergeOperator};
use crate::{RegolithStore, RegolithStoreOptions};

#[test]
fn integer_operand_folding_obeys_the_engine_contract() {
    use regolith::testing::proptest::prelude::*;
    let result = regolith::testing::check_merge_operator(
        &DefraMergeOperator::default(),
        Just(b"d/data/counter".to_vec()),
        any::<i64>().prop_map(|value| value.to_be_bytes().to_vec()),
        any::<i64>().prop_map(counter_i64),
    )
    .unwrap();
    assert!(result.folds > 0);
}

#[test]
fn floating_point_operands_are_not_folded() {
    let left = crate::merge::counter_f64(1e20);
    let right = crate::merge::counter_f64(-1e20);
    assert!(DefraMergeOperator::default()
        .partial_merge(b"counter", &left, &right)
        .is_none());
    let base = 1.0f64.to_be_bytes();
    assert_eq!(
        DefraMergeOperator::default()
            .full_merge(b"counter", Some(&base), &[&left, &right])
            .unwrap(),
        0.0f64.to_be_bytes()
    );
}

#[test]
fn encrypted_concurrent_operands_survive_reopen() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let options = RegolithStoreOptions::default().with_encryption_key([17; 32]);
        {
            let store = RegolithStore::open_with_options(dir.path(), options.clone()).unwrap();
            let mut first = store.new_txn(false).await.unwrap();
            let mut second = store.new_txn(false).await.unwrap();
            first.merge(b"counter", &counter_i64(7)).await.unwrap();
            second.merge(b"counter", &counter_i64(11)).await.unwrap();
            first.commit().await.unwrap();
            second.commit().await.unwrap();
            store.close().await.unwrap();
        }
        let store = RegolithStore::open_with_options(dir.path(), options).unwrap();
        let reader = store.new_txn(true).await.unwrap();
        assert_eq!(
            reader.get(b"counter").await.unwrap().unwrap().as_ref(),
            &18i64.to_be_bytes()
        );
    })
    .unwrap()
}

#[test]
fn non_folding_operators_obey_the_engine_contract() {
    use regolith::testing::proptest::prelude::*;
    // Statistics fold: their operands are whole sums, so the contract's folds
    // are expected here (#4335).
    let stats = regolith::testing::check_merge_operator(
        &DefraMergeOperator::default(),
        Just(b"fulltext/stats".to_vec()),
        (any::<i32>(), any::<i32>()).prop_map(|(documents, length)| {
            [
                i128::from(documents).to_be_bytes(),
                i128::from(length).to_be_bytes(),
            ]
            .concat()
        }),
        (any::<i32>(), any::<i32>()).prop_map(|(documents, length)| {
            crate::merge::stats_delta(documents.into(), length.into())
        }),
    )
    .unwrap();
    assert!(stats.folds > 0, "a statistics shard's operands fold");
    for single in [true, false] {
        regolith::testing::check_merge_operator(
            &DefraMergeOperator::default(),
            Just(b"counter".to_vec()),
            any::<i32>().prop_map(move |value| {
                if single {
                    (value as f32).to_be_bytes().to_vec()
                } else {
                    f64::from(value).to_be_bytes().to_vec()
                }
            }),
            any::<i32>().prop_map(move |value| {
                if single {
                    crate::merge::counter_f32(value as f32)
                } else {
                    crate::merge::counter_f64(f64::from(value))
                }
            }),
        )
        .unwrap();
    }
}

#[test]
fn malformed_operands_and_stats_overflow_are_rejected() {
    let integer = counter_i64(1);
    let float = crate::merge::counter_f64(1.0);
    assert!(DefraMergeOperator::default()
        .full_merge(b"key", None, &[&integer, &float])
        .is_none());
    assert!(DefraMergeOperator::default()
        .full_merge(b"key", None, &[b"DM\x01\x01"])
        .is_none());
    let stats = [i128::MAX.to_be_bytes(), 0i128.to_be_bytes()].concat();
    let delta = crate::merge::stats_delta(1, 0);
    assert!(DefraMergeOperator::default()
        .full_merge(b"key", Some(&stats), &[&delta])
        .is_none());
}

/// Standalone counters and statistics are whole values: every operand touches
/// every part, before and after a fold. Integer counters and statistics fold
/// exactly, and their folds keep that answer; floating-point counters never
/// fold, so `check_touches` finds no pair of them to test.
#[test]
fn whole_value_operands_touch_every_part_through_folds() {
    use regolith::testing::proptest::collection::vec;
    use regolith::testing::proptest::prelude::*;

    let parts = || vec(0u32..4, 0..4);
    let checked = regolith::testing::check_touches(
        &DefraMergeOperator::default(),
        Just(b"d/data/counter".to_vec()),
        any::<i64>().prop_map(counter_i64),
        parts(),
    )
    .unwrap();
    assert!(checked.folds > 0, "integer counters fold");
    let folded = regolith::testing::check_touches(
        &DefraMergeOperator::default(),
        Just(b"fulltext/stats".to_vec()),
        (any::<i32>(), any::<i32>()).prop_map(|(documents, length)| {
            crate::merge::stats_delta(documents.into(), length.into())
        }),
        parts(),
    )
    .unwrap();
    assert!(
        folded.folds > 0,
        "a statistics shard's operands fold into one value"
    );
    let unfolded = [
        any::<i32>()
            .prop_map(|value| crate::merge::counter_f32(value as f32))
            .boxed(),
        any::<i32>()
            .prop_map(|value| crate::merge::counter_f64(f64::from(value)))
            .boxed(),
    ];
    for operands in unfolded {
        let checked = regolith::testing::check_touches(
            &DefraMergeOperator::default(),
            Just(b"counter".to_vec()),
            operands,
            parts(),
        )
        .unwrap();
        assert_eq!(checked.folds, 0, "only exact sums fold early");
    }
    for operand in [
        counter_i64(1),
        crate::merge::counter_f32(1.0),
        crate::merge::counter_f64(1.0),
        crate::merge::stats_delta(1, 1),
    ] {
        for parts in [&[][..], &[0], &[1, 7]] {
            assert!(DefraMergeOperator::default().touches(b"counter", &operand, parts));
        }
    }
}

/// A fold must refuse wherever the unfolded merge does. Adding a decrease to an
/// increase cancels, and the cancelled total never crosses the bound the
/// unfolded merge would have refused on, so mixed signs do not fold (#4335).
#[test]
fn a_statistics_fold_refuses_where_the_unfolded_merge_does() {
    let op = DefraMergeOperator::default();
    let at_the_edge = [i128::MAX.to_be_bytes(), 0i128.to_be_bytes()].concat();
    let up = crate::merge::stats_delta(1, 0);
    let down = crate::merge::stats_delta(-1, 0);
    let unfolded = op.full_merge(b"k", Some(&at_the_edge), &[&up, &down]);
    assert!(
        unfolded.is_none(),
        "the unfolded merge refuses the overflow"
    );
    assert!(
        op.partial_merge(b"k", &up, &down).is_none(),
        "so the fold refuses to make it disappear"
    );
}
