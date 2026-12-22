//! A view's lens modules declare their scope through a `shared_state` export.

use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddLens, AddView, ExpectLog, Request,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};
use testo::action::ActionInstance;

/// A Go node reads no `shared_state`.
const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn user() -> ActionInstance<Actions> {
    AddCollection {
        sdl: "type User { name: String }".into(),
        ..Default::default()
    }
    .into()
}

fn john() -> ActionInstance<Actions> {
    AddDoc {
        collection: "User".into(),
        doc_map: Some(json!({ "name": "John" })),
        ..Default::default()
    }
    .into()
}

/// Commits a lens of the `tools/lenses` modules `names`, in order, as `lens0`.
fn add_lens(names: &[&str]) -> ActionInstance<Actions> {
    add_lens_with(names.iter().map(|name| (*name, Value::Null)).collect())
}

/// Commits a lens of `modules`, each a `tools/lenses` module and its
/// arguments, as `lens0`.
fn add_lens_with(modules: Vec<(&str, Value)>) -> ActionInstance<Actions> {
    AddLens {
        lens: Lens {
            lenses: Some(
                modules
                    .into_iter()
                    .map(|(name, arguments)| LensModule {
                        path: format!("bin/lenses/{name}.wasm"),
                        arguments,
                    })
                    .collect(),
            ),
        },
        common: Common {
            capture: captures([("lens0", "/lensID")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn add_view(expected_error: Option<&str>) -> ActionInstance<Actions> {
    AddView {
        query: "User { name }".into(),
        sdl: "type UserView { name: String }".into(),
        transform_cid: Some(Text::reference("lens0")),
        expected_error: expected_error.map(Into::into),
        ..Default::default()
    }
    .into()
}

fn view_returns_john() -> ActionInstance<Actions> {
    Request {
        request: "query { UserView { name } }".into(),
        expected_data: json!({ "UserView": [{ "name": "John" }] }),
        ..Default::default()
    }
    .into()
}

fn no_view() -> ActionInstance<Actions> {
    Request {
        request: "query { UserView { name } }".into(),
        expected_error: Some(r#"Cannot query field "UserView" on type "Query""#.into()),
        ..Default::default()
    }
    .into()
}

fn accepted(id: &'static str, lens: ActionInstance<Actions>) {
    TestCase {
        id,
        actions: vec![user(), john(), lens, add_view(None), view_returns_john()],
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.grouping.lens_scope")]
fn a_view_over_a_single_lens_is_added() {
    accepted(
        integration_test::scenario_id!(),
        add_lens(&["scope_single"]),
    );
}

#[test]
#[mantra_macros::req_test("defra.view.grouping.lens_scope")]
fn a_view_over_an_all_lens_is_added() {
    accepted(integration_test::scenario_id!(), add_lens(&["scope_all"]));
}

#[test]
#[mantra_macros::req_test("defra.view.grouping.lens_scope")]
fn a_view_over_a_lens_that_declares_nothing_is_added() {
    accepted(
        integration_test::scenario_id!(),
        add_lens_with(vec![
            ("scope_single", Value::Null),
            ("copy", json!({ "src": "name", "dst": "name" })),
        ]),
    );
}

#[test]
#[mantra_macros::req_test("defra.view.grouping.lens_scope")]
fn a_view_over_a_first_fn_module_then_single_is_added() {
    accepted(
        integration_test::scenario_id!(),
        add_lens(&["scope_fn", "scope_single"]),
    );
}

#[test]
#[mantra_macros::req_test("defra.view.grouping.invalid_shared_state")]
fn a_module_declaring_an_unknown_scope_is_refused() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            user(),
            john(),
            add_lens(&["scope_single", "scope_unknown"]),
            add_view(Some("invalid lens shared_state: module 1 of lens ")),
            add_view(Some("returned 3, expected 0 (All), 1 (Single) or 2 (Fn)")),
            no_view(),
        ],
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.grouping.missing_group")]
fn an_fn_module_without_group_is_refused_even_in_a_mix() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            user(),
            john(),
            add_lens(&["scope_single", "scope_fn_no_group"]),
            add_view(Some(
                " module 1 declares shared_state Fn but does not export group",
            )),
            no_view(),
        ],
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.grouping.fn_mix_warning")]
fn a_lens_mixing_fn_is_added_with_a_warning() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            user(),
            john(),
            add_lens(&["scope_single", "scope_fn"]),
            add_view(None),
            ExpectLog {
                level: "warn".into(),
                contains: "view UserView is refreshed in full: lens modules 1 declare Fn in a mix the view cannot group by, so it is All scope".into(),
                ..Default::default()
            }
            .into(),
            view_returns_john(),
        ],
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.grouping.lens_scope")]
fn a_view_selecting_two_fields_over_a_single_lens_returns_both() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type User { name: String age: Int }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({ "name": "John", "age": 21 })),
                ..Default::default()
            }
            .into(),
            add_lens(&["scope_single"]),
            AddView {
                query: "User { name age }".into(),
                sdl: "type UserView { name: String age: Int }".into(),
                transform_cid: Some(Text::reference("lens0")),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { UserView { name age } }".into(),
                expected_data: json!({ "UserView": [{ "name": "John", "age": 21 }] }),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}
