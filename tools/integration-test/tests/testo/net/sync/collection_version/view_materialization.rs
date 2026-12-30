//! A view that reaches a node by P2P sync arrives inactive and is stored as
//! the receiving node stores that view, whatever its origin node chose.

use integration_test::actions::{
    AddCollection, AddDoc, AddView, ConnectPeers, GetCollections, NewNode, PatchCollection,
    RefreshViews, Request, SetActiveCollectionVersion, SyncCollectionVersions, ViewBuildStatus,
    WaitForViewBuild,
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
#[mantra_macros::req_test("defra.net.sync.view_storage")]
fn a_views_first_synced_version_has_the_default_storage() {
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
                            "ViewStorage": "Materialized",
                        })),
                    ],
                }),
                common: Common {
                    node: Some("db0".into()),
                    capture: captures([
                        ("version1", "/collections/0/VersionID"),
                        ("view", "/collections/0/CollectionID"),
                    ]),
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
                            "ViewStorage": "Materialized",
                        })),
                    ],
                }),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            add_user("John").into(),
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
                            "ViewStorage": "Materialized",
                        })),
                    ],
                }),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            WaitForViewBuild {
                collection_id: Text::reference("view"),
                status: ViewBuildStatus::NotListed,
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            query_views(json!([{ "name": "John" }])).into(),
            add_user("Shahzad").into(),
            RefreshViews {
                collection_name: Some("UserView".into()),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            query_views(json!([{ "name": "John" }, { "name": "Shahzad" }])).into(),
        ],
        without_db: true,
        ..Default::default()
    }
    .execute();
}

/// A patch that leaves the query alone carries no `query_select`. The version
/// it makes is still the view's, stored as the version active on the
/// receiving node is.
#[test]
#[mantra_macros::req_test("defra.net.sync.view_storage")]
fn a_synced_patched_view_keeps_the_active_versions_storage() {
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
            // Both nodes store the same view: db1 holds the active version
            // the incoming patch follows.
            AddView {
                sdl: "type UserView @storage(mode: Materialized) { name: String }".into(),
                query: "Users { name }".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddView {
                sdl: "type UserView @storage(mode: Materialized) { name: String }".into(),
                query: "Users { name }".into(),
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
                            "ViewStorage": "Materialized",
                        })),
                    ],
                }),
                common: Common {
                    capture: captures([("version1", "/collections/0/VersionID")]),
                    ..on("db0")
                },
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
                            "VersionID": m::r("version1"),
                            "IsActive": true,
                            "ViewStorage": "Materialized",
                        })),
                    ],
                }),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            // A field-only patch leaves the view's query untouched, so its
            // definition block carries no query_select.
            PatchCollection {
                patch: r#"[
                    { "op": "add", "path": "/UserView/Fields/-", "value": {"Name": "note", "Kind": "String"} }
                ]"#
                .into(),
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
                            "IsActive": true,
                            "ViewStorage": "Materialized",
                        })),
                    ],
                }),
                common: Common {
                    capture: captures([("version2", "/collections/0/VersionID")]),
                    ..on("db0")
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
                version_ids: vec![Text::reference("version2")],
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            GetCollections {
                collection_name: Some("UserView".into()),
                filtered: true,
                get_inactive: Some(true),
                expected_data: json!({
                    "collections": m::unordered(json!([
                        m::object(json!({
                            "Name": "UserView",
                            "VersionID": m::r("version1"),
                            "IsActive": true,
                            "ViewStorage": "Materialized",
                        })),
                        m::object(json!({
                            "Name": "UserView",
                            "VersionID": m::r("version2"),
                            "IsActive": false,
                            "ViewStorage": "Materialized",
                        })),
                    ])),
                }),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
        ],
        without_db: true,
        ..Default::default()
    }
    .execute();
}
