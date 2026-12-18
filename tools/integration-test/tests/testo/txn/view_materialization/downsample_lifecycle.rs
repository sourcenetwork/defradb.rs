use integration_test::actions::shared::{IndexField, IndexSpec};
use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddView, NewIndex, PatchCollection, Request, TxnBegin,
    TxnCommit, UpdateDoc,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

fn sample(txn: Option<usize>) -> AddDoc {
    AddDoc {
        txn,
        collection: "Metric".into(),
        doc_map: Some(json!({"ts": "2020-01-01T00:00:00.100Z", "value": 7})),
        common: Common {
            capture: captures([("sample", "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn begin(with_sample: bool) -> Vec<Actions> {
    let mut actions = vec![AddCollection {
        sdl: "type Metric { ts: DateTime value: Int }".into(),
        ..Default::default()
    }
    .into()];
    if with_sample {
        actions.push(sample(None).into());
    }
    actions.push(TxnBegin::default().into());
    actions.push(
        AddView {
            txn: Some(0),
            query: "Metric { ts value }".into(),
            sdl: r#"type Rollup @downsample(interval: "1s", timeField: "ts") {
            source_doc_id: String source_height: Int
            window_start: DateTime window_end: DateTime count: Int sum: Int
        }"#
            .into(),
            ..Default::default()
        }
        .into(),
    );
    actions
}

fn patch(value: &str) -> PatchCollection {
    PatchCollection {
        txn: Some(0),
        patch: value.into(),
        ..Default::default()
    }
}

fn update(document: Value) -> UpdateDoc {
    UpdateDoc {
        txn: Some(0),
        collection: "Metric".into(),
        doc_id: Text::reference("sample"),
        doc_map: document,
        ..Default::default()
    }
}

fn run(id: &'static str, mut actions: Vec<Actions>, value: i64) {
    actions.push(
        TxnCommit {
            txn: 0,
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        Request {
            request: "{ Metric { value } }".into(),
            expected_data: json!({"Metric": [{"value": value}]}),
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        id,
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: actions.into_iter().map(Into::into).collect(),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.downsample_lifecycle")]
fn patching_a_downsample_off_stops_checking_source_writes() {
    let mut actions = begin(true);
    actions.push(patch(r#"[{"op":"remove","path":"/Rollup/DownsampleInterval"},{"op":"remove","path":"/Rollup/DownsampleTimeField"},{"op":"add","path":"/Rollup/Fields/-","value":{"Name":"extra","Kind":"String"}}]"#).into());
    actions.push(update(json!({"value": 9})).into());
    run(integration_test::scenario_id!(), actions, 9);
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.downsample_lifecycle")]
fn patching_a_downsample_back_on_checks_source_writes() {
    let mut actions = begin(true);
    actions.push(patch(r#"[{"op":"remove","path":"/Rollup/DownsampleInterval"},{"op":"remove","path":"/Rollup/DownsampleTimeField"}]"#).into());
    actions.push(patch(r#"[{"op":"add","path":"/Rollup/DownsampleInterval","value":"1s"},{"op":"add","path":"/Rollup/DownsampleTimeField","value":"ts"}]"#).into());
    actions.push(
        UpdateDoc {
            expected_error: Some(
                "downsample source 'Metric': 'ts' and 'value' must be updated together".into(),
            ),
            ..update(json!({"value": 9}))
        }
        .into(),
    );
    run(integration_test::scenario_id!(), actions, 7);
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.downsample_lifecycle")]
fn deleting_a_staged_downsample_stops_checking_source_writes() {
    let mut actions = begin(false);
    actions.push(patch(r#"[{"op":"remove","path":"/Rollup"}]"#).into());
    actions.push(sample(Some(0)).into());
    actions.push(update(json!({"value": 9})).into());
    run(integration_test::scenario_id!(), actions, 9);
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.downsample_lifecycle")]
fn deleting_a_renamed_staged_downsample_stops_checking_source_writes() {
    let mut actions = begin(false);
    actions.push(patch(r#"[{"op":"replace","path":"/Rollup/IsPlaceholder","value":true}]"#).into());
    actions.push(
        patch(
            r#"[{"op":"replace","path":"/Rollup/Name","value":"Shifted"},{"op":"replace","path":"/Rollup/IsPlaceholder","value":false}]"#,
        )
        .into(),
    );
    actions.push(patch(r#"[{"op":"remove","path":"/Rollup"}]"#).into());
    actions.push(sample(Some(0)).into());
    actions.push(update(json!({"value": 9})).into());
    run(integration_test::scenario_id!(), actions, 9);
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.downsample_lifecycle")]
fn deactivating_a_staged_downsample_stops_checking_source_writes() {
    let mut actions = begin(false);
    actions.push(patch(r#"[{"op":"replace","path":"/Rollup/IsActive","value":false}]"#).into());
    actions.push(sample(Some(0)).into());
    actions.push(update(json!({"value": 9})).into());
    run(integration_test::scenario_id!(), actions, 9);
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.downsample_lifecycle")]
fn uncaching_a_staged_downsample_keeps_checking_source_writes() {
    let mut actions = begin(true);
    actions.push(
        NewIndex {
            txn: Some(0),
            collection: "Rollup".into(),
            index: IndexSpec {
                name: "rollup_sum".into(),
                fields: vec![IndexField {
                    name: "sum".into(),
                    descending: false,
                }],
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        UpdateDoc {
            expected_error: Some("late data is not accepted for downsample source 'Metric'".into()),
            ..update(json!({"ts": "2020-01-01T00:00:00.200Z", "value": 9}))
        }
        .into(),
    );
    run(integration_test::scenario_id!(), actions, 7);
}
