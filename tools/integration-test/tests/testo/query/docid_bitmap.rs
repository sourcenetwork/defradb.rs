//! Per-collection DocID bitmap behavior (`defra.docid_bitmap.count`).
//!
//! The bitmap is opt-in, so the first scenario runs the same counts on a
//! collection without `@docIDBitmap`: every one of them scans, and the counts
//! are the scan's. The others carry the directive, and each count after the
//! first open comes from the rebuilt bitmap, so a bitmap that disagrees with
//! the documents fails the step. Go has no directive, so no scenario runs
//! under go-http (it warns on the unknown directive and counts from the rows).

use integration_test::actions::shared::Lens;
use integration_test::actions::{
    Actions, AddCollection, AddDoc, CompiledQueryReport, ConfigureMigration, DeleteCollection,
    DeleteDoc, GetCollections, NewNode, PatchCollection, PurgeDocs, Request, Restart,
    SetActiveCollectionVersion, TxnBegin, TxnCommit, UpdateDoc,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::{m, ClientType};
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
    let mut case = TestCase::from_actions(vec![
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
    ]);
    // Go refuses the directive, so these run where a bitmap can be kept.
    case.client_types = Some(RUST);
    case.execute();
}

/// A purged document leaves the count, and the same content added again
/// enters it.
#[test]
#[mantra_macros::req_test("defra.docid_bitmap.count")]
fn count_follows_purge_and_re_add() {
    let mut case = TestCase::from_actions(vec![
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
    ]);
    case.client_types = Some(RUST);
    case.execute();
}

/// An explicit transaction counts its own uncommitted creates; a count
/// outside it does not until it commits.
#[test]
#[mantra_macros::req_test("defra.docid_bitmap.count")]
fn count_in_a_transaction_sees_its_own_creates() {
    let mut case = TestCase::from_actions(vec![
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
    ]);
    case.client_types = Some(RUST);
    case.execute();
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

/// A default node compiles the queries it runs, so this is the path a user's
/// unfiltered `COUNT` takes. A compiled plan must not answer a flagged
/// collection's count from its own scan: the bitmap answers it instead, which
/// the report below shows (`answered` stays 0 for the flagged count, while an
/// unflagged one is compiled and answered as before). Reverting the decline in
/// `lower_top_level_aggregate` makes the first report read `answered: 1`.
#[test]
#[mantra_macros::req_test("defra.docid_bitmap.count")]
fn a_compiled_plan_does_not_shadow_the_bitmap_count() {
    let mut case = TestCase::from_actions(vec![
        NewNode {
            compiled_queries: Some(true),
            ..Default::default()
        }
        .into(),
        collection(),
        add("alice", "alice"),
        add("bob", "bob"),
        count(2),
        CompiledQueryReport {
            expected_data: m::object(json!({ "enabled": true, "answered": 0 })),
            ..Default::default()
        }
        .into(),
        delete("alice"),
        // The same request text again: a remembered plan would answer it from
        // its own scan, and none is kept for a flagged count.
        count(1),
        CompiledQueryReport {
            expected_data: m::object(json!({ "enabled": true, "answered": 0, "repeated": 0 })),
            ..Default::default()
        }
        .into(),
    ]);
    case.client_types = Some(&[ClientType::InProcess]);
    case.execute();
}

/// The same counts with compiled queries off, so the numbers are the bitmap's
/// on both node configurations: a bitmap that disagreed with the rows fails
/// here and above.
#[test]
#[mantra_macros::req_test("defra.docid_bitmap.count")]
fn the_bitmap_answers_the_same_count_with_compiled_queries_off() {
    let mut case = TestCase::from_actions(vec![
        NewNode {
            compiled_queries: Some(false),
            ..Default::default()
        }
        .into(),
        collection(),
        add("alice", "alice"),
        add("bob", "bob"),
        count(2),
        delete("alice"),
        count(1),
    ]);
    case.client_types = Some(&[ClientType::InProcess]);
    case.execute();
}

/// A patch that changes a field and sets the flag in the same call persists
/// one value of the flag on every version of the root, so the next patch of
/// that collection is not refused and the next open rebuilds the bitmap.
#[test]
#[mantra_macros::req_test("defra.docid_bitmap.count")]
fn setting_the_flag_with_a_field_change_persists_it_on_the_old_version() {
    let mut case = TestCase::from_actions(vec![
        NewNode {
            database_dir: Some("".into()),
            ..Default::default()
        }
        .into(),
        plain_collection(),
        add("alice", "alice"),
        count(1),
        // One call: a new field, and the flag.
        PatchCollection {
            patch: r#"[
                {"op":"add","path":"/User/Fields/-","value":{"Name":"nickname","Kind":"String"}},
                {"op":"add","path":"/User/DocIDBitmap","value":true}
            ]"#
            .into(),
            ..Default::default()
        }
        .into(),
        // A later patch of the same collection is accepted: its versions agree
        // on the flag the first patch wrote.
        PatchCollection {
            patch:
                r#"[{"op":"add","path":"/User/Fields/-","value":{"Name":"notes","Kind":"String"}}]"#
                    .into(),
            ..Default::default()
        }
        .into(),
        Restart::default().into(),
        // The open rebuilt the root's bitmap from the stored document.
        count(1),
        add("bob", "bob"),
        count(2),
    ]);
    case.client_types = Some(RUST);
    case.execute();
}

