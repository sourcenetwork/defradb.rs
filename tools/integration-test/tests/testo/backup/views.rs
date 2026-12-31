//! A view restored from a block backup (`defra.backup.car.import`) answers
//! as it did on the node that exported it.

use integration_test::actions::{
    Actions, AddCollection, AddDACPolicy, AddDoc, AddView, ExportBackup, GetCollections,
    ImportBackup, NewNode, RefreshViews, Request,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

const RUST: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

const POLICY: &str = r#"
description: a test policy
name: test
resources:
- name: users
  permissions:
  - name: delete
  - name: read
    expr: reader
  - name: update
  relations:
  - manages:
    - reader
    name: admin
    types:
    - actor
  - name: reader
    types:
    - actor
"#;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn as_seed(node: &str, seed: u64) -> Common {
    Common {
        identity_seed: Some(seed),
        ..on(node)
    }
}

fn node(name: &str) -> Actions {
    NewNode {
        common: on(name),
        ..Default::default()
    }
    .into()
}

/// A `UserView` over `Users`, stored as `mode`, as identity 1.
fn view(mode: &str) -> Actions {
    AddView {
        query: "Users { name }".into(),
        sdl: format!("type UserView @storage(mode: {mode}) {{ name: String }}").into(),
        common: as_seed("db0", 1),
        ..Default::default()
    }
    .into()
}

fn user(name: &str) -> Actions {
    AddDoc {
        collection: "Users".into(),
        doc_map: Some(json!({"name": name})),
        common: as_seed("db0", 1),
        ..Default::default()
    }
    .into()
}

/// db0 exports everything and a new node db1 imports it.
fn moved_to_db1() -> Vec<Actions> {
    vec![
        ExportBackup {
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        node("db1"),
        ImportBackup {
            expected_data: json!({}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ]
}

/// What `UserView` on db1 returns to `common`'s caller.
fn served(common: Common, rows: Value) -> Actions {
    Request {
        request: "query { UserView { name } }".into(),
        expected_data: json!({ "UserView": rows }),
        common,
        ..Default::default()
    }
    .into()
}

fn storage(mode: &str) -> Actions {
    GetCollections {
        collection_name: Some("UserView".into()),
        filtered: true,
        expected_data: json!({"collections": [m::object(json!({"ViewStorage": mode}))]}),
        common: on("db1"),
        ..Default::default()
    }
    .into()
}

fn run(id: &'static str, actions: Vec<Actions>) {
    TestCase {
        id,
        client_types: Some(RUST),
        without_db: true,
        actions: actions.into_iter().map(Into::into).collect(),
        ..Default::default()
    }
    .execute();
}

fn users() -> Actions {
    AddCollection {
        sdl: "type Users { name: String }".into(),
        common: on("db0"),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.backup.car.import.views")]
fn an_imported_stored_view_serves_its_output() {
    let mut actions = vec![node("db0"), users(), user("Ada"), view("Materialized")];
    actions.extend(moved_to_db1());
    actions.push(served(on("db1"), json!([{"name": "Ada"}])));
    run(integration_test::scenario_id!(), actions);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.import.views")]
#[mantra_macros::req_test("defra.view.settings.local")]
fn an_imported_view_keeps_its_storage() {
    for mode in ["OnDemand", "MaterializedPerPull"] {
        let mut actions = vec![node("db0"), users(), user("Ada"), view(mode)];
        actions.extend(moved_to_db1());
        actions.extend([storage(mode), served(on("db1"), json!([{"name": "Ada"}]))]);
        run(integration_test::scenario_id!(), actions);
    }
}

/// A view run live returns only what its caller may read, and goes on doing
/// so on the node that imported it, a refresh included.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn an_imported_live_view_still_hides_what_its_caller_may_not_read() {
    let mut policy = as_seed("db0", 1);
    policy.capture = captures([("policy", "/policyID")]);
    let mut actions = vec![
        node("db0"),
        AddDACPolicy {
            policy: POLICY.into(),
            common: policy,
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from(r#"type Users @policy(id: ""#),
                Text::reference("policy"),
                Text::from(r#"", resource: "users") { name: String }"#),
            ]),
            common: as_seed("db0", 1),
            ..Default::default()
        }
        .into(),
        user("Ada"),
        view("OnDemand"),
    ];
    actions.extend(moved_to_db1());
    actions.extend([
        RefreshViews {
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        served(as_seed("db1", 1), json!([{"name": "Ada"}])),
        served(as_seed("db1", 2), json!([])),
    ]);
    run(integration_test::scenario_id!(), actions);
}
