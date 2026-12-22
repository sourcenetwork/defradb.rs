//! A truncated view serves a new, empty generation until a build completes;
//! a build that fails keeps serving what the view served.

use integration_test::actions::{
    AddCollection, AddDoc, AddView, DeleteCollection, RefreshViews, Request, Truncate,
};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn source(value: i64) -> Vec<integration_test::actions::Actions> {
    vec![
        AddCollection {
            sdl: "type Source { value: Int }".into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Source".into(),
            doc_map: Some(json!({"value": value})),
            ..Default::default()
        }
        .into(),
        AddView {
            query: "Source { value }".into(),
            sdl: "type Output { value: Int }".into(),
            ..Default::default()
        }
        .into(),
    ]
}

fn output(rows: serde_json::Value) -> Request {
    Request {
        request: "query { Output(order: {value: ASC}) { value } }".into(),
        expected_data: json!({ "Output": rows }),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.view.truncate.view")]
fn a_truncated_view_is_empty_until_refreshed() {
    let mut actions = source(7);
    actions.extend([
        Truncate {
            collection: "Output".into(),
            ..Default::default()
        }
        .into(),
        output(json!([])).into(),
        AddDoc {
            collection: "Source".into(),
            doc_map: Some(json!({"value": 9})),
            ..Default::default()
        }
        .into(),
        output(json!([])).into(),
        RefreshViews {
            collection_name: Some("Output".into()),
            ..Default::default()
        }
        .into(),
        output(json!([{"value": 7}, {"value": 9}])).into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: actions.into_iter().map(Into::into).collect(),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.truncate.view")]
#[mantra_macros::req_test("defra.view.generation.failed_build")]
fn a_failed_build_leaves_a_truncated_view_empty() {
    let mut actions = source(7);
    actions.extend([
        Truncate {
            collection: "Output".into(),
            ..Default::default()
        }
        .into(),
        Truncate {
            collection: "Source".into(),
            ..Default::default()
        }
        .into(),
        DeleteCollection {
            names: vec!["Source".into()],
            ..Default::default()
        }
        .into(),
        RefreshViews {
            collection_name: Some("Output".into()),
            expected_error: Some(
                "failed to execute view query: collection not found: Source".into(),
            ),
            ..Default::default()
        }
        .into(),
        output(json!([])).into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: actions.into_iter().map(Into::into).collect(),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.generation")]
#[mantra_macros::req_test("defra.view.generation.failed_build")]
fn a_failed_refresh_keeps_serving_the_previous_build() {
    let mut actions = source(7);
    actions.extend([
        RefreshViews {
            collection_name: Some("Output".into()),
            ..Default::default()
        }
        .into(),
        Truncate {
            collection: "Source".into(),
            ..Default::default()
        }
        .into(),
        DeleteCollection {
            names: vec!["Source".into()],
            ..Default::default()
        }
        .into(),
        RefreshViews {
            collection_name: Some("Output".into()),
            expected_error: Some(
                "failed to execute view query: collection not found: Source".into(),
            ),
            ..Default::default()
        }
        .into(),
        output(json!([{"value": 7}])).into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: actions.into_iter().map(Into::into).collect(),
        ..Default::default()
    }
    .execute();
}
