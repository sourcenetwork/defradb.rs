//! `_in` on the first field of a composite index: unordered, the lookups run
//! as the filter lists them; ordered by that field, they follow the order.

use integration_test::actions::{AddCollection, AddDoc, Request, TxnBegin, TxnDiscard};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

const DESC_FIRST: &str = r#"
    type User @index(includes: [{field: "name", direction: DESC}, {field: "age", direction: ASC}]) {
        name: String
        age: Int
    }
"#;

const ASC_FIRST: &str = r#"
    type User @index(includes: [{field: "name", direction: ASC}, {field: "age", direction: DESC}]) {
        name: String
        age: Int
    }
"#;

fn users_then(id: &'static str, sdl: &str, query: &str, expected: Value) {
    let mut actions = vec![AddCollection {
        sdl: sdl.into(),
        ..Default::default()
    }
    .into()];
    for (name, age) in [
        ("Shahzad", 20),
        ("Bruno", 23),
        ("Fred", 28),
        ("Andy", 33),
        ("Addo", 42),
        ("Chris", 55),
    ] {
        actions.push(
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({ "name": name, "age": age })),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(
        Request {
            request: query.into(),
            expected_data: expected,
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        id,
        actions,
        ..Default::default()
    }
    .execute();
}

fn names(names: [&str; 3]) -> Value {
    json!({ "User": names.map(|name| json!({ "name": name })) })
}

fn membership(
    id: &'static str,
    txn: Option<usize>,
    direction: &str,
    operands: &str,
    expected: [(i32, i32); 4],
) {
    let mut actions = vec![AddCollection {
        sdl: r#"type Item @index(includes: [{field:"a"},{field:"b"}]) { a:Int b:Int }"#.into(),
        ..Default::default()
    }
    .into()];
    for (a, b) in [(1, 2), (2, 1), (1, 1), (2, 2)] {
        actions.push(
            AddDoc {
                collection: "Item".into(),
                doc_map: Some(json!({"a":a,"b":b})),
                ..Default::default()
            }
            .into(),
        );
    }
    if txn.is_some() {
        actions.push(TxnBegin::default().into());
    }
    let order = if direction.is_empty() {
        String::new()
    } else {
        format!(", order:[{{a:{direction}}},{{b:{direction}}}]")
    };
    let rows = expected.map(|(a, b)| json!({"a":a,"b":b}));
    let filter = format!("filter:{{a:{{_in:[{operands}]}}}}{order}");
    actions.push(
        Request {
            txn,
            request: format!("query @explain(type: execute) {{Item({filter}){{a b}}}}").into(),
            expected_data: json!(integration_test::m::explain_scan(
                json!({"indexFetches":integration_test::m::positive()})
            )),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        Request {
            txn,
            request: format!(
                "{{all:Item({filter}){{a b}} first:Item({filter},limit:1){{a b}} \
                 next:Item({filter},limit:1,offset:1){{a b}}}}"
            )
            .into(),
            expected_data: json!({"all":rows,"first":[rows[0]],"next":[rows[1]]}),
            ..Default::default()
        }
        .into(),
    );
    if let Some(txn) = txn {
        actions.push(
            TxnDiscard {
                txn,
                ..Default::default()
            }
            .into(),
        );
    }
    TestCase {
        id,
        actions,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.order.membership")]
fn reverse_membership_sorts_each_prefix_before_paging() {
    for operands in ["1,2", "2,1"] {
        membership(
            integration_test::scenario_id!(),
            None,
            "DESC",
            operands,
            [(2, 2), (2, 1), (1, 2), (1, 1)],
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.index.order.membership")]
fn reverse_membership_sorts_each_prefix_in_a_transaction() {
    for operands in ["1,2", "2,1"] {
        membership(
            integration_test::scenario_id!(),
            Some(0),
            "DESC",
            operands,
            [(2, 2), (2, 1), (1, 2), (1, 1)],
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.index.order.membership")]
fn forward_membership_uses_index_order() {
    for txn in [None, Some(0)] {
        membership(
            integration_test::scenario_id!(),
            txn,
            "ASC",
            "2,1",
            [(1, 1), (1, 2), (2, 1), (2, 2)],
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.index.order.membership")]
fn unordered_membership_reads_each_operand_once() {
    for txn in [None, Some(0)] {
        membership(
            integration_test::scenario_id!(),
            txn,
            "",
            "2,1,2",
            [(2, 1), (2, 2), (1, 1), (1, 2)],
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.index.order.membership")]
fn descending_composite_in_orders_each_matching_prefix_by_its_second_field() {
    let mut actions = vec![AddCollection {
        sdl: r#"type Item @index(includes: [{field: "a", direction: ASC}, {field: "b", direction: ASC}]) { a: String b: Int }"#.into(),
        ..Default::default()
    }.into()];
    for (a, b) in [
        ("x", 2),
        ("y", 1),
        ("x", 1),
        ("z", 5),
        ("y", 3),
        ("x", 3),
        ("y", 2),
    ] {
        actions.push(
            AddDoc {
                collection: "Item".into(),
                doc_map: Some(json!({"a": a, "b": b})),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(Request {
       request: r#"query { Item(filter: {a: {_in: ["x", "y"]}}, order: [{a: DESC}, {b: DESC}]) { a b } }"#.into(),
       expected_data: json!({"Item":[
            {"a":"y", "b":3}, {"a":"y", "b":2}, {"a":"y", "b":1},
            {"a":"x", "b":3}, {"a":"x", "b":2}, {"a":"x", "b":1}
        ]}),
       ..Default::default()
    }.into());
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.index.order.composite-in")]
fn in_on_descending_first_field_without_order_keeps_the_written_order() {
    users_then(
        integration_test::scenario_id!(),
        DESC_FIRST,
        r#"query { User(filter: {name: {_in: ["Fred", "Addo", "Andy"]}}) { name } }"#,
        names(["Fred", "Addo", "Andy"]),
    );
}

#[test]
#[mantra_macros::req_test("go.index.order.composite-in")]
fn in_on_ascending_first_field_without_order_keeps_the_written_order() {
    users_then(
        integration_test::scenario_id!(),
        ASC_FIRST,
        r#"query { User(filter: {name: {_in: ["Fred", "Addo", "Andy"]}}) { name } }"#,
        names(["Fred", "Addo", "Andy"]),
    );
}

#[test]
#[mantra_macros::req_test("go.index.order.composite-in")]
fn in_on_descending_first_field_ordered_descending_follows_the_order() {
    users_then(
        integration_test::scenario_id!(),
        DESC_FIRST,
        r#"query { User(filter: {name: {_in: ["Addo", "Andy", "Fred"]}}, order: {name: DESC}) { name } }"#,
        names(["Fred", "Andy", "Addo"]),
    );
}

#[test]
#[mantra_macros::req_test("go.index.order.composite-in")]
fn in_on_descending_first_field_ordered_ascending_follows_the_order() {
    users_then(
        integration_test::scenario_id!(),
        DESC_FIRST,
        r#"query { User(filter: {name: {_in: ["Fred", "Addo", "Andy"]}}, order: {name: ASC}) { name } }"#,
        names(["Addo", "Andy", "Fred"]),
    );
}
