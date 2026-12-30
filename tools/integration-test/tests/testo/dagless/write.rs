//! Creates, updates and deletes: the results of any other collection, and no
//! history behind them.

use integration_test::actions::{
    Actions, AddDoc, Request, Restart, Truncate, TxnBegin, TxnCommit, TxnDiscard,
};
use integration_test::m;
use integration_test::scenario::Text;
use serde_json::{json, Value};

use super::{add, collection, delete, request, run, update, USER};

const ALL: &str = "query { User(order: {name: ASC}) { name age } }";

fn in_txn(txn: usize, query: impl Into<Text>, expected_data: Value) -> Actions {
    Request {
        request: query.into(),
        txn: Some(txn),
        expected_data,
        ..Default::default()
    }
    .into()
}

/// An update writes over the last value, a smaller one too, and leaves the
/// fields it does not name; the document has no commit and no version.
#[test]
#[mantra_macros::req_test("defra.dagless.write")]
fn the_last_write_is_what_a_document_holds() {
    run(vec![
        collection(USER),
        add("User", "john", json!({ "name": "John", "age": 90 })),
        update("User", "john", json!({ "age": 100 })),
        update("User", "john", json!({ "age": 9 })),
        request(ALL, json!({ "User": [{ "name": "John", "age": 9 }] })),
        update("User", "john", json!({ "name": "Ada" })),
        update("User", "john", json!({ "age": null })),
        request(ALL, json!({ "User": [{ "name": "Ada", "age": null }] })),
        request("query { _commits { cid } }", json!({ "_commits": [] })),
        request(
            Text::concat([
                Text::from("query { _commits(docID: \""),
                Text::reference("john"),
                Text::from("\") { cid } }"),
            ]),
            json!({ "_commits": [] }),
        ),
        request(
            "query { User { _docID _version { cid } } }",
            json!({ "User": [{ "_docID": m::r("john"), "_version": [] }] }),
        ),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.dagless.write")]
fn the_same_content_is_created_once() {
    run(vec![
        collection(USER),
        add("User", "john", json!({ "name": "John", "age": 21 })),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "age": 21, "name": "John" })),
            expected_error: Some("a document with the given ID already exists".into()),
            ..Default::default()
        }
        .into(),
        add("User", "older", json!({ "name": "John", "age": 22 })),
        request(
            "query { User(order: {age: ASC}) { _docID age } }",
            json!({ "User": [
                { "_docID": m::r("john"), "age": 21 },
                { "_docID": m::r("older"), "age": 22 },
            ] }),
        ),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.dagless.write")]
fn a_counter_adds_up_every_increment() {
    run(vec![
        collection(
            "type User @dagless {
                name: String
                balance: Int @crdt(type: pncounter)
                views: Int @crdt(type: pcounter)
            }",
        ),
        add(
            "User",
            "john",
            json!({ "name": "John", "balance": 10, "views": 1 }),
        ),
        update("User", "john", json!({ "balance": -4, "views": 2 })),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": "Bob", "views": -1 })),
            expected_error: Some("value cannot be negative".into()),
            ..Default::default()
        }
        .into(),
        update("User", "john", json!({ "balance": 1, "name": "Ada" })),
        request(
            "query { User { name balance views } }",
            json!({ "User": [{ "name": "Ada", "balance": 7, "views": 3 }] }),
        ),
    ]);
}

/// A transaction reads its own writes; nobody else sees them before it
/// commits, or ever once it is discarded.
#[test]
#[mantra_macros::req_test("defra.dagless.write")]
#[mantra_macros::req_test("defra.dagless.delete")]
fn a_transaction_commits_or_discards_its_writes_together() {
    let write = |txn: usize| {
        [
            in_txn(
                txn,
                r#"mutation { add_User(input: {name: "Bob", age: 5}) { name } }"#,
                json!({ "add_User": [{ "name": "Bob" }] }),
            ),
            in_txn(
                txn,
                r#"mutation { update_User(filter: {name: {_eq: "Bob"}}, input: {age: 6}) { age } }"#,
                json!({ "update_User": [{ "age": 6 }] }),
            ),
            in_txn(
                txn,
                r#"mutation { delete_User(filter: {name: {_eq: "John"}}) { name } }"#,
                json!({ "delete_User": [{ "name": "John" }] }),
            ),
            in_txn(txn, ALL, json!({ "User": [{ "name": "Bob", "age": 6 }] })),
            request(ALL, json!({ "User": [{ "name": "John", "age": 21 }] })),
        ]
    };
    let mut actions = vec![
        collection(USER),
        add("User", "john", json!({ "name": "John", "age": 21 })),
        TxnBegin::default().into(),
    ];
    actions.extend(write(0));
    actions.extend([
        TxnDiscard {
            txn: 0,
            ..Default::default()
        }
        .into(),
        request(ALL, json!({ "User": [{ "name": "John", "age": 21 }] })),
        TxnBegin::default().into(),
    ]);
    actions.extend(write(1));
    actions.extend([
        TxnCommit {
            txn: 1,
            ..Default::default()
        }
        .into(),
        request(ALL, json!({ "User": [{ "name": "Bob", "age": 6 }] })),
    ]);
    run(actions);
}

