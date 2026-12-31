//! An index that only orders applies a page's offset once (#2964).

use integration_test::actions::{AddCollection, AddDoc, Request, TxnBegin, TxnCommit};
use integration_test::test_case::TestCase;
use serde_json::json;

#[test]
#[mantra_macros::req_test("go.index.order.single-field")]
fn an_ordered_page_skips_its_offset_once() {
    let mut actions = vec![AddCollection {
        sdl: "type T { s: Int @index  u: Int }".into(),
        ..Default::default()
    }
    .into()];
    actions.extend((0..10).map(|n| {
        AddDoc {
            collection: "T".into(),
            doc_map: Some(json!({ "s": n, "u": n })),
            ..Default::default()
        }
        .into()
    }));
    actions.push(
        Request {
            request: "query { T(order: {s: ASC}, limit: 3, offset: 2) { s } }".into(),
            expected_data: json!({ "T": [{ "s": 2 }, { "s": 3 }, { "s": 4 }] }),
            ..Default::default()
        }
        .into(),
    );
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.index.array.page")]
fn multiple_array_entries_do_not_consume_the_next_document() {
    let mut actions = vec![AddCollection {
        sdl: r#"type User @index(includes: [{field: "name"}, {field: "numbers"}]) {
            name: String
            numbers: [Int!]
        }"#
        .into(),
        ..Default::default()
    }
    .into()];
    for (name, numbers) in [("A", vec![1, 2]), ("B", vec![3]), ("C", vec![4])] {
        actions.push(
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({"name":name,"numbers":numbers})),
                ..Default::default()
            }
            .into(),
        );
    }
    for txn in [None, Some(0)] {
        if txn.is_some() {
            actions.push(TxnBegin::default().into());
        }
        actions.push(
            Request {
                txn,
                request: "{
                    all: User(order: {name: ASC}) { name }
                    first: User(order: {name: ASC}, limit: 2) { name }
                    second: User(order: {name: ASC}, offset: 1, limit: 1) { name }
                }"
                .into(),
                expected_data: json!({
                    "all": [{"name": "A"}, {"name": "B"}, {"name": "C"}],
                    "first": [{"name": "A"}, {"name": "B"}],
                    "second": [{"name": "B"}],
                }),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(
        TxnCommit {
            txn: 0,
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        id: integration_test::scenario_id!(),
        ..TestCase::from_actions(actions)
    }
    .execute();
}
