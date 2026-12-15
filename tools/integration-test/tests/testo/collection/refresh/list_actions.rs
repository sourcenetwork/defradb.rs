//! Ported from tests/integration/collection/refresh/list_actions_test.go at defradb 137dc624052b.
//! License: AGPL-3.0-only OR LicenseRef-BSL-tests. Copyright 2026 Democratized Data Foundation.

use integration_test::actions::shared::ExpectedAction;
use integration_test::actions::{
    AddCollection, AddDoc, AddView, ListActions, PatchCollection, RefreshViews,
};
use integration_test::m;
use integration_test::test_case::TestCase;
use serde_json::json;
use testo::prelude::IntoAsync;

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
                    type UserView @materialized(if: true) {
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
                sdl: "type UserView @materialized(if: true) { name: String }".into(),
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
                        "Subject": "",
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
                    }
                "#.into(),
                ..Default::default()
            }
            .into(),
            AddView {
                query: r#"
                    Users {
                        name
                    }
                "#.into(),
                sdl: r#"
                    type UserView @materialized(if: true) {
                        name: String
                    }
                "#.into(),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: r#"
					[
						{
							"op": "remove",
							"path": "/Users"
						}
					]
				"#.into(),
                ..Default::default()
            }
            .into(),
            RefreshViews {
                expected_error: Some("collection not found".into()),
                ..Default::default()
            }
            .into(),
            ListActions {
                expected_data: json!({
                    "actions": [
                        m::object(json!({
                            "Subject": "",
                            "Action": 2,
                            "CollectionID": "bafyreiex5xc3do2a42ymbt7tscfx7ifsdmgwkty6dbnfnktyiplqgeap4q",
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