/// A patch is not refused by a migration placeholder of the same collection:
/// the placeholder carries the source's collection ID without the flag, and
/// skipping it keeps the root-consistency check for real versions.
#[test]
#[mantra_macros::req_test("defra.docid_bitmap.count")]
fn a_migration_placeholder_does_not_refuse_a_patch_of_a_flagged_collection() {
    let mut case = TestCase::from_actions(vec![
        NewNode {
            database_dir: Some("".into()),
            ..Default::default()
        }
        .into(),
        collection(),
        GetCollections {
            collection_name: Some("User".into()),
            common: Common {
                capture: captures([("version", "/collections/0/VersionID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        // A migration registered for a future version ID pre-registers a
        // placeholder of the collection, unflagged, beside the flagged version.
        ConfigureMigration {
            source_version_id: Text::reference("version"),
            destination_version_id: Text::from(
                "bafyreiciz2hrrmt7ritk5gf5fyruw46v2tfhq5dc7qto4wgpzluben2smv",
            ),
            lens: Lens {
                lenses: Some(vec![]),
            },
            ..Default::default()
        }
        .into(),
        // The patch of the flagged collection is accepted.
        PatchCollection {
            patch: r#"[{"op":"add","path":"/User/Fields/-","value":{"Name":"nickname","Kind":"String"}}]"#
                .into(),
            ..Default::default()
        }
        .into(),
        add("alice", "alice"),
        count(1),
        Restart::default().into(),
        count(1),
    ]);
    case.client_types = Some(RUST);
    case.execute();
}

/// Deleting a collection drops its bitmap and its built marker, so a schema
/// added again under the same name, and so the same root, starts without the
/// old bitmap. Until the next open rebuilds one for the re-added collection,
/// its count scans: the two rows the store holds, not a stale empty bitmap.
#[test]
#[mantra_macros::req_test("defra.docid_bitmap.count")]
fn deleting_a_collection_drops_its_bitmap() {
    let mut case = TestCase::from_actions(vec![
        NewNode {
            database_dir: Some("".into()),
            ..Default::default()
        }
        .into(),
        collection(),
        add("alice", "alice"),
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
        DeleteCollection {
            names: vec!["User".into()],
            ..Default::default()
        }
        .into(),
        // The same schema, without the directive: this root keeps no bitmap.
        plain_collection(),
        add("alice", "alice_again"),
        add("bob", "bob"),
        count(2),
        // Turning the flag on takes the next open's rebuild. This open built
        // no bitmap for the re-added root, so the count scans two rows; a
        // bitmap the deleted collection left behind would answer zero.
        PatchCollection {
            patch: r#"[{"op": "add", "path": "/User/DocIDBitmap", "value": true}]"#.into(),
            ..Default::default()
        }
        .into(),
        count(2),
        Restart::default().into(),
        count(2),
        add("carol", "carol"),
        count(3),
    ]);
    case.client_types = Some(RUST);
    case.execute();
}
