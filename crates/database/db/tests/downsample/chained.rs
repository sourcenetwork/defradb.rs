//! A parent reads child windows, not raw measurements. Each child height
//! must supply its own coverage and every aggregate the parent consumes.

use super::{complete_through, database, DownsamplePlan, NumericValue};
use crate::common::schema::parsed;
use base64::Engine;
use document::{CommitRow, NormalValue};
use schema::QuerySource;

fn chain(
    child_fields: &str,
    selection: &str,
    output: &str,
) -> crate::error::Result<DownsamplePlan> {
    let child = parsed(&format!(
        r#"
        type Child @downsample(interval: "1s", timeField: "ts") {{
            source_doc_id: String source_height: Int
            window_start: DateTime window_end: DateTime
            {child_fields}
        }}"#
    ));
    let mut parent = parsed(&format!(
        r#"
        type Parent @downsample(interval: "2s", timeField: "window_start") {{
            source_doc_id: String source_height: Int
            window_start: DateTime window_end: DateTime
            {output}
        }}"#
    ));
    let source = query::parse_query_with_limits(
        &format!("query {{ Child {{ window_start {selection} }} }}"),
        None,
        query::QueryLimits::default(),
    )
    .unwrap();
    parent.downsample_source = Some(QuerySource::new(query::select_to_go_json(&source[0])));
    crate::DB::build_downsample_plan_with(&parent, &|name| {
        Ok((name == "Child").then(|| child.clone()))
    })
}

#[test]
fn average_needs_coverage_count_and_sum_even_without_other_outputs() {
    for (fields, selection, reason) in [
        (
            "count: Int sum: Int",
            "count sum",
            "must select 'window_end'",
        ),
        (
            "sum: Int",
            "window_end sum",
            "'Child' must define field 'count'",
        ),
        (
            "count: Int",
            "window_end count",
            "'Child' must define field 'sum'",
        ),
    ] {
        let err = chain(fields, selection, "avg: Float").unwrap_err();
        assert!(err.to_string().contains(reason), "{err}");
    }
}

fn commits(fields: &[&str], through: i64, missing_at_two: Option<&str>) -> Vec<CommitRow> {
    let mut rows = Vec::new();
    for (height, start, end, count, sum) in [
        (1, "1970-01-01T00:00:00Z", "1970-01-01T00:00:01Z", 1, 6),
        (2, "1970-01-01T00:00:01Z", "1970-01-01T00:00:02Z", 3, 10),
    ] {
        if height > through {
            break;
        }
        for (field, value) in [
            ("window_start", NormalValue::String(start.into())),
            ("window_end", NormalValue::String(end.into())),
            ("count", NormalValue::Int(count)),
            ("sum", NormalValue::Int(sum)),
            ("min", NormalValue::Int(if height == 1 { 6 } else { 2 })),
            ("max", NormalValue::Int(if height == 1 { 6 } else { 5 })),
        ] {
            if !fields.contains(&field) || (height == 2 && missing_at_two == Some(field)) {
                continue;
            }
            let mut bytes = Vec::new();
            ciborium::into_writer(&value, &mut bytes).unwrap();
            let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
            let mut row = CommitRow::default();
            row.set("height", NormalValue::Int(height));
            row.set("fieldName", NormalValue::String(field.into()));
            row.set("delta", NormalValue::String(encoded));
            rows.push(row);
        }
    }
    rows
}

#[test]
fn earlier_values_cannot_fill_gaps_in_the_next_child_window() {
    let db = database();
    for (fields, selection, output, required) in [
        (
            "count: Int sum: Int",
            "window_end count sum",
            "avg: Float",
            &["window_start", "window_end", "count", "sum"][..],
        ),
        (
            "count: Int",
            "window_end count",
            "count: Int",
            &["window_start", "window_end", "count"][..],
        ),
        (
            "sum: Int",
            "window_end sum",
            "sum: Int",
            &["window_start", "window_end", "sum"][..],
        ),
        (
            "min: Int",
            "window_end min",
            "min: Int",
            &["window_start", "window_end", "min"][..],
        ),
        (
            "max: Int",
            "window_end max",
            "max: Int",
            &["window_start", "window_end", "max"][..],
        ),
    ] {
        let plan = chain(fields, selection, output).unwrap();
        for &missing in required {
            let err = db
                .build_source_samples(&plan, commits(required, 2, Some(missing)))
                .unwrap_err();
            let reason = err.to_string();
            assert!(
                reason.contains(&format!("'Child.{missing}'"))
                    && reason.contains("commit height 2"),
                "{reason}"
            );
        }
    }
}

#[test]
fn an_incomplete_child_window_cannot_close_the_parent() {
    let db = database();
    let plan = chain("sum: Int count: Int", "window_end count sum", "avg: Float").unwrap();
    let rows = commits(&["window_start", "window_end", "sum", "count"], 1, None);
    let samples = db.build_source_samples(&plan, rows).unwrap();
    assert_eq!(samples.len(), 1);
    // The wall clock is at 10s, but the child has covered only 1s of 2s.
    let windows = db
        .aggregate_samples_into_windows(&plan, samples, complete_through())
        .unwrap();
    assert!(windows.is_empty());
}

#[test]
fn chained_average_weights_counts_but_sum_needs_no_count() {
    let db = database();
    let average = chain("sum: Int count: Int", "window_end count sum", "avg: Float").unwrap();
    let sum = chain("sum: Int", "window_end sum", "sum: Int").unwrap();
    let window = |plan: &DownsamplePlan, fields: &[&str]| {
        let samples = db
            .build_source_samples(plan, commits(fields, 2, None))
            .unwrap();
        let [result]: [_; 1] = db
            .aggregate_samples_into_windows(plan, samples, complete_through())
            .unwrap()
            .try_into()
            .unwrap();
        result
    };
    let weighted = window(&average, &["window_start", "window_end", "sum", "count"]);
    assert_eq!(weighted.source_height, 2);
    assert_eq!(weighted.avg, Some(4.0));
    let total = window(&sum, &["window_start", "window_end", "sum"]);
    assert_eq!(total.source_height, 2);
    assert_eq!(total.sum, Some(NumericValue::Int(16)));
}
