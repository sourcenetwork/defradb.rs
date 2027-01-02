//! Downsample window sums stay exact, and a wide total is the target's call.

use std::sync::Arc;

use schema::CollectionVersion;
use storage::RegolithStore;

use super::*;

#[path = "chained.rs"]
mod chained;

/// A database for its store alone: window aggregation is pure arithmetic.
fn database() -> Arc<crate::DB> {
    Arc::new(crate::DB::new(RegolithStore::in_memory().unwrap()).unwrap())
}

fn plan() -> DownsamplePlan {
    let target: CollectionVersion = crate::common::schema::open_collection(&[]);
    DownsamplePlan {
        source: target.clone(),
        target,
        interval_raw: "1s".into(),
        interval_nanos: 1_000_000_000,
        time_field: "ts".into(),
        retention_nanos: None,
        passthrough_fields: vec![],
        aggregate_fields: vec![AggregateField::Sum],
        source_kind: SourceKind::Raw {
            measure_field: "value".into(),
        },
    }
}

/// A sample `height` commits in, at `second`: both samples of a window
/// share its timestamp.
fn sample(second: i64, height: u64, sum: i64) -> SourceSample {
    let time = DateTime::from_timestamp(second, 0).unwrap().fixed_offset();
    SourceSample {
        height,
        time,
        coverage_end: None,
        count: 1,
        sum: Some(NumericValue::Int(sum)),
        min: None,
        max: None,
    }
}

fn complete_through() -> DateTime<FixedOffset> {
    DateTime::from_timestamp(10, 0).unwrap().fixed_offset()
}

#[test]
fn a_cutoff_cannot_hide_an_earlier_unprocessed_commit() {
    let db = database();
    let reading = |millis, height, value| {
        let mut row = sample(0, height, value);
        row.time = DateTime::from_timestamp_millis(millis)
            .unwrap()
            .fixed_offset();
        row
    };
    for millis in [1500, 2000] {
        let cutoff = DateTime::from_timestamp_millis(millis)
            .unwrap()
            .fixed_offset();
        let reversed = vec![reading(1250, 1, 8), reading(250, 2, 3)];
        let error = db
            .aggregate_samples_into_windows(&plan(), reversed, cutoff)
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("moves back to an earlier window at commit height 2"));

        let forward = vec![reading(250, 1, 3), reading(1250, 2, 8)];
        let ready = db
            .aggregate_samples_into_windows(&plan(), forward, cutoff)
            .unwrap();
        assert_eq!(ready.len(), if millis == 1500 { 1 } else { 2 });
        assert_eq!(
            (ready[0].source_height, ready[0].sum),
            (1, Some(NumericValue::Int(3)))
        );
        if millis == 2000 {
            assert_eq!(
                (ready[1].source_height, ready[1].sum),
                (2, Some(NumericValue::Int(8)))
            );
        }
    }
    // Reversed times within the same window still consume a complete prefix.
    let same = vec![reading(750, 1, 8), reading(250, 2, 3)];
    let ready = db
        .aggregate_samples_into_windows(&plan(), same, complete_through())
        .unwrap();
    assert_eq!(ready.len(), 1);
    assert_eq!(
        (ready[0].source_height, ready[0].sum),
        (2, Some(NumericValue::Int(11)))
    );
}

/// An `Int` target cannot store a total past `i64::MAX`, and reports it
/// rather than wrapping to a negative number. The target field decides,
/// so a window that stores no sum is unaffected (see the count-only case).
#[test]
fn a_window_sum_past_i64_max_is_a_float_beyond_an_int_total() {
    let samples = vec![sample(1, 1, i64::MAX), sample(1, 2, 1)];
    let windows = database()
        .aggregate_samples_into_windows(&plan(), samples, complete_through())
        .expect("the total is representable as a float");
    assert_eq!(windows.len(), 1);
    assert_eq!(
        windows[0].sum,
        Some(NumericValue::Float((1_u64 << 63) as f64))
    );
}

/// A window that fits still sums exactly, including at the bound.
#[test]
fn a_window_sum_within_i64_max_is_exact() {
    let samples = vec![sample(1, 1, i64::MAX - 1), sample(1, 2, 1)];
    let windows = database()
        .aggregate_samples_into_windows(&plan(), samples, complete_through())
        .expect("the sum fits");
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].sum, Some(NumericValue::Int(i64::MAX)));
}

