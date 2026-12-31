//! A view item past the pull's 1 MiB page budget, and within the 16 MiB
//! message limit, reaches a view-only peer: the producer sends it in a
//! reply of its own, and the peer's switch completes and returns it.

use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddView, ConnectPeers, GetCollections, NewNode, ReceiveView,
    Request, ViewBuildStatus, WaitForViewBuild,
};
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;
use testo::action::ActionInstance;

type Action = ActionInstance<Actions>;

/// Not the CLI client: it passes a document as one command-line argument,
/// and Linux caps one argument at 128 KiB.
const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp];

/// How long the view-only peer may take to complete its switch.
const SWITCH_MILLIS: u64 = 60_000;

/// A name of 2 MiB: its view item alone passes the old 1.125 MiB reply
/// limit and the 1 MiB page budget.
fn large_name() -> String {
    "a".repeat(2 * 1024 * 1024)
}

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn new_node(node: &str) -> Action {
    NewNode {
        network: true,
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn rows(name: &str) -> serde_json::Value {
    json!({ "UserView": [{ "name": name }] })
}

#[test]
#[mantra_macros::req_test("defra.view.sync.pull.large_items")]
fn a_view_item_of_two_mib_reaches_a_view_only_peer() {
    let name = large_name();
    let query = "query { UserView { name } }";
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        without_db: true,
        actions: vec![
            new_node("db0"),
            new_node("db1"),
            AddCollection {
                sdl: "type Users { name: String }".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": name })),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddView {
                sdl: "type UserView @storage(mode: Materialized) { name: String }".into(),
                query: "Users { name }".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            Request {
                request: query.into(),
                expected_data: rows(&name),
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
            Request {
                request: query.into(),
                expected_data: rows(&name),
                common: Common {
                    eventually: Some(Eventually {
                        timeout_millis: Some(SWITCH_MILLIS),
                        ..Default::default()
                    }),
                    ..on("db1")
                },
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
        ],
        ..Default::default()
    }
    .execute();
}
