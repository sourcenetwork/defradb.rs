//! Activating another definition of a stored view builds it, and the view
//! serves the new definition's output once that build completes.

use integration_test::actions::{
    AddCollection, AddDoc, AddView, ListActions, PatchCollection, Request,
};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn collection(name: &str) -> AddCollection {
    AddCollection {
        sdl: format!("type {name} {{ name: String }}").into(),
        ..Default::default()
    }
}

fn doc(collection: &str, name: &str) -> AddDoc {
    AddDoc {
        collection: collection.into(),
        doc_map: Some(json!({"name": name})),
        ..Default::default()
    }
}

fn served(names: &[&str]) -> Request {
    Request {
        request: "query { View(order: {name: ASC}) { name } }".into(),
        expected_data: json!({
            "View": names.iter().map(|name| json!({"name": name})).collect::<Vec<_>>()
        }),
        ..Default::default()
    }
}

/// Go keeps returning the rows of the last refresh after a stored view's
/// query changes, until the next `RefreshViews`.
#[test]
#[mantra_macros::req_test("defra.view.generation.activation")]
fn patching_a_stored_view_query_serves_the_new_definition_once_built() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            collection("Users").into(),
            collection("Books").into(),
            doc("Users", "Ada").into(),
            doc("Books", "Dune").into(),
            AddView {
                query: "Books { name }".into(),
                sdl: "type View @storage(mode: Materialized) { name: String }".into(),
                ..Default::default()
            }
            .into(),
            served(&["Dune"]).into(),
            PatchCollection {
                patch: r#"[{"op": "replace", "path": "/View/Query/Query",
                    "value": {"Name": "Users", "Fields": [{"Name": "name"}]}}]"#
                    .into(),
                ..Default::default()
            }
            .into(),
            served(&["Ada"]).into(),
            ListActions {
                expected_data: json!({"actions": []}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
