//! A view that was `OnDemand` goes on running live until its first stored
//! output is built. Seen from inside the transaction that changes its storage,
//! where no build has run yet.

use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddView, PatchCollection, Request, Truncate, TxnBegin,
    TxnCommit,
};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

const TO_STORED: &str =
    r#"[{"op": "replace", "path": "/UserView/ViewStorage", "value": "Materialized"}]"#;

fn doc(collection: &str, name: &str) -> Actions {
    AddDoc {
        collection: collection.into(),
        doc_map: Some(json!({ "name": name })),
        ..Default::default()
    }
    .into()
}

fn patch(patch: &str, txn: Option<usize>) -> Actions {
    PatchCollection {
        patch: patch.into(),
        txn,
        ..Default::default()
    }
    .into()
}

fn returns(names: &[&str], txn: Option<usize>) -> Actions {
    let rows: Vec<_> = names.iter().map(|name| json!({ "name": name })).collect();
    Request {
        request: "query { UserView(order: {name: ASC}) { name } }".into(),
        expected_data: json!({ "UserView": rows }),
        txn,
        ..Default::default()
    }
    .into()
}

fn on_demand_view() -> Vec<Actions> {
    vec![
        AddCollection {
            sdl: "type User { name: String } type Book { name: String }".into(),
            ..Default::default()
        }
        .into(),
        doc("User", "Ada"),
        doc("Book", "Dune"),
        AddView {
            query: "User { name }".into(),
            sdl: "type UserView @storage(mode: OnDemand) { name: String }".into(),
            ..Default::default()
        }
        .into(),
        returns(&["Ada"], None),
    ]
}

fn run(id: &'static str, then: Vec<Actions>) {
    let mut actions = on_demand_view();
    actions.extend(then);
    TestCase {
        id,
        client_types: Some(RUST_CLIENTS),
        actions: actions.into_iter().map(Into::into).collect(),
        ..Default::default()
    }
    .execute();
}

fn commit() -> Actions {
    TxnCommit {
        txn: 0,
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.view.settings.storage.change")]
fn a_view_patched_to_a_stored_mode_runs_live_until_built() {
    run(
        integration_test::scenario_id!(),
        vec![
            TxnBegin::default().into(),
            patch(TO_STORED, Some(0)),
            returns(&["Ada"], Some(0)),
            commit(),
            returns(&["Ada"], None),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.view.generation.activation_storage")]
fn a_stored_version_activated_after_an_on_demand_one_runs_live_until_built() {
    run(
        integration_test::scenario_id!(),
        vec![
            TxnBegin::default().into(),
            patch(
                r#"[{"op": "replace", "path": "/UserView/ViewStorage", "value": "Materialized"},
                    {"op": "replace", "path": "/UserView/Query/Query",
                     "value": {"Name": "Book", "Fields": [{"Name": "name"}]}}]"#,
                Some(0),
            ),
            returns(&["Dune"], Some(0)),
            commit(),
            returns(&["Dune"], None),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.view.settings.storage.change")]
fn a_truncated_view_patched_to_a_stored_mode_is_empty_until_built() {
    run(
        integration_test::scenario_id!(),
        vec![
            Truncate {
                collection: "UserView".into(),
                ..Default::default()
            }
            .into(),
            TxnBegin::default().into(),
            patch(TO_STORED, Some(0)),
            returns(&[], Some(0)),
            commit(),
            returns(&["Ada"], None),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.view.settings.storage.change")]
fn a_new_stored_view_returns_nothing_before_its_first_build() {
    run(
        integration_test::scenario_id!(),
        vec![
            TxnBegin::default().into(),
            AddView {
                query: "User { name }".into(),
                sdl: "type NewView @storage(mode: Materialized) { name: String }".into(),
                txn: Some(0),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { NewView { name } }".into(),
                expected_data: json!({ "NewView": [] }),
                txn: Some(0),
                ..Default::default()
            }
            .into(),
            commit(),
        ],
    );
}
