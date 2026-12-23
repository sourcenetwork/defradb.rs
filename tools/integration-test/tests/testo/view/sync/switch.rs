//! Shinzo's case: a producer computes a view over a `Single` lens, and a
//! view-only peer, which holds none of the view's sources, switches to each
//! definition it activates by a full pull from the producer. Its results
//! match the producer's across a definition change, a second activation and
//! a truncate; a refresh there is a full pull that returns once complete.

use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddLens, AddView, ConnectPeers, DisconnectPeers,
    ExpectViewStatus, GetCollections, NewNode, PatchCollection, ReceiveView, RefreshViews, Request,
    SetActiveCollectionVersion, Truncate, ViewBuildStatus, WaitForViewBuild,
};
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;
use testo::action::ActionInstance;

type Action = ActionInstance<Actions>;

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

/// How long a view-only peer may take to complete a switch the producer
/// serves, retries included.
const SWITCH_MILLIS: u64 = 30_000;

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

fn collection(node: &str, name: &str) -> Action {
    AddCollection {
        sdl: format!("type {name} {{ name: String }}").into(),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn doc(node: &str, collection: &str, name: &str) -> Action {
    AddDoc {
        collection: collection.into(),
        doc_map: Some(json!({"name": name})),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn rows(names: &[&str]) -> serde_json::Value {
    json!({
        "UserView": names.iter().map(|name| json!({"name": name})).collect::<Vec<_>>()
    })
}

const QUERY: &str = "query { UserView(order: {name: ASC}) { name } }";

/// The view on `node` returns `names` now.
fn served(node: &str, names: &[&str]) -> Action {
    Request {
        request: QUERY.into(),
        expected_data: rows(names),
        common: on(node),
        ..Default::default()
    }
    .into()
}

/// The view on `node` comes to return `names` once a switch completes.
fn comes_to_serve(node: &str, names: &[&str]) -> Action {
    Request {
        request: QUERY.into(),
        expected_data: rows(names),
        common: Common {
            eventually: Some(Eventually {
                timeout_millis: Some(SWITCH_MILLIS),
                ..Default::default()
            }),
            ..on(node)
        },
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

/// `node` fetches the view's active definition from db0, captured as
/// `capture`, and activates it unless `inactive`.
fn receive(node: &str, capture: &str, inactive: bool) -> Action {
    ReceiveView {
        from: "db0".into(),
        view: "UserView".into(),
        inactive,
        common: Common {
            capture: captures([(capture, "/versionID")]),
            ..on(node)
        },
        ..Default::default()
    }
    .into()
}

fn activate(node: &str, definition: &str) -> Action {
    SetActiveCollectionVersion {
        version_id: Text::reference(definition),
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

fn build(node: &str, status: ViewBuildStatus) -> WaitForViewBuild {
    WaitForViewBuild {
        collection_id: Text::reference("view"),
        status,
        common: on(node),
        ..Default::default()
    }
}

/// `node`'s switch to the definition captured as `definition` completed: the
/// view serves it and no build runs (`defra.view.status.listing.fields`).
fn switched(node: &str, definition: &str) -> Action {
    ExpectViewStatus {
        timeout_millis: Some(SWITCH_MILLIS),
        common: on(node),
        ..ExpectViewStatus::serving("UserView", json!({ "$ref": definition }))
    }
    .into()
}

/// db0 holds `Users` (John, Fred) and `Authors` (Ada) and computes
/// `UserView` over `Users` through a `Single` lens; db1, connected to it and
/// holding neither source, receives the view's definition (`first`) and
/// activates it, so it is a view-only peer whose switch pulls from db0.
fn producer_and_view_only_peer() -> Vec<Action> {
    vec![
        new_node("db0"),
        new_node("db1"),
        collection("db0", "Users"),
        collection("db0", "Authors"),
        doc("db0", "Users", "John"),
        doc("db0", "Users", "Fred"),
        doc("db0", "Authors", "Ada"),
        AddLens {
            lens: Lens {
                lenses: Some(vec![LensModule {
                    path: "bin/lenses/scope_single.wasm".into(),
                    arguments: serde_json::Value::Null,
                }]),
            },
            common: Common {
                capture: captures([("lens", "/lensID")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        AddView {
            sdl: "type UserView @storage(mode: Materialized) { name: String }".into(),
            query: "Users { name }".into(),
            transform_cid: Some(Text::reference("lens")),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        served("db0", &["Fred", "John"]),
        connect("db0", "db1"),
        receive("db1", "first", false),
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
    ]
}

/// db0 changes the view's query to read `Authors`, a new definition
/// (`second`), which db1 receives and activates.
fn definition_change() -> Vec<Action> {
    vec![
        PatchCollection {
            patch: r#"[{"op": "replace", "path": "/UserView/Query/Query",
                "value": {"Name": "Authors", "Fields": [{"Name": "name"}]}}]"#
                .into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        served("db0", &["Ada"]),
        receive("db1", "second", false),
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
#[mantra_macros::req_test("defra.view.sync.view_only.switch")]
#[mantra_macros::req_test("defra.view.sync.view_only.switch_status")]
#[mantra_macros::req_test("defra.view.sync.view_only.serves_active")]
fn a_view_only_peer_switches_to_each_definition_it_activates() {
    let mut actions = producer_and_view_only_peer();
    actions.extend([
        comes_to_serve("db1", &["Fred", "John"]),
        switched("db1", "first"),
    ]);
    actions.extend(definition_change());
    actions.extend([
        comes_to_serve("db1", &["Ada"]),
        switched("db1", "second"),
        served("db0", &["Ada"]),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.view.sync.view_only.switch_status")]
fn a_switch_no_peer_serves_waits_and_completes_once_one_does() {
    run(vec![
        new_node("db0"),
        new_node("db1"),
        collection("db0", "Users"),
        doc("db0", "Users", "John"),
        AddView {
            sdl: "type UserView @storage(mode: Materialized) { name: String }".into(),
            query: "Users { name }".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        connect("db0", "db1"),
        receive("db1", "first", true),
        DisconnectPeers {
            targets: vec!["db0".into()],
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        activate("db1", "first"),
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
            subject: Some(Text::reference("first")),
            reason: Some("waiting for a peer that serves definition".into()),
            pending: Some(0),
            ..build("db1", ViewBuildStatus::InProgress)
        }
        .into(),
        served("db1", &[]),
        connect("db1", "db0"),
        refresh("db1"),
        served("db1", &["John"]),
        switched("db1", "first"),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.view.sync.view_only.second_activation")]
fn activating_the_served_definition_abandons_a_running_switch() {
    let mut actions = producer_and_view_only_peer();
    actions.push(comes_to_serve("db1", &["Fred", "John"]));
    actions.extend(definition_change());
    actions.extend([
        comes_to_serve("db1", &["Ada"]),
        activate("db1", "first"),
        WaitForViewBuild {
            subject: Some(Text::reference("first")),
            reason: Some("waiting for a peer that serves definition".into()),
            ..build("db1", ViewBuildStatus::InProgress)
        }
        .into(),
        served("db1", &["Ada"]),
        activate("db1", "second"),
        switched("db1", "second"),
        served("db1", &["Ada"]),
        refresh("db1"),
        served("db1", &["Ada"]),
        served("db0", &["Ada"]),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.view.sync.view_only.refresh")]
fn a_refresh_on_a_view_only_peer_is_a_full_pull_that_returns_once_complete() {
    let mut actions = producer_and_view_only_peer();
    actions.extend([
        refresh("db1"),
        served("db1", &["Fred", "John"]),
        doc("db0", "Users", "Zed"),
        refresh("db0"),
        served("db0", &["Fred", "John", "Zed"]),
        refresh("db1"),
        served("db1", &["Fred", "John", "Zed"]),
        switched("db1", "first"),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.view.sync.view_only.refresh")]
fn a_truncated_view_only_peer_refreshes_by_a_full_pull() {
    let mut actions = producer_and_view_only_peer();
    actions.extend([
        comes_to_serve("db1", &["Fred", "John"]),
        Truncate {
            collection: "UserView".into(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        served("db1", &[]),
        refresh("db1"),
        served("db1", &["Fred", "John"]),
        served("db0", &["Fred", "John"]),
    ]);
    run(actions);
}
