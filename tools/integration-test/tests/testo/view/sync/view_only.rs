//! A node holding a view's definition and none of its sources is a view-only
//! peer for it: activating the view starts a switch, listed with what it
//! waits on while no connected peer serves the definition, never a rebuild;
//! the view answers queries from what it stores and its type resolves; once
//! the node holds the source, the switch still goes on, across a restart too,
//! until the next refresh rebuilds the view from the node's own documents.

use integration_test::actions::{
    AddCollection, AddDoc, AddView, ConnectPeers, DisconnectPeers, GetCollections, NewNode,
    PatchCollection, ReceiveView, RefreshViews, Request, Restart, SetActiveCollectionVersion,
    ViewBuildStatus, WaitForViewBuild,
};
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn users(node: &str) -> AddCollection {
    AddCollection {
        sdl: "type Users { name: String }".into(),
        common: on(node),
        ..Default::default()
    }
}

fn user(node: &str, name: &str) -> AddDoc {
    AddDoc {
        collection: "Users".into(),
        doc_map: Some(json!({"name": name})),
        common: on(node),
        ..Default::default()
    }
}

fn served(node: &str, names: &[&str]) -> Request {
    Request {
        request: "query { UserView(order: {name: ASC}) { name } }".into(),
        expected_data: json!({
            "UserView": names.iter().map(|name| json!({"name": name})).collect::<Vec<_>>()
        }),
        common: on(node),
        ..Default::default()
    }
}

fn build(status: ViewBuildStatus) -> WaitForViewBuild {
    WaitForViewBuild {
        collection_id: Text::reference("view"),
        status,
        common: on("db1"),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.view.sync.view_only")]
#[mantra_macros::req_test("defra.view.sync.view_only.role")]
#[mantra_macros::req_test("defra.view.sync.view_only.serves_active")]
fn a_view_only_peer_switches_and_rebuilds_once_it_holds_the_source() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        without_db: true,
        actions: vec![
            NewNode {
                network: true,
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            NewNode {
                network: true,
                database_dir: Some("".into()),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            users("db0").into(),
            user("db0", "John").into(),
            AddView {
                sdl: "type UserView @storage(mode: Materialized) { name: String }".into(),
                query: "Users { name }".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            served("db0", &["John"]).into(),
            ConnectPeers {
                target: "db1".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            ReceiveView {
                from: "db0".into(),
                view: "UserView".into(),
                inactive: true,
                common: Common {
                    capture: captures([("cid", "/versionID")]),
                    ..on("db1")
                },
                ..Default::default()
            }
            .into(),
            DisconnectPeers {
                targets: vec!["db0".into()],
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            SetActiveCollectionVersion {
                version_id: Text::reference("cid"),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            GetCollections {
                collection_name: Some("UserView".into()),
                filtered: true,
                common: Common {
                    capture: captures([("view", "/collections/0/CollectionID")]),
                    ..on("db1")
                },
                ..Default::default()
            }
            .into(),
            WaitForViewBuild {
                subject: Some(Text::reference("cid")),
                reason: Some("waiting for a peer that serves definition".into()),
                pending: Some(0),
                ..build(ViewBuildStatus::InProgress)
            }
            .into(),
            served("db1", &[]).into(),
            Request {
                request: r#"query { __type(name: "UserView") { name } }"#.into(),
                expected_data: json!({"__type": {"name": "UserView"}}),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            users("db1").into(),
            user("db1", "Ada").into(),
            Restart {
                stop: true,
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            Restart {
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            WaitForViewBuild {
                subject: Some(Text::reference("cid")),
                reason: Some("waiting for a peer that serves definition".into()),
                pending: Some(0),
                ..build(ViewBuildStatus::InProgress)
            }
            .into(),
            served("db1", &[]).into(),
            RefreshViews {
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            build(ViewBuildStatus::NotListed).into(),
            served("db1", &["Ada"]).into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// A received view is stored `OnDemand`, so it takes nothing from its peers
/// until this node asks for it, by a patch of the view it activated.
#[test]
#[mantra_macros::req_test("defra.net.sync.view_storage")]
#[mantra_macros::req_test("defra.view.sync.view_only.role")]
fn a_received_view_is_pulled_once_it_is_patched_to_materialized() {
    let network = |node: &str| NewNode {
        network: true,
        common: on(node),
        ..Default::default()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        without_db: true,
        actions: vec![
            network("db0").into(),
            network("db1").into(),
            users("db0").into(),
            user("db0", "John").into(),
            AddView {
                sdl: "type UserView @storage(mode: Materialized) { name: String }".into(),
                query: "Users { name }".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            ConnectPeers {
                target: "db1".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            ReceiveView {
                from: "db0".into(),
                view: "UserView".into(),
                storage: Some("OnDemand".into()),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            Request {
                expected_data: json!(null),
                expected_error: Some("collection not found: Users".into()),
                ..served("db1", &[])
            }
            .into(),
            PatchCollection {
                patch: r#"[{"op": "replace", "path": "/UserView/ViewStorage", "value": "Materialized"}]"#
                    .into(),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            Request {
                common: Common {
                    eventually: Some(Eventually {
                        timeout_millis: Some(30_000),
                        ..Default::default()
                    }),
                    ..on("db1")
                },
                ..served("db1", &["John"])
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
