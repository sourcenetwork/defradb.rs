//! A historical relation read at a parent CID, beyond the Go-generated
//! scenarios: a CID an open transaction wrote, and a related document
//! deleted before the cutoff. Go renders the related document at its latest
//! state, so these run on the Rust clients only.

use integration_test::actions::{
    Actions, AddCollection, AddDoc, DeleteDoc, Request, TxnBegin, TxnCommit, UpdateDoc,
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
