//! `SyncDocuments` naming a view pulls its output from a connected peer that
//! serves the definition this node serves: a producer computes the view, a
//! view-only peer pulls it and returns the same output. A pull never drops a
//! group the peer lacks, a view takes no docIDs, and a peer that serves no
//! definition of the view pulls nothing.
//!
//! The view-only peer here first held `Users` (empty) and maintained the
//! view; it then drops `Users`, and its refresh is a switch, a full pull from
//! the producer, which returns once complete. The producer then writes
//! more, which only a pull brings across.

use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddView, ConnectPeers, DeleteCollection, DeleteDoc,
    DisconnectPeers, GetCollections, NewNode, ReceiveView, RefreshViews, Request,
    SetActiveCollectionVersion, SyncView, ViewBuildStatus, ViewSyncRefusal, WaitForViewBuild,
};
use integration_test::scenario::{captures, Common, Eventually, Text};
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
        common: Common {
            capture: captures([(name, "/docID")]),
            ..on(node)
        },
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

fn receive_view(node: &str) -> ReceiveView {
    ReceiveView {
        from: "db0".into(),
        view: "UserView".into(),
        common: on(node),
        ..Default::default()
    }
}

fn receive(node: &str) -> Action {
    receive_view(node).into()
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

fn sync(node: &str) -> Action {
    SyncView {
        view: "UserView".into(),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn refresh(node: &str) -> Action {
    RefreshViews {
        common: on(node),
        ..Default::default()
    }
    .into()
}

/// db0 computes `UserView` over John and Fred; db1 receives the view while
/// holding an empty `Users`, builds it, then drops `Users`: it serves the
/// definition's (empty) output and is a view-only peer for it.
fn producer_and_view_only_peer() -> Vec<Action> {
    vec![
        new_node("db0"),
        new_node("db1"),
        users("db0"),
        user("db0", "John"),
        user("db0", "Fred"),
        AddView {
            sdl: "type UserView { name: String }".into(),
            query: "Users { name }".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        users("db1"),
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
        DeleteCollection {
            names: vec!["Users".into()],
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        refresh("db1"),
        build("db1", ViewBuildStatus::NotListed),
        served("db1", &["Fred", "John"]),
        user("db0", "Zed"),
        refresh("db0"),
        served("db0", &["Fred", "John", "Zed"]),
    ]
}

fn run(actions: Vec<Action>) {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        without_db: true,
        actions,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.sync.pull")]
#[mantra_macros::req_test("defra.view.sync.pull.sync_documents")]
#[mantra_macros::req_test("defra.view.sync.pull.answer_definition")]
#[mantra_macros::req_test("defra.view.sync.pull.not_automatic")]
#[mantra_macros::req_test("defra.view.sync.messages_signed")]
#[mantra_macros::req_test("defra.view.sync.admission")]
#[mantra_macros::req_test("defra.view.sync.admission.complete")]
#[mantra_macros::req_test("defra.view.sync.admission.every_generation")]
fn sync_documents_brings_the_views_output_to_a_view_only_peer() {
    let mut actions = producer_and_view_only_peer();
    actions.extend([
        served("db1", &["Fred", "John"]),
        sync("db1"),
        served("db1", &["Fred", "John", "Zed"]),
        served("db0", &["Fred", "John", "Zed"]),
        sync("db1"),
        served("db1", &["Fred", "John", "Zed"]),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.view.sync.pull.absence")]
fn a_pull_never_drops_a_group_the_peer_has_no_entry_for() {
    let mut actions = producer_and_view_only_peer();
    actions.extend([
        sync("db1"),
        DeleteDoc {
            collection: "Users".into(),
            doc_id: Text::reference("John"),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        refresh("db0"),
        Request {
            request: "query { UserView(order: {name: ASC}) { name } }".into(),
            expected_data: json!({"UserView": [{"name": "Fred"}, {"name": "Zed"}]}),
            common: Common {
                eventually: Some(Eventually {
                    timeout_millis: Some(15_000),
                    ..Default::default()
                }),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        sync("db1"),
        served("db1", &["Fred", "John", "Zed"]),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.view.sync.pull.sync_documents")]
fn a_view_is_synced_whole() {
    let mut actions = producer_and_view_only_peer();
    actions.push(
        SyncView {
            view: "UserView".into(),
            doc_ids: vec![Text::reference("John")],
            expected_refusal: Some(ViewSyncRefusal::SyncedWhole),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    );
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.view.sync.pull.answer_definition")]
#[mantra_macros::req_test("defra.view.sync.pull.sync_documents")]
fn a_peer_serving_no_definition_of_the_view_pulls_nothing() {
    run(vec![
        new_node("db0"),
        new_node("db1"),
        users("db0"),
        user("db0", "John"),
        AddView {
            sdl: "type UserView { name: String }".into(),
            query: "Users { name }".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        connect("db0", "db1"),
        ReceiveView {
            inactive: true,
            ..receive_view("db1")
        }
        .into(),
        new_node("db2"),
        connect("db0", "db2"),
        ReceiveView {
            inactive: true,
            common: Common {
                capture: captures([("cid", "/versionID")]),
                ..on("db2")
            },
            ..receive_view("db2")
        }
        .into(),
        DisconnectPeers {
            targets: vec!["db0".into()],
            common: on("db2"),
            ..Default::default()
        }
        .into(),
        SetActiveCollectionVersion {
            version_id: Text::reference("cid"),
            common: on("db2"),
            ..Default::default()
        }
        .into(),
        connect("db1", "db2"),
        SyncView {
            view: "UserView".into(),
            expected_refusal: Some(ViewSyncRefusal::Timeout),
            common: on("db2"),
            ..Default::default()
        }
        .into(),
        served("db2", &[]),
    ]);
}
