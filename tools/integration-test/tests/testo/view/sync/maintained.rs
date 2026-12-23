//! Until admission on maintaining nodes is built (#4716), a node that
//! maintains a view takes none of its versions from other nodes: two
//! producers each serve only what their own documents give, and
//! `SyncDocuments` naming the view on either fails, while a view-only peer,
//! which only received the view's definition, takes both producers'
//! versions by pull.
//!
//! The view-only peer's activation starts a switch, whose full pull from
//! db0 completes it: from then on it serves db0's versions, and a later
//! `SyncDocuments` from db1 admits db1's versions into that output.

use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddView, ConnectPeers, DisconnectPeers, ExpectViewStatus,
    GetCollections, NewNode, ReceiveView, Request, SyncView, ViewBuildStatus, ViewSyncRefusal,
    WaitForViewBuild,
};
use integration_test::scenario::{captures, m, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;
use testo::action::ActionInstance;

type Action = ActionInstance<Actions>;

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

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

fn users(node: &str) -> Action {
    AddCollection {
        sdl: "type Users { name: String }".into(),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn user(node: &str, name: &str) -> Action {
    AddDoc {
        collection: "Users".into(),
        doc_map: Some(json!({"name": name})),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn served(node: &str, names: &[&str]) -> Action {
    Request {
        request: "query { UserView(order: {name: ASC}) { name } }".into(),
        expected_data: json!({
            "UserView": names.iter().map(|name| json!({"name": name})).collect::<Vec<_>>()
        }),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn connect(from: &str, to: &str) -> Action {
    ConnectPeers {
        target: to.into(),
        common: on(from),
        ..Default::default()
    }
    .into()
}

fn disconnect(from: &str, to: &str) -> Action {
    DisconnectPeers {
        targets: vec![to.into()],
        common: on(from),
        ..Default::default()
    }
    .into()
}

fn receive(node: &str) -> Action {
    ReceiveView {
        from: "db0".into(),
        view: "UserView".into(),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn build(node: &str, status: ViewBuildStatus) -> Action {
    WaitForViewBuild {
        collection_id: Text::reference("view"),
        status,
        common: on(node),
        ..Default::default()
    }
    .into()
}

/// `node`'s first switch completed: the view serves a definition and no
/// build runs (`defra.view.status.listing.fields`).
fn switched(node: &str) -> Action {
    ExpectViewStatus {
        timeout_millis: Some(30_000),
        common: on(node),
        ..ExpectViewStatus::serving("UserView", m::cid())
    }
    .into()
}

fn sync(node: &str, expected_refusal: Option<ViewSyncRefusal>) -> Action {
    SyncView {
        view: "UserView".into(),
        expected_refusal,
        common: on(node),
        ..Default::default()
    }
    .into()
}

/// db0 and db1 each maintain `UserView` over their own `Users`: db0 holds
/// John and Fred, db1 holds Alice. db2 is a view-only peer of the same
/// definition, connected to db0 only: db0 hangs up on db1 before db2
/// connects, so peer exchange does not hand db2 to db1, and db2's switch
/// and first pull can only be answered by db0. The switch has completed by
/// the end.
fn two_producers_and_a_view_only_peer() -> Vec<Action> {
    vec![
        new_node("db0"),
        new_node("db1"),
        new_node("db2"),
        users("db0"),
        user("db0", "John"),
        user("db0", "Fred"),
        AddView {
            sdl: "type UserView @storage(mode: Materialized) { name: String }".into(),
            query: "Users { name }".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        users("db1"),
        user("db1", "Alice"),
        connect("db0", "db1"),
        receive("db1"),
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
        build("db1", ViewBuildStatus::NotListed),
        disconnect("db0", "db1"),
        connect("db0", "db2"),
        receive("db2"),
        switched("db2"),
        served("db0", &["Fred", "John"]),
        served("db1", &["Alice"]),
    ]
}

fn run(id: &'static str, actions: Vec<Action>) {
    TestCase {
        id,
        client_types: Some(RUST_CLIENTS),
        without_db: true,
        actions,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.sync.admission.maintained_refusal")]
#[mantra_macros::req_test("defra.view.sync.pull.sync_documents")]
fn a_view_only_peer_takes_both_producers_versions_and_neither_producer_takes_any() {
    let mut actions = two_producers_and_a_view_only_peer();
    actions.extend([
        sync("db2", None),
        served("db2", &["Fred", "John"]),
        disconnect("db2", "db0"),
        connect("db2", "db1"),
        sync("db2", None),
        served("db2", &["Alice", "Fred", "John"]),
        sync("db1", Some(ViewSyncRefusal::MaintainedHere)),
        served("db1", &["Alice"]),
        sync("db0", Some(ViewSyncRefusal::MaintainedHere)),
        served("db0", &["Fred", "John"]),
    ]);
    run(integration_test::scenario_id!(), actions);
}

/// `SyncDocuments` of a view fails first for a non-empty `docIDs`, before
/// the view being maintained here (`ViewEligibilityRule`'s
/// `syncDocumentsError`): db0, which maintains `UserView`, refuses a call
/// naming a docID as synced whole, and one naming none as maintained here.
#[test]
#[mantra_macros::req_test("defra.view.sync.pull.sync_documents")]
#[mantra_macros::req_test("defra.view.sync.admission.maintained_refusal")]
fn sync_documents_on_a_maintaining_node_refuses_doc_ids_first() {
    let mut actions = two_producers_and_a_view_only_peer();
    actions.extend([
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({"name": "Zed"})),
            common: Common {
                capture: captures([("Zed", "/docID")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        SyncView {
            view: "UserView".into(),
            doc_ids: vec![Text::reference("Zed")],
            expected_refusal: Some(ViewSyncRefusal::SyncedWhole),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        sync("db0", Some(ViewSyncRefusal::MaintainedHere)),
    ]);
    run(integration_test::scenario_id!(), actions);
}
