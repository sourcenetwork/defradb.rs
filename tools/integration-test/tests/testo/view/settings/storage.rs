//! `Dagless` and `Materialized` both store a view: a query reads what the last
//! build stored, and returns the same from either.

use integration_test::actions::{AddCollection, AddDoc, AddView, RefreshViews, Request};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn user(name: &str) -> AddDoc {
    AddDoc {
        collection: "User".into(),
        doc_map: Some(json!({ "name": name })),
        ..Default::default()
    }
}

fn user_view(storage: &str) -> AddView {
    AddView {
        query: "User { name }".into(),
        sdl: format!("type UserView @storage(mode: {storage}) {{ name: String }}").into(),
        ..Default::default()
    }
}

fn names(names: &[&str]) -> Request {
    let rows: Vec<_> = names.iter().map(|name| json!({ "name": name })).collect();
    Request {
        request: "query { UserView(order: {name: ASC}) { name } }".into(),
        expected_data: json!({ "UserView": rows }),
        ..Default::default()
    }
}

fn actions(storage: &str) -> Vec<integration_test::actions::Actions> {
    vec![
        AddCollection {
            sdl: "type User { name: String }".into(),
            ..Default::default()
        }
        .into(),
        user("John").into(),
        user_view(storage).into(),
        user("Fred").into(),
    ]
}

fn stores_its_output(id: &'static str, mode: &str) {
    let mut actions = actions(mode);
    actions.extend([
        names(&["John"]).into(),
        RefreshViews {
            ..Default::default()
        }
        .into(),
        names(&["Fred", "John"]).into(),
    ]);
    TestCase {
        id,
        client_types: Some(RUST_CLIENTS),
        actions: actions.into_iter().map(Into::into).collect(),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.settings.storage.materialized")]
fn a_materialized_view_serves_its_stored_output_until_refreshed() {
    stores_its_output(integration_test::scenario_id!(), "Materialized");
}

#[test]
#[mantra_macros::req_test("defra.view.settings.storage.materialized")]
fn a_dagless_view_serves_its_stored_output_until_refreshed() {
    stores_its_output(integration_test::scenario_id!(), "Dagless");
}
