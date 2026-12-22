//! Ported from tests/integration/collection/refresh/list_actions_test.go at defradb 137dc624052b.
//! License: AGPL-3.0-only OR LicenseRef-BSL-tests. Copyright 2026 Democratized Data Foundation.

use integration_test::actions::shared::ExpectedAction;
use integration_test::actions::{
    AddCollection, AddDoc, AddView, DeleteCollection, GetCollections, ListActions, PatchCollection,
    ReceiveCollectionVersion, RefreshViews, Request,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::{failing_view_build, m, ClientType};
use serde_json::json;
use testo::prelude::IntoAsync;

const VIEW: &str = "bafyreiex5xc3do2a42ymbt7tscfx7ifsdmgwkty6dbnfnktyiplqgeap4q";

#[test]
#[mantra_macros::req_test("go.collection.refresh_actions")]
fn patching_a_view_allows_refreshing_the_new_version() {
    // Go's collection-wide action claim blocks the replacement until the old refresh returns.
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![
            AddCollection {
                sdl: "type Users { name: String }".into(),
                ..Default::default()
            }
            .into(),
            AddView {
                query: "Users { name }".into(),
                sdl: "type UserView @storage(mode: Materialized) { name: String }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({"name": "Ada"})),
                ..Default::default()
            }
            .into(),
            ListActions {
                after_action: Some(ExpectedAction {
                    collection_id: VIEW.into(),
                    action: 2,
                    status: 1,
                }),
                ..Default::default()
            }
            .into(),
            RefreshViews {
                expected_error: Some(format!("collection not found. collection version: {VIEW}")),
                ..Default::default()
            }
            .into_async(),
            ListActions {
                before_release: vec![
                    PatchCollection {
                        patch: r#"[{"op":"add","path":"/UserView/Fields/-","value":{"Name":"email","Kind":"String"}}]"#.into(),
                        ..Default::default()
                    }
                    .into(),
                    RefreshViews::default().into(),
                    Request {
                        request: "query { UserView { name } }".into(),
                        expected_data: json!({"UserView": [{"name":"Ada"}]}),
                        ..Default::default()
                    }
                    .into(),
                ],
                ..Default::default()
            }
            .into_async(),
            ListActions {
                expected_data: json!({"actions": []}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.collection.refresh_actions")]
fn patching_a_view_query_in_place_retires_the_running_refresh() {
    let empty = ListActions {
        expected_data: json!({"actions": []}),
        ..Default::default()
    };
    let view_row = |name: &str| Request {
        request: "query { UserView { name } }".into(),
        expected_data: json!({"UserView": [{"name": name}]}),
        ..Default::default()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![
            AddCollection {
                sdl: "type Users { name: String }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({"name": "Ada"})),
                ..Default::default()
            }
            .into(),
            AddView {
                query: "Users { name }".into(),
                sdl: "type UserView @storage(mode: Materialized) { name: String }".into(),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Authors { name: String }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Authors".into(),
                doc_map: Some(json!({"name": "Grace"})),
                ..Default::default()
            }
            .into(),
            view_row("Ada").into(),
            ListActions {
                after_action: Some(ExpectedAction {
                    collection_id: VIEW.into(),
                    action: 2,
                    status: 1,
                }),
                ..Default::default()
            }
            .into(),
            RefreshViews {
                expected_error: Some(format!("collection not found. collection version: {VIEW}")),
                ..Default::default()
            }
            .into_async(),
            ListActions {
                expected_data: json!({"actions": [m::object(json!({
                    "CollectionID": VIEW, "Action": 2, "Status": 1, "Subject": m::cid()
                }))]}),
                before_release: vec![
                    PatchCollection {
                        patch: r#"[
                            {"op":"replace","path":"/UserView/IsActive","value":true},
                            {"op":"replace","path":"/UserView/Query/Query",
                             "value":{"Name":"Authors","Fields":[{"Name":"name"}]}}
                        ]"#
                        .into(),
                        ..Default::default()
                    }
                    .into(),
                    GetCollections {
                        collection_name: Some("UserView".into()),
                        filtered: true,
                        expected_data: json!({"collections": [m::object(json!({
                            "CollectionID": VIEW, "VersionID": VIEW, "IsActive": true
                        }))]}),
                        ..Default::default()
                    }
                    .into(),
                    empty.clone().into(),
                    view_row("Ada").into(),
                    RefreshViews::default().into(),
                    empty.clone().into(),
                    view_row("Grace").into(),
                ],
                ..Default::default()
            }
            .into_async(),
            empty.into(),
            view_row("Grace").into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.collection.refresh_actions")]
fn patching_an_inactive_sibling_retires_the_active_refresh() {
    let empty = ListActions {
        expected_data: json!({"actions": []}),
        ..Default::default()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![
            AddCollection {
                sdl: "type Users { name: String }".into(),
                ..Default::default()
            }.into(),
            AddView {
                query: "Users { name }".into(),
                sdl: "type UserView @storage(mode: Materialized) { name: String }".into(),
                ..Default::default()
            }.into(),
            PatchCollection {
                patch: r#"[{"op":"add","path":"/UserView/Fields/-","value":{"Name":"note","Kind":"String"}}]"#.into(),
                ..Default::default()
            }.into(),
            GetCollections {
                collection_name: Some("UserView".into()),
                filtered: true,
                common: Common {
                    capture: captures([("running", "/collections/0/VersionID")]),
                    ..Default::default()
                },
                ..Default::default()
            }.into(),
            ListActions {
                after_action: Some(ExpectedAction {
                    collection_id: VIEW.into(), action: 2, status: 1,
                }),
                ..Default::default()
            }.into(),
            RefreshViews {
                // The displaced version selected note, which its sibling never had.
                expected_error: Some(r#"Cannot query field "note" on type "UserView"."#.into()),
                ..Default::default()
            }.into_async(),
            ListActions {
                before_release: vec![
                    // VIEW now names the inactive original, not the running refresh's version.
                    // Activating a version derived from that inactive sibling retires the
                    // running refresh for the displaced version.
                    PatchCollection {
                        patch: Text::concat([
                            Text::from(format!(
                                r#"[{{"op":"add","path":"/{VIEW}/Fields/-","value":{{"Name":"label","Kind":"String"}}}},{{"op":"replace","path":"/{VIEW}/IsActive","value":true}},{{"op":"replace","path":"/"#
                            )),
                            Text::reference("running"),
                            Text::from(r#"/IsActive","value":false}]"#),
                        ]),
                        ..Default::default()
                    }.into(),
                    empty.clone().into(),
                ],
                ..Default::default()
            }.into_async(),
            empty.into(),
        ],
        ..Default::default()
    }.execute();
}

#[test]
#[mantra_macros::req_test("go.collection.refresh_actions")]
fn deleting_the_active_view_by_name_retires_its_refresh_with_a_document_sibling() {
    let empty = ListActions {
        expected_data: json!({"actions": []}),
        ..Default::default()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![
            AddCollection {
                sdl: "type Users { name: String }".into(),
                ..Default::default()
            }
            .into(),
            AddView {
                query: "Users { name }".into(),
                sdl: "type UserView @storage(mode: Materialized) { name: String }".into(),
                ..Default::default()
            }
            .into(),
            ReceiveCollectionVersion {
                parent: VIEW.into(),
                common: Common {
                    capture: captures([("document", "/versionID")]),
                    ..Default::default()
                },
            }
            .into(),
            PatchCollection {
                patch: Text::concat([
                    r#"[
                        {"op":"copy","from":"/UserView","path":"/Sibling"},
                        {"op":"replace","path":"/Sibling/VersionID","value":""#
                        .into(),
                    Text::reference("document"),
                    r#""},
                        {"op":"replace","path":"/Sibling/Name","value":"ArchivedUsers"},
                        {"op":"replace","path":"/Sibling/IsActive","value":false},
                        {"op":"remove","path":"/Sibling/Query"}
                    ]"#
                    .into(),
                ]),
                ..Default::default()
            }
            .into(),
            ListActions {
                after_action: Some(ExpectedAction {
                    collection_id: VIEW.into(),
                    action: 2,
                    status: 1,
                }),
                ..Default::default()
            }
            .into(),
            RefreshViews {
                expected_error: Some("collection not found: UserView".into()),
                ..Default::default()
            }
            .into_async(),
            ListActions {
                before_release: vec![
                    ListActions {
                        expected_data: json!({"actions": [m::object(json!({
                            "CollectionID": VIEW, "Action": 2, "Status": 1, "Subject": m::cid()
                        }))]}),
                        ..Default::default()
                    }
                    .into(),
                    DeleteCollection {
                        names: vec!["UserView".into()],
                        active_only: true,
                        ..Default::default()
                    }
                    .into(),
                    empty.clone().into(),
                    PatchCollection {
                        patch: Text::concat([
                            r#"[{"op":"remove","path":"/"#.into(),
                            Text::reference("document"),
                            r#""}]"#.into(),
                        ]),
                        ..Default::default()
                    }
                    .into(),
                    empty.clone().into(),
                ],
                ..Default::default()
            }
            .into_async(),
            empty.into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.collection.refresh_actions")]
fn deleting_a_view_retires_the_running_refresh() {
    let view = AddView {
        query: "Users { name }".into(),
        sdl: "type UserView @storage(mode: Materialized) { name: String }".into(),
        ..Default::default()
    };
    let empty = ListActions {
        expected_data: json!({"actions": []}),
        ..Default::default()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        // The action is visible before the refresh resolves its view by name.
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![
            AddCollection {
                sdl: "type Users { name: String }".into(),
                ..Default::default()
            }
            .into(),
            view.clone().into(),
            ListActions {
                after_action: Some(ExpectedAction {
                    collection_id: VIEW.into(),
                    action: 2,
                    status: 1,
                }),
                ..Default::default()
            }
            .into(),
            RefreshViews {
                expected_error: Some(
                    "failed to execute view query: collection not found: UserView".into(),
                ),
                ..Default::default()
            }
            .into_async(),
            ListActions {
                before_release: vec![
                    DeleteCollection {
                        names: vec!["UserView".into()],
                        ..Default::default()
                    }
                    .into(),
                    empty.clone().into(),
                ],
                ..Default::default()
            }
            .into_async(),
            // Check the late failure before AddView's initial refresh can
            // overwrite the action record under the same collection ID.
            empty.clone().into(),
            view.into(),
            GetCollections {
                collection_name: Some("UserView".into()),
                filtered: true,
                expected_data: json!({"collections": [m::object(json!({
                    "CollectionID": VIEW, "VersionID": VIEW, "IsActive": true
                }))]}),
                ..Default::default()
            }
            .into(),
            empty.into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.collection.refresh_actions")]
fn refresh_collection_list_action_does_not_list_completed_refreshes() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: r#"
                    type Users {
                        name: String
                    }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            AddView {
                query: r#"
                    Users {
                        name
                    }
                "#
                .into(),
                sdl: r#"
                    type UserView @storage(mode: Materialized) {
                        name: String
                    }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            RefreshViews {
                ..Default::default()
            }
            .into(),
            ListActions {
                expected_data: json!({ "actions": [] }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.collection.refresh_actions")]
fn refresh_collection_list_action_lists_uncompleted_refresh() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type Users { name: String }".into(),
                ..Default::default()
            }
            .into(),
            AddView {
                query: "Users { name }".into(),
                sdl: "type UserView @storage(mode: Materialized) { name: String }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({"name": "Alice"})),
                ..Default::default()
            }
            .into(),
            ListActions {
                after_action: Some(ExpectedAction {
                    collection_id: "bafyreiex5xc3do2a42ymbt7tscfx7ifsdmgwkty6dbnfnktyiplqgeap4q".into(),
                    action: 2,
                    status: 1,
                }),
                ..Default::default()
            }
            .into(),
            RefreshViews { ..Default::default() }
            .into_async(),
            ListActions {
                expected_data: json!({
                    "actions": [m::object(json!({
                        "CollectionID": "bafyreiex5xc3do2a42ymbt7tscfx7ifsdmgwkty6dbnfnktyiplqgeap4q",
                        "Action": 2,
                        "Status": 1,
                        "Subject": m::cid(),
                    }))],
                }),
                ..Default::default()
            }
            .into_async(),
            ListActions {
                expected_data: json!({ "actions": [] }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// Go fails the build by removing `Users`; a node lacking a view's source now
/// switches instead (`defra.view.sync.admission.maintained_refusal`), so the
/// build fails through the view's lens.
#[test]
#[mantra_macros::req_test("go.collection.refresh_actions")]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions")]
fn refresh_collection_list_action_records_error_against_refresh_action() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: r#"
                    type Users {
                        name: String
                        age: Int
                    }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            failing_view_build::add_lens("age").into(),
            AddView {
                query: r#"
                    Users {
                        name
                        age
                    }
                "#
                .into(),
                sdl: r#"
                    type UserView @storage(mode: Materialized) {
                        name: String
                        age: Int
                    }
                "#
                .into(),
                transform_cid: failing_view_build::transform(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({"name": "uncounted"})),
                ..Default::default()
            }
            .into(),
            RefreshViews {
                expected_error: Some(failing_view_build::BUILD_ERROR.into()),
                ..Default::default()
            }
            .into(),
            ListActions {
                expected_data: json!({
                    "actions": [
                        m::object(json!({
                            "Subject": m::cid(),
                            "Action": 2,
                            "CollectionID": m::cid(),
                            "Status": 2,
                        })),
                    ],
                }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
