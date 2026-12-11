//! Per-collection DocID bitmap behavior (`defra.docid_bitmap.count`).
//!
//! The bitmap is opt-in, so the first scenario runs the same counts on a
//! collection without `@docIDBitmap`: every one of them scans, and the counts
//! are the scan's. The others carry the directive, and each count after the
//! first open comes from the rebuilt bitmap, so a bitmap that disagrees with
//! the documents fails the step. Go has no directive, so no scenario runs
//! under go-http (it warns on the unknown directive and counts from the rows).

use integration_test::actions::{
    Actions, AddCollection, AddDoc, DeleteDoc, GetCollections, NewNode, PatchCollection, PurgeDocs,
    Request, Restart, SetActiveCollectionVersion, TxnBegin, TxnCommit, UpdateDoc,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

/// The clients that know `@docIDBitmap`: Go treats it as an unknown, warned
/// directive.
const RUST: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn plain_collection() -> Actions {
    AddCollection {
        sdl: "type User { name: String age: Int }".into(),
        ..Default::default()
    }
    .into()
}

fn collection() -> Actions {
    AddCollection {
        sdl: "type User @docIDBitmap { name: String age: Int }".into(),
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

/// Without the directive the collection keeps no bitmap, so this scenario is
/// the scan's counts, and it is what makes the ones below meaningful.
#[test]
#[mantra_macros::req_test("defra.docid_bitmap.count")]
fn count_without_the_directive_scans() {
    TestCase::from_actions(vec![
        plain_collection(),
        count(0),
        add("alice", "alice"),
        add("bob", "bob"),
        count(2),
        delete("alice"),
        count(1),
    ])
    .execute();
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

/// A patch turns the bitmap on; the open that follows rebuilds it from the
/// documents the store already holds, and every count after it is the
/// bitmap's, so a stale or missing rebuild fails here.
#[test]
#[mantra_macros::req_test("defra.docid_bitmap.count")]
fn enabling_at_the_next_open_counts_the_stored_documents() {
    let mut case = TestCase::from_actions(vec![
        NewNode {
            database_dir: Some("".into()),
            ..Default::default()
        }
        .into(),
        plain_collection(),
        add("alice", "alice"),
        add("bob", "bob"),
        count(2),
        PatchCollection {
            patch: r#"[{"op": "add", "path": "/User/DocIDBitmap", "value": true}]"#.into(),
            ..Default::default()
        }
        .into(),
        // This open built no bitmap, so the count still scans.
        count(2),
        Restart::default().into(),
        // The next open rebuilt it from the two stored documents.
        count(2),
        add("carol", "carol"),
        count(3),
        delete("alice"),
        count(2),
    ]);
    case.client_types = Some(RUST);
    case.execute();
}

/// A patch that clears the flag drops the bitmap, and the count then scans.
#[test]
#[mantra_macros::req_test("defra.docid_bitmap.count")]
fn disabling_drops_the_bitmap_and_the_count_scans() {
    let mut case = TestCase::from_actions(vec![
        NewNode {
            database_dir: Some("".into()),
            ..Default::default()
        }
        .into(),
        collection(),
        add("alice", "alice"),
        add("bob", "bob"),
        count(2),
        PatchCollection {
            patch: r#"[{"op": "replace", "path": "/User/DocIDBitmap", "value": false}]"#.into(),
            ..Default::default()
        }
        .into(),
        count(2),
        Restart::default().into(),
        count(2),
    ]);
    case.client_types = Some(RUST);
    case.execute();
}

/// Enabling the bitmap on the active version turns it on for every version of
/// the collection, so activating an older version keeps the same count meaning.
#[test]
#[mantra_macros::req_test("defra.docid_bitmap.count")]
fn the_flag_written_on_one_version_holds_for_every_version() {
    let mut case = TestCase::from_actions(vec![
        NewNode {
            database_dir: Some("".into()),
            ..Default::default()
        }
        .into(),
        plain_collection(),
        GetCollections {
            collection_name: Some("User".into()),
            common: Common {
                capture: captures([("old", "/collections/0/VersionID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        add("alice", "alice"),
        count(1),
        // A new version, one more field, still unflagged.
        PatchCollection {
            patch: r#"[{"op": "add", "path": "/User/Fields/-", "value": {"Name": "nickname", "Kind": "String"}}]"#
                .into(),
            ..Default::default()
        }
        .into(),
        // The flag, written on the active version only.
        PatchCollection {
            patch: r#"[{"op": "add", "path": "/User/DocIDBitmap", "value": true}]"#.into(),
            ..Default::default()
        }
        .into(),
        // This open built nothing yet, so the count scans.
        count(1),
        Restart::default().into(),
        // The next open rebuilt the root's bitmap.
        count(1),
        // The root's older version carries the same flag, so activating it
        // keeps the bitmap and the count.
        SetActiveCollectionVersion {
            version_id: Text::reference("old"),
            ..Default::default()
        }
        .into(),
        count(1),
    ]);
    case.client_types = Some(RUST);
    case.execute();
}
