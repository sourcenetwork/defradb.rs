//! A node refreshes its `@downsample` views itself (`defra.downsample.refresh.background`):
//! the background job rests while no collection declares an interval, and a
//! view that declares one after an idle period is still refreshed without
//! `RefreshViews`.

use integration_test::actions::{AddCollection, AddDoc, AddView, Request, Wait};
use integration_test::scenario::{Common, Eventually};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

/// Go has no `@downsample`.
const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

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

#[test]
#[mantra_macros::req_test("defra.downsample.refresh.background")]
fn a_downsample_view_added_after_an_idle_period_refreshes_on_its_own() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type Metric { label: String  ts: DateTime  value: Int }".into(),
                ..Default::default()
            }
            .into(),
            // No collection downsamples yet: the job rests on the collection
            // map instead of ticking.
            Wait {
                millis: Some(300),
                ..Default::default()
            }
            .into(),
            AddView {
                query: "Metric { label ts value }".into(),
                sdl: ROLLUP_SDL.into(),
                ..Default::default()
            }
            .into(),
            // A window that closed long ago, written after the view was
            // added: only the background job can fill it.
            AddDoc {
                collection: "Metric".into(),
                doc_map: Some(json!({ "label": "cpu", "ts": "2020-01-01T00:00:00Z", "value": 7 })),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { MetricRollup { count sum } }".into(),
                expected_data: json!({ "MetricRollup": [{ "count": 1, "sum": 7 }] }),
                common: Common {
                    eventually: Some(Eventually {
                        timeout_millis: Some(15_000),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}
