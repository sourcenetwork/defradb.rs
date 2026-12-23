//! A historical relation read at a parent CID, beyond the Go-generated
//! scenarios: a CID an open transaction wrote, with and without the
//! transaction's own related writes, a related document deleted before the
//! cutoff, and a related version a retention prune removed. Go renders the
//! related document at its latest state, so these run on the Rust clients
//! only.

use integration_test::actions::{
    Actions, AddCollection, AddDoc, DeleteDoc, PruneHistory, Request, TxnBegin, TxnCommit,
    UpdateDoc,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn setup() -> Vec<Actions> {
    vec![
        AddCollection {
            sdl: r#"
                type Book { name: String rating: Float author: Author }
                type Author { name: String age: Int published: [Book] }
            "#
            .into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Author".into(),
            doc_map: Some(json!({ "name": "John", "age": 65 })),
            common: Common {
                capture: captures([("author", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Book".into(),
            doc_map: Some(json!({ "name": "Book", "rating": 4.9, "_authorID": m::r("author") })),
            common: Common {
                capture: captures([("book", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ]
}

fn update_book(txn: Option<usize>) -> Actions {
    UpdateDoc {
        collection: "Book".into(),
        doc_id: Text::reference("book"),
        doc_map: json!({ "rating": 4.5 }),
        txn,
        expected_data: json!({}),
        ..Default::default()
    }
    .into()
}

fn capture_book_cid(txn: Option<usize>) -> Actions {
    Request {
        request: Text::concat([
            Text::from(r#"query { Book(docID: ""#),
            Text::reference("book"),
            Text::from(r#"") { _version { cid } } }"#),
        ]),
        txn,
        common: Common {
            capture: captures([("cid", "/data/Book/0/_version/0/cid")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn book_at_cid(txn: Option<usize>, author: serde_json::Value) -> Actions {
    Request {
        request: Text::concat([
            Text::from(r#"query { Book(cid: ""#),
            Text::reference("cid"),
            Text::from(r#"", docID: ""#),
            Text::reference("book"),
            Text::from(r#"") { rating author { name age } } }"#),
        ]),
        txn,
        expected_data: json!({ "Book": [{ "rating": 4.5, "author": author }] }),
        ..Default::default()
    }
    .into()
}

/// A CID the open transaction wrote resolves its relation inside that
/// transaction, before it commits.
#[test]
#[mantra_macros::req_test("go.query.one_to_many.time-travel")]
fn a_cid_written_in_the_transaction_resolves_its_relation() {
    let mut actions = setup();
    actions.extend([
        TxnBegin::default().into(),
        update_book(Some(0)),
        capture_book_cid(Some(0)),
        book_at_cid(Some(0), json!({ "name": "John", "age": 65 })),
        TxnCommit {
            txn: 0,
            ..Default::default()
        }
        .into(),
        book_at_cid(None, json!({ "name": "John", "age": 65 })),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// A related document deleted before the cutoff resolves to null.
#[test]
#[mantra_macros::req_test("go.query.one_to_many.time-travel")]
fn a_related_document_deleted_before_the_cutoff_is_null() {
    let mut actions = setup();
    actions.extend([
        DeleteDoc {
            collection: "Author".into(),
            doc_id: Text::reference("author"),
            ..Default::default()
        }
        .into(),
        update_book(None),
        capture_book_cid(None),
        book_at_cid(None, json!(null)),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// A CID the open transaction wrote takes everything committed plus the
/// transaction's own writes as its cutoff, so it sees an author update the
/// transaction made before it, and after the commit the same CID does too.
#[test]
#[mantra_macros::req_test("go.query.one_to_many.time-travel")]
fn a_cid_written_in_the_transaction_sees_the_transactions_related_writes() {
    let mut actions = setup();
    actions.extend([
        TxnBegin::default().into(),
        UpdateDoc {
            collection: "Author".into(),
            doc_id: Text::reference("author"),
            doc_map: json!({ "age": 66 }),
            txn: Some(0),
            expected_data: json!({}),
            ..Default::default()
        }
        .into(),
        update_book(Some(0)),
        capture_book_cid(Some(0)),
        book_at_cid(Some(0), json!({ "name": "John", "age": 66 })),
        TxnCommit {
            txn: 0,
            ..Default::default()
        }
        .into(),
        book_at_cid(None, json!({ "name": "John", "age": 66 })),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// A related version a retention prune removed fails the read with the
/// history-pruned error, as the parent's own pruned version does.
#[test]
#[mantra_macros::req_test("go.query.one_to_many.time-travel")]
fn a_pruned_related_version_fails_with_history_pruned() {
    let mut actions = vec![AddCollection {
        sdl: r#"
                type Book { name: String rating: Float author: Author }
                type Author @retention(maxDepth: 1) { name: String age: Int published: [Book] }
            "#
        .into(),
        ..Default::default()
    }
    .into()];
    actions.extend(setup().into_iter().skip(1));
    actions.extend([
        update_book(None),
        capture_book_cid(None),
        UpdateDoc {
            collection: "Author".into(),
            doc_id: Text::reference("author"),
            doc_map: json!({ "age": 66 }),
            expected_data: json!({}),
            ..Default::default()
        }
        .into(),
        UpdateDoc {
            collection: "Author".into(),
            doc_id: Text::reference("author"),
            doc_map: json!({ "age": 67 }),
            expected_data: json!({}),
            ..Default::default()
        }
        .into(),
        PruneHistory {
            collection: "Author".into(),
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from(r#"query { Book(cid: ""#),
                Text::reference("cid"),
                Text::from(r#"", docID: ""#),
                Text::reference("book"),
                Text::from(r#"") { rating author { name age } } }"#),
            ]),
            expected_error: Some(
                "its history was pruned to the collection's @retention depth".into(),
            ),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}
