//! `SyncDocuments` completes though no peer that answers it holds the headers
//! between the versions it compares
//! (`defra.view.sync.admission.ancestry_fetch`): waiting for a header nobody
//! serves would run every such call to its timeout.
//!
//! db0 maintains `UserView`; db1 pulled its first version and lags behind;
//! db2 pulled only its third, and then is connected to db1 alone.

use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddView, ConnectPeers, DisconnectPeers, GetCollections,
    NewNode, ReceiveView, RefreshViews, Request, SyncView, UpdateDoc, ViewBuildStatus,
    WaitForViewBuild,
};
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;
use testo::action::ActionInstance;

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

/// How long a node may take to come to serve what it pulls.
const SERVE_MILLIS: u64 = 30_000;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn node(name: &str) -> Actions {
    NewNode {
        network: true,
        common: on(name),
        ..Default::default()
    }
    .into()
}

fn users(node: &str) -> Actions {
    AddCollection {
        sdl: "type User { name: String }".into(),
        common: on(node),
        ..Default::default()
    }
    .into()
}

/// `node` creates the user `name`, its docID captured as `capture`.
fn user(node: &str, name: &str, capture: &str) -> Actions {
    AddDoc {
        collection: "User".into(),
        doc_map: Some(json!({"name": name})),
        common: Common {
            capture: captures([(capture, "/docID")]),
            ..on(node)
        },
        ..Default::default()
    }
    .into()
}

/// `node` renames the user captured as `doc` to `name`.
fn rename(node: &str, doc: &str, name: &str) -> Actions {
    UpdateDoc {
        collection: "User".into(),
        doc_id: Text::reference(doc),
        doc_map: json!({"name": name}),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn connect(from: &str, to: &str) -> Actions {
    ConnectPeers {
        target: to.into(),
        common: on(from),
        ..Default::default()
    }
    .into()
}

/// `node` takes db0's definition of `UserView`.
fn receive(node: &str) -> Actions {
    ReceiveView {
        from: "db0".into(),
        view: "UserView".into(),
        common: on(node),
        ..Default::default()
    }
    .into()
}

/// `node`'s build of `UserView` completed.
fn built(node: &str) -> Actions {
    WaitForViewBuild {
        collection_id: Text::reference("view"),
        status: ViewBuildStatus::NotListed,
        common: on(node),
        ..Default::default()
    }
    .into()
}

/// `node` refreshes its views and its build completes, writing a version of
/// each changed group, which it pushes.
fn refresh(node: &str) -> [Actions; 2] {
    [
        RefreshViews {
            common: on(node),
            ..Default::default()
        }
        .into(),
        built(node),
    ]
}

fn rows(names: &[&str]) -> serde_json::Value {
    json!({
        "UserView": names.iter().map(|name| json!({"name": name})).collect::<Vec<_>>()
    })
}

/// `node`'s view comes to return `names`.
fn comes_to_serve(node: &str, names: &[&str]) -> Actions {
    Request {
        request: "query { UserView(order: {name: ASC}) { name } }".into(),
        expected_data: rows(names),
        common: Common {
            eventually: Some(Eventually {
                timeout_millis: Some(SERVE_MILLIS),
                ..Default::default()
            }),
            ..on(node)
        },
        ..Default::default()
    }
    .into()
}

fn disconnect(from: &str, to: &str) -> Actions {
    DisconnectPeers {
        targets: vec![to.into()],
        common: on(from),
        ..Default::default()
    }
    .into()
}

/// db2 serves db0's third version of the group and is connected to db1
/// alone, which serves the first; neither holds the second one's header.
fn a_lagging_peer() -> Vec<Actions> {
    let mut actions = vec![
        node("db0"),
        node("db1"),
        node("db2"),
        users("db0"),
        user("db0", "John", "john"),
        AddView {
            query: "User { name }".into(),
            sdl: "type UserView @storage(mode: Materialized) { name: String }".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        GetCollections {
            collection_name: Some("UserView".into()),
            filtered: true,
            common: Common {
                capture: captures([("view", "/collections/0/CollectionID")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        built("db0"),
        connect("db0", "db1"),
        receive("db1"),
        comes_to_serve("db1", &["John"]),
        disconnect("db1", "db0"),
    ];
    for name in ["Jon", "Jonathan"] {
        actions.push(rename("db0", "john", name));
        actions.extend(refresh("db0"));
    }
    actions.extend([
        connect("db0", "db2"),
        receive("db2"),
        comes_to_serve("db2", &["Jonathan"]),
        disconnect("db2", "db0"),
        connect("db2", "db1"),
    ]);
    actions
}

fn run(id: &'static str, actions: Vec<ActionInstance<Actions>>) {
    TestCase {
        id,
        client_types: Some(RUST_CLIENTS),
        without_db: true,
        actions,
        ..Default::default()
    }
    .execute();
}

/// The second call admits nothing new, and still completes.
#[test]
#[mantra_macros::req_test("defra.view.sync.pull.sync_documents")]
#[mantra_macros::req_test("defra.view.sync.admission.ancestry_fetch")]
fn sync_documents_completes_from_a_lagging_peer_without_the_history_between() {
    let mut actions: Vec<ActionInstance<Actions>> =
        a_lagging_peer().into_iter().map(Into::into).collect();
    for _ in 0..2 {
        actions.push(
            SyncView {
                view: "UserView".into(),
                within_millis: Some(5_000),
                common: on("db2"),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(comes_to_serve("db2", &["Jonathan"]).into());
    run(integration_test::scenario_id!(), actions);
}
