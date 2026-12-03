//! Ported from tests/integration/collection/truncate/list_actions_test.go at defradb 137dc624052b.
//! License: AGPL-3.0-only OR LicenseRef-BSL-tests. Copyright 2026 Democratized Data Foundation.

use integration_test::actions::shared::ExpectedAction;
use integration_test::actions::{AddCollection, AddDoc, ListActions, Truncate};
use integration_test::m;
use integration_test::test_case::TestCase;
use serde_json::json;
use testo::prelude::IntoAsync;

#[test]
#[mantra_macros::req_test("go.collection.truncate.actions")]
fn truncate_collection_list_action_does_not_list_completed_truncates() {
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
            Truncate {
                collection: "Users".into(),
                ..Default::default()
            }
            .into(),
            ListActions {
                expected_data: json!({ "actions": m::unordered(json!([])) }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.collection.truncate.actions")]
fn truncate_collection_list_action_lists_uncompleted_truncates() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type Users { name: String }".into(),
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
                    collection_id: "bafyreiciz2hrrmt7ritk5gf5fyruw46v2tfhq5dc7qto4wgpzluben2smu".into(),
                    action: 1,
                    status: 1,
                }),
                ..Default::default()
            }
            .into(),
            Truncate { collection: "Users".into(), ..Default::default() }
            .into_async(),
            ListActions {
                expected_data: json!({
                    "actions": [m::object(json!({
                        "CollectionID": "bafyreiciz2hrrmt7ritk5gf5fyruw46v2tfhq5dc7qto4wgpzluben2smu",
                        "Action": 1,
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
