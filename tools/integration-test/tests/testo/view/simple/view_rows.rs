//! A view over another view orders the rows it reads itself
//! (`defra.view.order.view_rows`), and a query of a live view takes `order`,
//! `limit` and `offset` (`defra.view.order.read_order`).

use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddView, NewNode, RefreshViews, Request,
};
use integration_test::m;
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};
use testo::action::ActionInstance;

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];
const NAMES: [&str; 5] = ["Eve", "Ann", "Dee", "Bob", "Cid"];

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

/// `node`, holding the users `names`, created in that order.
fn users<'name>(node: &str, names: impl IntoIterator<Item = &'name str>) -> Vec<Actions> {
    let mut actions: Vec<Actions> = vec![
        NewNode {
            common: on(node),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type User { name: String }".into(),
            common: on(node),
            ..Default::default()
        }
        .into(),
    ];
    actions.extend(names.into_iter().map(|name| {
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": name })),
            common: on(node),
            ..Default::default()
        }
        .into()
    }));
    actions
}

/// Adds the view `name` of `query`, and builds it if it is stored.
fn view(node: &str, name: &str, storage: &str, query: &str) -> Vec<Actions> {
    let mut actions: Vec<Actions> = vec![AddView {
        query: query.into(),
        sdl: format!("type {name} @storage(mode: {storage}) {{ name: String }}").into(),
        common: on(node),
        ..Default::default()
    }
    .into()];
    if storage != "OnDemand" {
        actions.push(
            RefreshViews {
                collection_name: Some(name.into()),
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    actions
}

fn names(node: &str, query: &str, view: &str, expected: &[&str]) -> Actions {
    let rows: Vec<Value> = expected
        .iter()
        .map(|name| json!({ "name": name }))
        .collect();
    Request {
        request: format!("query {{ {query} {{ name }} }}").into(),
        expected_data: json!({ view: rows }),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn run(id: &'static str, actions: Vec<Actions>) {
    TestCase {
        id,
        client_types: Some(RUST_CLIENTS),
        without_db: true,
        actions: actions.into_iter().map(ActionInstance::Sync).collect(),
        ..Default::default()
    }
    .execute();
}

/// `top` keeps the same two users on two nodes that wrote them in opposite
/// orders, over a live `UserView` on one and a stored one on the other.
/// `above` are the views over `UserView`, each a name and a query.
fn same_two_rows(id: &'static str, above: &[(&str, &str)], top: &str) {
    let mut actions = users("db0", NAMES);
    actions.extend(users("db1", NAMES.into_iter().rev()));
    for (node, storage) in [("db0", "OnDemand"), ("db1", "Materialized")] {
        actions.extend(view(node, "UserView", storage, "User { name }"));
        for (name, query) in above {
            actions.extend(view(node, name, "OnDemand", query));
        }
    }
    let request = format!("query {{ {top} {{ name }} }}");
    actions.push(
        Request {
            request: request.clone().into(),
            common: Common {
                capture: ["0", "1"]
                    .map(|row| (format!("n{row}"), format!("/data/{top}/{row}/name")))
                    .into_iter()
                    .collect(),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
    );
    for node in ["db0", "db1"] {
        let rows = ["n0", "n1"].map(|name| json!({ "name": m::r(name) }));
        actions.push(
            Request {
                request: request.clone().into(),
                expected_data: json!({ top: rows }),
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    run(id, actions);
}

#[test]
#[mantra_macros::req_test("defra.view.order.view_rows")]
fn a_limit_over_a_view_keeps_the_same_rows_whatever_its_storage() {
    same_two_rows(
        integration_test::scenario_id!(),
        &[("OuterView", "UserView(limit: 2) { name }")],
        "OuterView",
    );
}

#[test]
#[mantra_macros::req_test("defra.view.order.view_rows")]
fn a_limit_over_a_stack_of_views_keeps_the_same_rows() {
    same_two_rows(
        integration_test::scenario_id!(),
        &[
            ("MiddleView", "UserView { name }"),
            ("OuterView", "MiddleView(limit: 2) { name }"),
        ],
        "OuterView",
    );
}

/// An ordered view is one group, so a view over it reads it in that order.
#[test]
#[mantra_macros::req_test("defra.view.order.view_rows")]
fn a_view_over_an_ordered_view_reads_it_in_its_order() {
    let mut actions = users("db0", NAMES);
    actions.extend(view(
        "db0",
        "UserView",
        "OnDemand",
        "User(order: {name: DESC}) { name }",
    ));
    actions.extend(view(
        "db0",
        "OuterView",
        "OnDemand",
        "UserView(limit: 2, offset: 1) { name }",
    ));
    actions.push(names("db0", "OuterView", "OuterView", &["Dee", "Cid"]));
    run(integration_test::scenario_id!(), actions);
}

/// `UserView` reads in the order written before and after a view reads it,
/// and so does a view over it that depends on one row at a time.
#[test]
#[mantra_macros::req_test("defra.view.order.view_rows")]
fn a_view_runs_the_same_whether_or_not_another_reads_it() {
    let mut actions = users("db0", NAMES);
    actions.extend(view("db0", "UserView", "OnDemand", "User { name }"));
    actions.push(names("db0", "UserView", "UserView", &NAMES));
    actions.extend(view("db0", "OuterView", "OnDemand", "UserView { name }"));
    actions.push(names("db0", "UserView", "UserView", &NAMES));
    actions.push(names("db0", "OuterView", "OuterView", &NAMES));
    run(integration_test::scenario_id!(), actions);
}

/// A query's `order`, `limit` and `offset` apply to a view of `storage`.
fn a_query_pages(id: &'static str, storage: &str) {
    let mut actions = users("db0", NAMES);
    actions.extend(view("db0", "UserView", storage, "User { name }"));
    actions.push(names(
        "db0",
        "UserView(order: {name: DESC}, limit: 2, offset: 1)",
        "UserView",
        &["Dee", "Cid"],
    ));
    if storage == "OnDemand" {
        actions.push(names("db0", "UserView(limit: 2)", "UserView", &NAMES[..2]));
    }
    run(id, actions);
}

#[test]
#[mantra_macros::req_test("defra.view.order.read_order")]
fn a_query_of_a_live_view_takes_order_limit_and_offset() {
    a_query_pages(integration_test::scenario_id!(), "OnDemand");
}

#[test]
#[mantra_macros::req_test("defra.view.order.read_order")]
fn a_query_of_a_stored_view_takes_order_limit_and_offset() {
    a_query_pages(integration_test::scenario_id!(), "Materialized");
}

/// A stored `OuterView` builds over a stored `UserView` on one node and over
/// a live one on the other, and both return every user, in one order.
#[test]
#[mantra_macros::req_test("defra.view.grouping.view_source")]
#[mantra_macros::req_test("defra.view.order.view_rows")]
fn a_stored_view_builds_over_a_stored_and_over_a_live_view() {
    let mut actions = users("db0", NAMES);
    actions.extend(users("db1", NAMES.into_iter().rev()));
    for (node, storage) in [("db0", "Materialized"), ("db1", "OnDemand")] {
        actions.extend(view(node, "UserView", storage, "User { name }"));
        actions.extend(view(node, "OuterView", "Materialized", "UserView { name }"));
    }
    actions.push(
        Request {
            request: "query { OuterView { name } }".into(),
            common: Common {
                capture: (0..NAMES.len())
                    .map(|row| (format!("n{row}"), format!("/data/OuterView/{row}/name")))
                    .collect(),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
    );
    let rows: Vec<Value> = (0..NAMES.len())
        .map(|row| json!({ "name": m::r(&format!("n{row}")) }))
        .collect();
    actions.push(
        Request {
            request: "query { OuterView { name } }".into(),
            expected_data: json!({ "OuterView": rows }),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    );
    actions.push(names(
        "db0",
        "OuterView(order: {name: ASC})",
        "OuterView",
        &["Ann", "Bob", "Cid", "Dee", "Eve"],
    ));
    run(integration_test::scenario_id!(), actions);
}
