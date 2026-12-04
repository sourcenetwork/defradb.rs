//! Per-collection DocID bitmap behavior (`defra.docid_bitmap.count`).
//!
//! Every client's unfiltered `COUNT` reads the bitmap, so each count below
//! comes from it and a wrong bitmap fails the step.

use integration_test::actions::{
    Actions, AddCollection, AddDoc, DeleteDoc, PurgeDocs, Request, TxnBegin, TxnCommit, UpdateDoc,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

fn collection() -> Actions {
    AddCollection {
        sdl: "type User { name: String age: Int }".into(),
        ..Default::default()
    }
    .into()
}

fn count_in(txn: Option<usize>, value: u64) -> Actions {
    Request {
        request: "query { COUNT(User: {}) }".into(),
        expected_data: json!({ "COUNT": value }),
        txn,
        common: Common {
            compare: Some(true),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn count(value: u64) -> Actions {
    count_in(None, value)
}

fn add_in(txn: Option<usize>, name: &str, capture: &str) -> Actions {
    AddDoc {
        collection: "User".into(),
        doc_map: Some(json!({ "name": name })),
        txn,
        common: Common {
            capture: captures([(capture, "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn add(name: &str, capture: &str) -> Actions {
    add_in(None, name, capture)
}

fn delete(capture: &str) -> Actions {
    DeleteDoc {
        collection: "User".into(),
        doc_id: Text::reference(capture),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.docid_bitmap.count")]
fn count_tracks_live_documents() {
    TestCase::from_actions(vec![
        collection(),
        count(0),
        add("alice", "alice"),
        add("bob", "bob"),
        count(2),
        UpdateDoc {
            collection: "User".into(),
            doc_id: Text::reference("bob"),
            doc_map: json!({ "age": 30 }),
            ..Default::default()
        }
        .into(),
        count(2),
        delete("alice"),
        count(1),
        Request {
            request: "mutation { truncate_User }".into(),
            expected_data: json!({ "truncate_User": true }),
            common: Common {
                compare: Some(true),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        count(0),
        add("bob", "bob_again"),
        count(1),
        add("carol", "carol"),
        count(2),
    ])
    .execute();
}

/// A purged document leaves the count, and the same content added again
/// enters it.
#[test]
#[mantra_macros::req_test("defra.docid_bitmap.count")]
fn count_follows_purge_and_re_add() {
    TestCase::from_actions(vec![
        collection(),
        add("alice", "alice"),
        add("bob", "bob"),
        PurgeDocs {
            collection: "User".into(),
            doc_ids: vec![Text::reference("alice")],
            expected_count: Some(1),
            ..Default::default()
        }
        .into(),
        count(1),
        add("alice", "alice_again"),
        count(2),
    ])
    .execute();
}

/// An explicit transaction counts its own uncommitted creates; a count
/// outside it does not until it commits.
#[test]
#[mantra_macros::req_test("defra.docid_bitmap.count")]
fn count_in_a_transaction_sees_its_own_creates() {
    TestCase::from_actions(vec![
        collection(),
        add("alice", "alice"),
        TxnBegin::default().into(),
        add_in(Some(0), "bob", "bob"),
        count_in(Some(0), 2),
        count(1),
        TxnCommit {
            txn: 0,
            ..Default::default()
        }
        .into(),
        count(2),
    ])
    .execute();
}
