//! The three local view settings changed by patch: local, never a new
//! version, and refused when invalid.

use integration_test::actions::{
    AddCollection, AddDoc, AddView, GetCollections, PatchCollection, Request, Truncate,
};
use integration_test::m;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn user() -> AddCollection {
    AddCollection {
        sdl: "type User { name: String }".into(),
        ..Default::default()
    }
}

fn user_view() -> AddView {
    AddView {
        query: "User { name }".into(),
        sdl: "type UserView { name: String }".into(),
        ..Default::default()
    }
}

fn replace(path: &str, value: &str, expected_error: Option<&str>) -> PatchCollection {
    PatchCollection {
        patch: format!(r#"[{{"op": "replace", "path": "{path}", "value": "{value}"}}]"#).into(),
        expected_error: expected_error.map(str::to_string),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.view.settings.set")]
#[mantra_macros::req_test("defra.view.settings.local")]
fn a_patched_setting_keeps_the_version() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            user().into(),
            user_view().into(),
            GetCollections {
                collection_name: Some("UserView".into()),
                expected_data: json!({"collections": [m::object(json!({
                    "VersionID": m::same("version"),
                }))]}),
                ..Default::default()
            }
            .into(),
            replace("/UserView/ViewHeadMerge", "ReExecute", None).into(),
            replace("/UserView/ViewSourceRetention", "PreserveHistory", None).into(),
            replace("/UserView/ViewSourceRetention", "PreserveHistory", None).into(),
            GetCollections {
                collection_name: Some("UserView".into()),
                get_inactive: Some(true),
                expected_data: json!({"collections": [m::object(json!({
                    "VersionID": m::same("version"),
                    "ViewHeadMerge": "ReExecute",
                    "ViewSourceRetention": "PreserveHistory",
                }))]}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

fn patch_refused(path: &str, value: &str, error: &str) {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            user().into(),
            user_view().into(),
            replace(path, value, Some(error)).into(),
            GetCollections {
                collection_name: Some("UserView".into()),
                expected_data: json!({"collections": [m::object(json!({
                    "ViewStorage": "Dagless",
                    "ViewHeadMerge": "Off",
                    "ViewSourceRetention": "NoHistory",
                }))]}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.settings.patch_refusals")]
fn an_unknown_storage_value_is_refused() {
    patch_refused(
        "/UserView/ViewStorage",
        "Cached",
        "invalid patch: ViewStorage 'Cached' is not one of Dagless, OnDemand, Materialized",
    );
}

#[test]
#[mantra_macros::req_test("defra.view.settings.patch_refusals")]
fn an_unknown_head_merge_value_is_refused() {
    patch_refused(
        "/UserView/ViewHeadMerge",
        "Always",
        "invalid patch: ViewHeadMerge 'Always' is not one of Off, ReExecute",
    );
}

#[test]
#[mantra_macros::req_test("defra.view.settings.patch_refusals")]
fn an_unknown_source_retention_value_is_refused() {
    patch_refused(
        "/UserView/ViewSourceRetention",
        "All",
        "invalid patch: ViewSourceRetention 'All' is not one of PreserveHistory, NoHistory",
    );
}

#[test]
#[mantra_macros::req_test("defra.view.settings.patch_refusals")]
fn a_collection_refuses_view_storage_and_view_only_settings() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            user().into(),
            replace(
                "/User/ViewStorage",
                "OnDemand",
                Some("non-materialized collections are not supported. Collection: User"),
            )
            .into(),
            replace(
                "/User/ViewStorage",
                "Dagless",
                Some("invalid patch: ViewStorage is only allowed on a view. Collection: User"),
            )
            .into(),
            replace(
                "/User/ViewHeadMerge",
                "ReExecute",
                Some("invalid patch: ViewHeadMerge is only allowed on a view. Collection: User"),
            )
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.settings.storage.wire")]
fn is_materialized_is_an_unknown_field() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            user().into(),
            user_view().into(),
            PatchCollection {
                patch: r#"[{"op": "replace", "path": "/UserView/IsMaterialized", "value": false}]"#
                    .into(),
                expected_error: Some("IsMaterialized".into()),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.settings.storage.change")]
#[mantra_macros::req_test("defra.view.settings.storage.on_demand")]
fn a_truncated_view_patched_to_on_demand_runs_live_at_once() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            user().into(),
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({"name": "Ada"})),
                ..Default::default()
            }
            .into(),
            user_view().into(),
            Truncate {
                collection: "UserView".into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { UserView { name } }".into(),
                expected_data: json!({"UserView": []}),
                ..Default::default()
            }
            .into(),
            replace("/UserView/ViewStorage", "OnDemand", None).into(),
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({"name": "Bea"})),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { UserView(order: {name: ASC}) { name } }".into(),
                expected_data: json!({"UserView": [{"name": "Ada"}, {"name": "Bea"}]}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.settings.storage.change")]
#[mantra_macros::req_test("defra.view.generation")]
fn a_view_patched_back_from_on_demand_is_built_again() {
    let add = |name: &str| AddDoc {
        collection: "User".into(),
        doc_map: Some(json!({"name": name})),
        ..Default::default()
    };
    let read = |names: &[&str]| Request {
        request: "query { UserView(order: {name: ASC}) { name } }".into(),
        expected_data: json!({
            "UserView": names.iter().map(|name| json!({"name": name})).collect::<Vec<_>>()
        }),
        ..Default::default()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            user().into(),
            add("Ada").into(),
            user_view().into(),
            replace("/UserView/ViewStorage", "OnDemand", None).into(),
            add("Bea").into(),
            read(&["Ada", "Bea"]).into(),
            replace("/UserView/ViewStorage", "Materialized", None).into(),
            read(&["Ada", "Bea"]).into(),
        ],
        ..Default::default()
    }
    .execute();
}
