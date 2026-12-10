//! A filter-based update or delete finds its documents through an index that
//! answers the filter, as a select does: every condition of the filter still
//! decides, the update decides on the same parts of the document, and the
//! documents come in collection order. No client surface counts the
//! documents a mutation reads: that it reads only those the index names is
//! checked at the store by `db::read::update_filter_index` and measured by
//! the `update_filter` bench.

use integration_test::actions::{Actions, AddCollection, Request, TxnBegin, TxnCommit};
use integration_test::m;
use integration_test::test_case::TestCase;
use serde_json::json;

const CONFLICT: &str = "transaction conflict. Please retry";

fn collection(sdl: &str) -> Actions {
    AddCollection {
        sdl: sdl.into(),
        ..Default::default()
    }
    .into()
}

fn request(request: &str, expected: serde_json::Value) -> Actions {
    Request {
        request: request.into(),
        expected_data: expected,
        ..Default::default()
    }
    .into()
}

fn in_txn(request: &str) -> Actions {
    Request {
        request: request.into(),
        txn: Some(0),
        ..Default::default()
    }
    .into()
}

fn commit(error: Option<&str>) -> Actions {
    TxnCommit {
        txn: 0,
        expected_error: error.map(str::to_owned),
        ..Default::default()
    }
    .into()
}

const USERS: &str = "type User { objectId: String @index age: Int note: String }";

fn users() -> Actions {
    request(
        r#"mutation { add_User(input: [
            {objectId: "a", age: 1},
            {objectId: "b", age: 2},
            {objectId: "c", age: 3}
        ]) { _docID } }"#,
        json!({ "add_User": m::length(3) }),
    )
}

fn stored(expected: serde_json::Value) -> Actions {
    request(
        "query { User(order: {objectId: ASC}) { objectId age note } }",
        json!({ "User": expected }),
    )
}

/// The index narrows the candidates; every condition of the filter still
/// decides, for an update and a delete alike.
#[test]
#[mantra_macros::req_test("defra.index.update.filter-through-index")]
fn an_indexed_in_filter_updates_only_the_documents_the_whole_filter_matches() {
    TestCase::from_actions(vec![
        collection(USERS),
        users(),
        request(
            r#"mutation {
                update_User(filter: {objectId: {_in: ["c", "a", "z"]}, age: {_gt: 1}}, input: {note: "x"}) {
                    objectId
                }
            }"#,
            json!({ "update_User": [{ "objectId": "c" }] }),
        ),
        request(
            r#"mutation {
                update_User(filter: {objectId: {_in: ["c", "a"]}}, input: {age: 9}) { objectId }
            }"#,
            json!({ "update_User": m::unordered(json!([{ "objectId": "a" }, { "objectId": "c" }])) }),
        ),
        request(
            r#"mutation { delete_User(filter: {objectId: {_eq: "b"}}) { objectId } }"#,
            json!({ "delete_User": [{ "objectId": "b" }] }),
        ),
        stored(json!([
            { "objectId": "a", "age": 9, "note": null },
            { "objectId": "c", "age": 9, "note": "x" },
        ])),
    ])
    .execute();
}

/// A later statement of one request finds what an earlier one wrote, which
/// the index in storage does not hold yet.
#[test]
#[mantra_macros::req_test("defra.index.update.filter-through-index")]
fn an_indexed_filter_update_sees_an_earlier_statement_of_its_request() {
    TestCase::from_actions(vec![
        collection(USERS),
        users(),
        request(
            r#"mutation {
                first: update_User(filter: {objectId: {_eq: "a"}}, input: {objectId: "z"}) { objectId }
                second: update_User(filter: {objectId: {_eq: "z"}}, input: {age: 5}) { objectId age }
            }"#,
            json!({
                "first": [{ "objectId": "z" }],
                "second": [{ "objectId": "z", "age": 5 }],
            }),
        ),
        stored(json!([
            { "objectId": "b", "age": 2, "note": null },
            { "objectId": "c", "age": 3, "note": null },
            { "objectId": "z", "age": 5, "note": null },
        ])),
    ])
    .execute();
}

/// The update decides on the field its filter compares and the one it
/// writes, not on the document's other fields: a concurrent write of
/// another field commits beside it.
#[test]
#[mantra_macros::req_test("defra.index.update.filter-through-index")]
fn a_concurrent_write_of_another_field_commits_beside_an_indexed_filter_update() {
    TestCase::from_actions(vec![
        collection(USERS),
        users(),
        TxnBegin::default().into(),
        in_txn(r#"mutation { update_User(filter: {objectId: {_eq: "a"}}, input: {age: 7}) { objectId } }"#),
        request(
            r#"mutation { update_User(filter: {age: {_eq: 1}}, input: {note: "n"}) { objectId } }"#,
            json!({ "update_User": [{ "objectId": "a" }] }),
        ),
        commit(None),
        stored(json!([
            { "objectId": "a", "age": 7, "note": "n" },
            { "objectId": "b", "age": 2, "note": null },
            { "objectId": "c", "age": 3, "note": null },
        ])),
    ])
    .execute();
}

/// A concurrent change of the indexed field the filter matched on fails the
/// update's commit: the document it decided on no longer matches.
#[test]
#[mantra_macros::req_test("defra.index.update.filter-through-index")]
fn a_concurrent_change_of_the_filtered_field_fails_an_indexed_filter_update() {
    TestCase::from_actions(vec![
        collection(USERS),
        users(),
        TxnBegin::default().into(),
        in_txn(r#"mutation { update_User(filter: {objectId: {_eq: "a"}}, input: {age: 7}) { objectId } }"#),
        request(
            r#"mutation { update_User(filter: {age: {_eq: 1}}, input: {objectId: "y"}) { objectId } }"#,
            json!({ "update_User": [{ "objectId": "y" }] }),
        ),
        commit(Some(CONFLICT)),
        stored(json!([
            { "objectId": "b", "age": 2, "note": null },
            { "objectId": "c", "age": 3, "note": null },
            { "objectId": "y", "age": 1, "note": null },
        ])),
    ])
    .execute();
}

/// An `_or` filter an index answers branch by branch yields its documents in
/// collection order, as the collection scan did, not in branch order.
#[test]
#[mantra_macros::req_test("defra.index.update.filter-through-index")]
fn an_indexed_or_filter_update_returns_its_documents_in_collection_order() {
    TestCase::from_actions(vec![
        collection(USERS),
        users(),
        request(
            r#"mutation {
                update_User(filter: {_or: [{objectId: {_eq: "c"}}, {objectId: {_eq: "a"}}]}, input: {note: "o"}) {
                    objectId
                }
            }"#,
            json!({ "update_User": [{ "objectId": "a" }, { "objectId": "c" }] }),
        ),
        stored(json!([
            { "objectId": "a", "age": 1, "note": "o" },
            { "objectId": "b", "age": 2, "note": null },
            { "objectId": "c", "age": 3, "note": "o" },
        ])),
    ])
    .execute();
}
