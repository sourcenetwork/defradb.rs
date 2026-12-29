//! Exact integer sums in a downsample window.

use integration_test::actions::{AddCollection, AddDoc, AddView, Request};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

/// Go has no `@downsample`.
const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

const METRIC_SDL: &str = "type Metric { label: String  ts: DateTime  value: Int }";
const METRIC_QUERY: &str = "Metric { label ts value }";

const ROLLUP_SDL: &str = r#"
    type MetricRollup @downsample(interval: "1000ms", timeField: "ts") {
        label: String
        source_doc_id: String
        source_height: Int
        window_start: DateTime
        window_end: DateTime
        count: Int
        sum: Int
        avg: Float
        min: Int
        max: Int
    }
"#;

fn seed_integer_series() -> AddDoc {
    AddDoc {
        collection: "Metric".into(),
        doc_map: Some(json!({
            "label": "cpu",
            "ts": "2020-01-01T00:00:00Z",
            "value": i64::MAX,
        })),
        ..Default::default()
    }
}

fn append_sample(millis: u16, value: i64) -> Request {
    Request {
        request: format!(
            r#"mutation {{
                update_Metric(filter: {{label: {{_eq: "cpu"}}}},
                    input: {{ts: "2020-01-01T00:00:00.{millis:03}Z", value: {value}}}) {{
                    value
                }}
            }}"#
        )
        .into(),
        expected_data: json!({ "update_Metric": [{ "value": value }] }),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.downsample.refresh.commit_prefix")]
fn a_reverse_bucket_history_is_refused_before_publication() {
    let backfill = || AddView {
        query: METRIC_QUERY.into(),
        sdl: ROLLUP_SDL.into(),
        expected_error: Some(
            "downsample source 'Metric' moves back to an earlier window at commit height 2".into(),
        ),
        ..Default::default()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: METRIC_SDL.into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Metric".into(),
                doc_map: Some(json!({
                    "label":"cpu", "ts":"2020-01-01T00:00:01.250Z", "value":8
                })),
                ..Default::default()
            }
            .into(),
            append_sample(250, 3).into(),
            backfill().into(),
            // A failed attempt must not leave a half-populated view or cursor.
            backfill().into(),
            Request {
                request: "{ Metric { label value } }".into(),
                expected_data: json!({"Metric":[{"label":"cpu","value":3}]}),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.downsample.sum.integer_window")]
fn integer_window_sum_is_exact_after_an_out_of_range_prefix() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: METRIC_SDL.into(),
                ..Default::default()
            }
            .into(),
            seed_integer_series().into(),
            // AddView backfills the already-closed window in commit order.
            append_sample(250, 2).into(),
            append_sample(500, -i64::MAX).into(),
            AddView {
                query: METRIC_QUERY.into(),
                sdl: ROLLUP_SDL.into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { MetricRollup { count sum } }".into(),
                expected_data: json!({ "MetricRollup": [{ "count": 3, "sum": 2 }] }),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.downsample.sum.integer_window")]
fn wide_integer_window_sum_is_stored_only_by_a_float_target() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: METRIC_SDL.into(),
                ..Default::default()
            }
            .into(),
            seed_integer_series().into(),
            append_sample(250, 2049).into(),
            AddView {
                query: METRIC_QUERY.into(),
                sdl: ROLLUP_SDL
                    .replace("MetricRollup", "FloatRollup")
                    .replace("sum: Int", "sum: Float")
                    .into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { FloatRollup { count sum } }".into(),
                expected_data: json!({
                    "FloatRollup": [{ "count": 2, "sum": (1_u64 << 63) as f64 + 2048.0 }]
                }),
                ..Default::default()
            }
            .into(),
            AddView {
                query: METRIC_QUERY.into(),
                sdl: ROLLUP_SDL.into(),
                expected_error: Some(
                    "downsample field 'MetricRollup.sum' can not store floating-point values"
                        .into(),
                ),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}
