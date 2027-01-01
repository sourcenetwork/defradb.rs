//! A stored view's output may nest 126 levels. Only the in-process client
//! carries JSON this deep: over HTTP the request and response bodies add
//! levels of their own to what a JSON parser takes.

use integration_test::actions::{Actions, AddCollection, AddView, RefreshViews, Request};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

const TOO_DEEP: &str =
    "refresh materialized views error: view output nests 127 levels; maximum is 126";

/// `depth` arrays one inside the other. A view's output holding them under a
/// field nests one level more.
fn arrays(depth: usize) -> Value {
    (0..depth).fold(json!(1), |inner, _| Value::Array(vec![inner]))
}

fn add_note(meta: &Value) -> Actions {
    Request {
        request: "mutation($meta: JSON) { add_Note(input: {meta: $meta}) { meta } }".into(),
        variables: Some(json!({ "meta": meta })),
        expected_data: json!({ "add_Note": [{ "meta": meta }] }),
        ..Default::default()
    }
    .into()
}

fn add_view(storage: &str, expected_error: Option<&str>) -> Actions {
    AddView {
        query: "Note { meta }".into(),
        sdl: format!("type NoteView @storage(mode: {storage}) {{ meta: JSON }}").into(),
        expected_error: expected_error.map(Into::into),
        ..Default::default()
    }
    .into()
}

fn view_returns(rows: Value) -> Actions {
    Request {
        request: "query { NoteView { meta } }".into(),
        expected_data: json!({ "NoteView": rows }),
        ..Default::default()
    }
    .into()
}

fn run(id: &'static str, actions: Vec<Actions>) {
    let mut all: Vec<Actions> = vec![AddCollection {
        sdl: "type Note { meta: JSON }".into(),
        ..Default::default()
    }
    .into()];
    all.extend(actions);
    TestCase {
        id,
        client_types: Some(&[ClientType::InProcess]),
        actions: all.into_iter().map(Into::into).collect(),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.settings.storage.nesting")]
fn a_stored_view_returns_an_output_at_the_nesting_limit() {
    let meta = arrays(125);
    run(
        integration_test::scenario_id!(),
        vec![
            add_note(&meta),
            add_view("Materialized", None),
            view_returns(json!([{ "meta": meta }])),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.view.settings.storage.nesting")]
fn adding_a_stored_view_with_a_deeper_output_fails() {
    run(
        integration_test::scenario_id!(),
        vec![
            add_note(&arrays(126)),
            add_view("Materialized", Some(TOO_DEEP)),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.view.settings.storage.nesting")]
fn a_refresh_with_a_deeper_output_fails() {
    run(
        integration_test::scenario_id!(),
        vec![
            add_view("Materialized", None),
            add_note(&arrays(126)),
            RefreshViews {
                collection_name: Some("NoteView".into()),
                expected_error: Some(TOO_DEEP.into()),
                ..Default::default()
            }
            .into(),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.view.settings.storage.nesting")]
fn an_on_demand_view_has_no_nesting_limit() {
    let meta = arrays(126);
    run(
        integration_test::scenario_id!(),
        vec![
            add_note(&meta),
            add_view("OnDemand", None),
            view_returns(json!([{ "meta": meta }])),
        ],
    );
}