/// A transaction that read a document, by scanning the collection or by its
/// index, conflicts with a delete of it that commits first.
#[test]
#[mantra_macros::req_test("defra.dagless.write")]
fn a_transaction_conflicts_with_a_delete_of_what_it_read() {
    let mut actions = vec![collection(
        "type User @dagless { name: String @index age: Int }",
    )];
    for (txn, doc, read) in [
        (
            0,
            "scanned",
            "query { User(filter: {age: {_eq: 21}}) { name } }",
        ),
        (
            1,
            "indexed",
            r#"query { User(filter: {name: {_eq: "John"}}) { name } }"#,
        ),
    ] {
        actions.extend([
            add("User", doc, json!({ "name": "John", "age": 21 })),
            TxnBegin::default().into(),
            in_txn(txn, read, json!({ "User": [{ "name": "John" }] })),
            in_txn(
                txn,
                r#"mutation { add_User(input: {name: "Bob", age: 5}) { name } }"#,
                json!({ "add_User": [{ "name": "Bob" }] }),
            ),
            delete("User", doc),
            TxnCommit {
                txn,
                expected_error: Some("transaction conflict. Please retry".into()),
                ..Default::default()
            }
            .into(),
            request(ALL, json!({ "User": [] })),
        ]);
    }
    run(actions);
}

/// A deleted document leaves nothing: not itself, not its index entries, not
/// its ID, which the same content gets again.
#[test]
#[mantra_macros::req_test("defra.dagless.delete")]
fn a_deleted_document_leaves_nothing_and_can_be_created_again() {
    const DELETED: &str = "query { User(showDeleted: true) { name _deleted } }";
    const BY_NAME: &str = r#"query { User(filter: {name: {_eq: "John"}}) { _docID age } }"#;
    run(vec![
        collection("type User @dagless { name: String @index(unique: true) age: Int }"),
        add("User", "john", json!({ "name": "John", "age": 21 })),
        delete("User", "john"),
        request(DELETED, json!({ "User": [] })),
        request(BY_NAME, json!({ "User": [] })),
        add("User", "again", json!({ "name": "John", "age": 21 })),
        request(
            BY_NAME,
            json!({ "User": [{ "_docID": m::r("john"), "age": 21 }] }),
        ),
        request(
            r#"mutation { delete_User(filter: {age: {_gt: 20}}) { name } }"#,
            json!({ "delete_User": [{ "name": "John" }] }),
        ),
        add("User", "other", json!({ "name": "John", "age": 5 })),
        request(
            DELETED,
            json!({ "User": [{ "name": "John", "_deleted": false }] }),
        ),
    ]);
}

/// A restarted node still holds the documents, and an update after it lands on
/// top of the ones before. A truncate finds documents by their stored values,
/// and frees their content to be created again.
#[test]
#[mantra_macros::req_test("defra.dagless.write")]
#[mantra_macros::req_test("defra.dagless.delete")]
fn documents_survive_a_restart_and_a_truncate_removes_them() {
    let john = |capture: &str| add("User", capture, json!({ "name": "John", "age": 90 }));
    run(vec![
        collection(USER),
        john("john"),
        update("User", "john", json!({ "age": 50 })),
        Restart::default().into(),
        request(ALL, json!({ "User": [{ "name": "John", "age": 50 }] })),
        update("User", "john", json!({ "age": 9 })),
        request(ALL, json!({ "User": [{ "name": "John", "age": 9 }] })),
        Truncate {
            collection: "User".into(),
            ..Default::default()
        }
        .into(),
        request(ALL, json!({ "User": [] })),
        john("again"),
        request(ALL, json!({ "User": [{ "name": "John", "age": 90 }] })),
    ]);
}
