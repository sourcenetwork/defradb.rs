//! `Materialized` and `MaterializedPerPull` store a view alike: they differ
//! only in how the node keeps the view-level tree a pull is answered from,
//! so on a node without view sync every query returns the same, and
//! switching between them changes no result and starts no build.

use integration_test::actions::{
    AddCollection, AddDoc, AddView, PatchCollection, RefreshViews, Request,
};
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

fn storage(value: &str) -> PatchCollection {
    PatchCollection {
        patch: format!(
            r#"[{{"op": "replace", "path": "/UserView/ViewStorage", "value": "{value}"}}]"#
        )
        .into(),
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
fn a_per_pull_view_serves_its_stored_output_until_refreshed() {
    stores_its_output(integration_test::scenario_id!(), "MaterializedPerPull");
}

#[test]
#[mantra_macros::req_test("defra.view.settings.storage.materialized")]
#[mantra_macros::req_test("defra.view.settings.storage.change")]
fn switching_between_the_stored_variants_changes_no_result_and_builds_nothing() {
    let mut actions = actions("Materialized");
    actions.extend([
        storage("MaterializedPerPull").into(),
        names(&["John"]).into(),
        storage("Materialized").into(),
        names(&["John"]).into(),
        RefreshViews {
            ..Default::default()
        }
        .into(),
        names(&["Fred", "John"]).into(),
        storage("MaterializedPerPull").into(),
        names(&["Fred", "John"]).into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: actions.into_iter().map(Into::into).collect(),
        ..Default::default()
    }
    .execute();
}