/// A `Float` target accepts an integer total just outside either `i64`
/// endpoint. An `Int` target refuses the same total.
#[test]
fn a_float_sum_target_accepts_totals_past_either_i64_bound() {
    let db = database();
    let float_target = crate::common::schema::parsed("type Window { sum: Float }");
    let int_target = crate::common::schema::parsed("type Window { sum: Int }");
    let boundary = (1_u64 << 63) as f64;
    for (bound, extra, expected) in [(i64::MAX, 1, boundary), (i64::MIN, -1, -boundary)] {
        let samples = vec![sample(1, 1, bound), sample(1, 2, extra)];
        let windows = db
            .aggregate_samples_into_windows(&plan(), samples, complete_through())
            .expect("the window total is representable");
        assert_eq!(windows.len(), 1);
        let total = windows[0].sum.expect("the window stores its sum");
        assert_eq!(
            crate::downsample::parse::numeric_value_to_normal_value(&float_target, "sum", total)
                .expect("a Float sum field stores the total"),
            document::NormalValue::Float64(expected)
        );
        assert!(
            crate::downsample::parse::numeric_value_to_normal_value(&int_target, "sum", total)
                .is_err(),
            "an Int sum field refuses the total beyond {bound}"
        );
    }
}

/// A count-only plan leaves the window sum unset, even with Int measures.
#[test]
fn a_count_only_plan_does_not_accumulate_a_measure() {
    let samples = vec![sample(1, 1, i64::MAX), sample(1, 2, 1)];
    let mut count_only = plan();
    count_only.aggregate_fields = vec![AggregateField::Count];
    let windows = database()
        .aggregate_samples_into_windows(&count_only, samples, complete_through())
        .expect("a count-only window stores no sum");
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].sum, None);
    assert_eq!(windows[0].count, 2);
}

/// A completed rollup contributes its whole count, not one sample.
fn rollup(height: u64, count: i64, sum: NumericValue) -> SourceSample {
    SourceSample {
        coverage_end: Some(complete_through()),
        count,
        sum: Some(sum),
        ..sample(1, height, 0)
    }
}

#[test]
#[mantra_macros::req_test("defra.downsample.window_count")]
fn a_rollup_count_at_the_limit_still_weights_the_average() {
    let mut plan = plan();
    plan.source_kind = SourceKind::Downsample;
    plan.aggregate_fields = vec![AggregateField::Count, AggregateField::Avg];
    let samples = vec![
        rollup(1, i64::MAX - 1, NumericValue::Int(4)),
        rollup(2, 1, NumericValue::Float(0.5)),
    ];
    let windows = database()
        .aggregate_samples_into_windows(&plan, samples, complete_through())
        .unwrap();
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].count, i64::MAX);
    assert_eq!(windows[0].sum, Some(NumericValue::Float(4.5)));
    assert_eq!(windows[0].avg, Some(4.5 / i64::MAX as f64));
}

#[test]
#[mantra_macros::req_test("defra.downsample.window_count")]
fn a_rollup_count_outside_int_fails_before_the_average() {
    let mut plan = plan();
    plan.source_kind = SourceKind::Downsample;
    let db = database();
    for field in [AggregateField::Count, AggregateField::Avg] {
        plan.aggregate_fields = vec![field];
        for (limit, extra) in [(i64::MAX, 1), (i64::MIN, -1)] {
            let samples = vec![
                rollup(1, limit, NumericValue::Int(1)),
                rollup(2, extra, NumericValue::Int(2)),
            ];
            let error = db
                .aggregate_samples_into_windows(&plan, samples, complete_through())
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                "downsample window count overflowed i64 at Test"
            );
        }
    }
}

/// A partial sum may leave `i64` and return: only the window's final
/// total has to fit, so cancellation is not an error.
#[test]
fn a_window_sum_can_return_to_i64_range() {
    let db = database();
    for (bound, extra) in [(i64::MAX, 1), (i64::MIN, -1)] {
        let samples = vec![
            sample(1, 1, bound),
            sample(1, 2, extra),
            sample(1, 3, -extra),
        ];
        let windows = db
            .aggregate_samples_into_windows(&plan(), samples, complete_through())
            .expect("the final total fits");
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].sum, Some(NumericValue::Int(bound)));
    }
}
