//! A view that reaches a node by P2P sync arrives inactive and
//! non-materialized, whatever its origin node chose, and reads its source live.

use integration_test::actions::{
    AddCollection, AddDoc, AddView, ConnectPeers, GetCollections, NewNode, RefreshViews, Request,
    SetActiveCollectionVersion, SyncCollectionVersions,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn add_user(name: &str) -> AddDoc {
    AddDoc {
        collection: "Users".into(),
        doc_map: Some(json!({ "name": name })),
        common: on("db1"),
        ..Default::default()
    }
}

fn query_views(expected: serde_json::Value) -> Request {
    Request {
        request: "query { UserView(order: { name: ASC }) { name } }".into(),
        expected_data: json!({ "UserView": expected }),
        common: on("db1"),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.net.sync.view_is_non_materialized")]
fn a_synced_materialized_view_is_non_materialized() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                network: true,
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            NewNode {
                network: true,
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Users { name: String }".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Users { name: String }".into(),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddView {
                sdl: "type UserView { name: String }".into(),
                query: "Users { name }".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            GetCollections {
                collection_name: Some("UserView".into()),
                filtered: true,
                expected_data: json!({
                    "collections": [
                        m::object(json!({
                            "Name": "UserView",
                            "IsMaterialized": true,
                        })),
                    ],
                }),
                common: Common {
                    node: Some("db0".into()),
                    capture: captures([("version1", "/collections/0/VersionID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            ConnectPeers {
                target: "db1".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            SyncCollectionVersions {
                version_ids: vec![Text::reference("version1")],
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            GetCollections {
                collection_name: Some("UserView".into()),
                filtered: true,
                get_inactive: Some(true),
                expected_data: json!({
                    "collections": [
                        m::object(json!({
                            "Name": "UserView",
                            "IsActive": false,
                            "IsMaterialized": false,
                        })),
                    ],
                }),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            SetActiveCollectionVersion {
                version_id: Text::reference("version1"),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            GetCollections {
                collection_name: Some("UserView".into()),
                filtered: true,
                expected_data: json!({
                    "collections": [
                        m::object(json!({
                            "Name": "UserView",
                            "IsActive": true,
                            "IsMaterialized": false,
                        })),
                    ],
                }),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            add_user("John").into(),
            query_views(json!([{ "name": "John" }])).into(),
            RefreshViews {
                collection_name: Some("UserView".into()),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            add_user("Shahzad").into(),
            query_views(json!([{ "name": "John" }, { "name": "Shahzad" }])).into(),
        ],
        without_db: true,
        ..Default::default()
    }
    .execute();
}
