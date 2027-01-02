//! Integer totals and completion of chained downsample windows.

use integration_test::actions::{Actions, AddCollection, AddDoc, AddView, Request, UpdateDoc};
use integration_test::m;
use integration_test::scenario::{captures, Common, Eventually, Text};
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

// Each possible measure has a distinct value in an already closed window.
fn raw_reading() -> Vec<Actions> {
    vec![
        AddCollection {
            sdl: "type Metric { ts: DateTime label: String value: Int watts: Int amps: Int }".into(),
            ..Default::default()
        }.into(),
        AddDoc {
            collection: "Metric".into(),
            doc_map: Some(json!({"ts":"2020-01-01T00:00:00Z", "label":"cpu", "value":3, "watts":11, "amps":5})),
            ..Default::default()
        }.into(),
    ]
}

fn raw_rollup(target: &str, fields: &str) -> AddView {
    AddView {
        query: format!("Metric {{ ts label {fields} }}").into(),
        sdl: ROLLUP_SDL.replace("MetricRollup", target).into(),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.downsample.raw_measure")]
fn value_wins_in_either_selection_order() {
    let mut actions = raw_reading();
    for (target, fields) in [("ValueFirst", "value amps"), ("ValueLast", "amps value")] {
        actions.push(raw_rollup(target, fields).into());
    }
    actions.push(
        Request {
            request: "{ ValueFirst { sum } ValueLast { sum } }".into(),
            expected_data: json!({"ValueFirst":[{"sum":3}], "ValueLast":[{"sum":3}]}),
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.downsample.raw_measure")]
fn a_passthrough_field_is_not_a_measure() {
    let mut actions = raw_reading();
    actions.extend([
        AddView {
            sdl: ROLLUP_SDL
                .replace("MetricRollup", "Power")
                .replace("label: String", "")
                .into(),
            query: "Metric { ts label watts }".into(),
            ..Default::default()
        }
        .into(),
        AddView {
            query: "Metric { ts value amps }".into(),
            sdl: ROLLUP_SDL.replace("label: String", "value: Int").into(),
            ..Default::default()
        }
        .into(),
        Request {
            request: "{ Power { sum } MetricRollup { value sum } }".into(),
            expected_data: json!({"Power":[{"sum":11}], "MetricRollup":[{"value":3,"sum":5}]}),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.downsample.raw_measure")]
fn a_missing_or_ambiguous_measure_is_refused() {
    let mut actions = raw_reading();
    for view in [
        raw_rollup("MetricRollup", ""),
        raw_rollup("MetricRollup", "watts amps"),
        AddView {
            query: "Metric { ts value }".into(),
            sdl: ROLLUP_SDL.replace("label: String", "value: Int").into(),
            ..Default::default()
        },
    ] {
        actions.push(
            AddView {
                expected_error: Some(
                    "downsample source 'Metric' must select exactly one numeric measure field"
                        .into(),
                ),
                ..view
            }
            .into(),
        );
    }
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

// Bootstrap just the first child. Even with a timestamp far in the past
// the parent cannot decide whether another child is on its way.
fn chain(next_time: &str) -> Vec<Actions> {
    vec![
        AddCollection { sdl: METRIC_SDL.into(), ..Default::default() }.into(),
        AddDoc {
            collection: "Metric".into(),
            doc_map: Some(json!({"label":"cpu", "ts":"2020-01-01T00:00:00.250Z", "value":5})),
            common: Common { capture: captures([("metric", "/docID")]), ..Default::default() },
            ..Default::default()
        }.into(),
        AddView { query: METRIC_QUERY.into(), sdl: ROLLUP_SDL.into(), ..Default::default() }.into(),
        AddView {
            query: "MetricRollup { label source_doc_id source_height window_start window_end count sum avg min max }".into(),
            sdl: ROLLUP_SDL.replace("MetricRollup", "ParentRollup")
                .replace("1000ms", "2s").replace("\"ts\"", "\"window_start\"").into(),
            ..Default::default()
        }.into(),
        Request {
            request: "{ ParentRollup { sum } }".into(),
            expected_data: json!({"ParentRollup":[]}),
            ..Default::default()
        }.into(),
        UpdateDoc {
            collection: "Metric".into(),
            doc_id: Text::reference("metric"),
            doc_map: json!({"ts":next_time, "value":9}),
            ..Default::default()
        }.into(),
    ]
}

fn latest(parent: serde_json::Value) -> Actions {
    Request {
        request: "{ ParentRollup { count sum source_height window_start window_end } }".into(),
        expected_data: json!({"ParentRollup":[parent]}),
        common: Common {
            eventually: Some(Eventually {
                timeout_millis: Some(15_000),
                ..Default::default()
            }),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.downsample.refresh.sparse")]
fn a_later_child_closes_a_sparse_parent() {
    let mut actions = chain("2020-01-01T00:00:03.250Z");
    actions.push(latest(json!({
        "count":1, "sum":9, "source_height":2,
        "window_start":"2020-01-01T00:00:02Z", "window_end":"2020-01-01T00:00:04Z"
    })));
    // Both windows update the same document. Inspect its history instead
    // of racing the short time for which the first one was current.
    actions.push(
        Request {
            request: "{ ParentRollup { _docID } }".into(),
            common: Common {
                capture: captures([("parent", "/data/ParentRollup/0/_docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    );
    actions.push(Request {
        request: Text::concat([
            Text::from(r#"{ _commits(docID: [""#), Text::reference("parent"),
            Text::from(r#""], filter: {fieldName: {_eq: "_C"}}, order: {height: ASC}) { height cid } }"#),
        ]),
        expected_data: json!({"_commits":[{"height":1,"cid":m::cid()}, {"height":2,"cid":m::cid()}]}),
        common: Common {
            capture: captures([("first", "/data/_commits/0/cid")]),
            compare: Some(true),
            ..Default::default()
        },
        ..Default::default()
    }.into());
    actions.push(
        Request {
            request: Text::concat([
                Text::from(r#"{ ParentRollup(cid: [""#),
                Text::reference("first"),
                Text::from(r#""]) { count sum source_height window_start window_end } }"#),
            ]),
            expected_data: json!({"ParentRollup":[{
                "count":1, "sum":5, "source_height":1,
                "window_start":"2020-01-01T00:00:00Z", "window_end":"2020-01-01T00:00:02Z"
            }]}),
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.downsample.refresh.sparse")]
fn a_delayed_child_completes_its_own_parent() {
    let mut actions = chain("2020-01-01T00:00:01.250Z");
    actions.push(latest(json!({
        "count":2, "sum":14, "source_height":2,
        "window_start":"2020-01-01T00:00:00Z", "window_end":"2020-01-01T00:00:02Z"
    })));
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.downsample.refresh.sparse")]
fn an_unfinished_tail_keeps_its_first_child() {
    let mut actions = chain("2020-01-01T00:00:02.250Z");
    // The second CPU child closes [0,2) but belongs to [2,4). A later
    // reading on a different series cannot close either series' tail.
    actions.push(
        AddDoc {
            collection: "Metric".into(),
            doc_map: Some(json!({"label":"memory", "ts":"2020-01-01T00:00:04.250Z", "value":30})),
            ..Default::default()
        }
        .into(),
    );
    actions.push(latest(json!({
        "count":1, "sum":5, "source_height":1,
        "window_start":"2020-01-01T00:00:00Z", "window_end":"2020-01-01T00:00:02Z"
    })));
    actions.push(
        UpdateDoc {
            collection: "Metric".into(),
            doc_id: Text::reference("metric"),
            doc_map: json!({"ts":"2020-01-01T00:00:03.250Z", "value":11}),
            ..Default::default()
        }
        .into(),
    );
    actions.push(latest(json!({
        "count":2, "sum":20, "source_height":3,
        "window_start":"2020-01-01T00:00:02Z", "window_end":"2020-01-01T00:00:04Z"
    })));
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

const EARLIEST_SAMPLE: &str = "1677-09-21T00:12:43.145224193Z";
const START_ERROR: &str = "downsample window start is outside the signed nanosecond range";

fn reading_at(ts: &str, label: &str) -> AddDoc {
    AddDoc {
        collection: "Metric".into(),
        doc_map: Some(json!({"label": label, "ts": ts, "value": 7})),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.downsample.window_start.range")]
fn an_unrepresentable_window_start_refuses_the_source_write() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
            AddCollection {
                sdl: METRIC_SDL.into(),
                ..Default::default()
            }
            .into(),
            AddView {
                query: METRIC_QUERY.into(),
                sdl: ROLLUP_SDL.into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                expected_error: Some(START_ERROR.into()),
                ..reading_at(EARLIEST_SAMPLE, "early")
            }
            .into(),
            Request {
                request: "{ Metric { label } MetricRollup { sum } }".into(),
                expected_data: json!({"Metric": [], "MetricRollup": []}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.downsample.window_start.range")]
fn an_unrepresentable_window_start_refuses_backfill() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
            AddCollection {
                sdl: METRIC_SDL.into(),
                ..Default::default()
            }
            .into(),
            reading_at(EARLIEST_SAMPLE, "early").into(),
            AddView {
                query: METRIC_QUERY.into(),
                sdl: ROLLUP_SDL.into(),
                expected_error: Some(START_ERROR.into()),
                ..Default::default()
            }
            .into(),
            Request {
                request: "{ Metric { label value } }".into(),
                expected_data: json!({"Metric": [{"label": "early", "value": 7}]}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.downsample.window_start.range")]
fn pre_epoch_samples_use_the_preceding_second() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
            AddCollection { sdl: METRIC_SDL.into(), ..Default::default() }.into(),
            reading_at("1677-09-21T00:12:44Z", "first").into(),
            reading_at("1969-12-31T23:59:59.999999999Z", "last").into(),
            AddView { query: METRIC_QUERY.into(), sdl: ROLLUP_SDL.into(), ..Default::default() }.into(),
            Request {
                request: "{ MetricRollup(order: {label: ASC}) { label window_start window_end } }".into(),
                expected_data: json!({"MetricRollup": [
                    {"label":"first", "window_start":"1677-09-21T00:12:44Z", "window_end":"1677-09-21T00:12:45Z"},
                    {"label":"last", "window_start":"1969-12-31T23:59:59Z", "window_end":"1970-01-01T00:00:00Z"}
                ]}),
                ..Default::default()
            }.into(),
        ],
        ..Default::default()
    }.execute();
}

#[test]
#[mantra_macros::req_test("defra.downsample.series.removal")]
fn truncating_rollups_allows_a_new_owner_for_the_same_series() {
    use integration_test::actions::{shared::Filter, Truncate};

    let mut actions = vec![
        AddCollection {
            sdl: METRIC_SDL.into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Metric".into(),
            doc_map: Some(json!({"label":"cpu","ts":"2020-01-01T00:00:00.250Z","value":7})),
            ..Default::default()
        }
        .into(),
        AddView {
            query: METRIC_QUERY.into(),
            sdl: ROLLUP_SDL.into(),
            ..Default::default()
        }
        .into(),
    ];
    // Changing only a passthrough field keeps the series and sample fixed
    // but forces a different genesis when the deleted summary is rebuilt.
    for (label, filtered) in [("second", true), ("third", false)] {
        actions.push(
            Request {
                request: format!(
                    r#"mutation {{ update_Metric(input: {{label: "{label}"}}) {{ label }} }}"#
                )
                .into(),
                expected_data: json!({"update_Metric":[{"label":label}]}),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            Truncate {
                collection: "MetricRollup".into(),
                filter: filtered.then(|| Filter {
                    kind: "map".into(),
                    value: Some(json!({"label":{"_eq":"cpu"}})),
                }),
                ..Default::default()
            }
            .into(),
        );
        actions.push(Request {
            request: "query { MetricRollup { label count sum source_height } }".into(),
            expected_data: json!({"MetricRollup":[{"label":label,"count":1,"sum":7,"source_height":1}]}),
            common: Common {
                eventually: Some(Eventually { timeout_millis: Some(15_000), ..Default::default() }),
                ..Default::default()
            },
            ..Default::default()
        }.into());
    }
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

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
