//! A truncated view serves a new, empty generation until a build completes;
//! a build that fails keeps serving what the view served.

use integration_test::actions::{
    AddCollection, AddDoc, AddView, GetCollections, PatchCollection, RefreshViews, Request,
    SetActiveCollectionVersion, Truncate,
};
use integration_test::failing_view_build;
use integration_test::scenario::{captures, Common, Text};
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
        failing_view_build::add_lens("value"),
        AddView {
            query: "Source { value }".into(),
            sdl: "type Output { value: Int }".into(),
            transform_cid: failing_view_build::transform(),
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
        AddDoc {
            collection: "Source".into(),
            doc_map: Some(json!({})),
            ..Default::default()
        }
        .into(),
        RefreshViews {
            collection_name: Some("Output".into()),
            expected_error: Some(failing_view_build::BUILD_ERROR.into()),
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
        AddDoc {
            collection: "Source".into(),
            doc_map: Some(json!({})),
            ..Default::default()
        }
        .into(),
        RefreshViews {
            collection_name: Some("Output".into()),
            expected_error: Some(failing_view_build::BUILD_ERROR.into()),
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

/// Activating the definition a truncated view already has active builds it
/// again; a patch of another collection does not.
#[test]
#[mantra_macros::req_test("defra.view.truncate.view")]
#[mantra_macros::req_test("defra.view.generation.activation")]
fn activating_a_truncated_views_active_definition_builds_it() {
    let mut actions = source(7);
    actions.extend([
        GetCollections {
            collection_name: Some("Output".into()),
            filtered: true,
            common: Common {
                capture: captures([("definition", "/collections/0/VersionID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        output(json!([{"value": 7}])).into(),
        Truncate {
            collection: "Output".into(),
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: r#"[{"op": "add", "path": "/Source/Fields/-",
                "value": {"Name": "note", "Kind": "String"}}]"#
                .into(),
            ..Default::default()
        }
        .into(),
        output(json!([])).into(),
        SetActiveCollectionVersion {
            version_id: Text::reference("definition"),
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
