//! What a node refuses to write under a document policy.

use integration_test::test_case::TestCase;

use super::common::{
    finalize, grant, judged, marked_history, reads, start, write, Action, CLIENTS,
};
use integration_test::actions::DeleteDoc;
use integration_test::scenario::{Common, Text};
use serde_json::json;

fn run(actions: Vec<Action>) {
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

const NOT_FINALIZER: &str =
    "is refused: its author does not finalize the document in the relationship log";

#[test]
#[mantra_macros::req_test("defra.acp.documents.finalize")]
fn finalizing_without_standing_is_refused() {
    let mut actions = start(1, "draft");
    actions.push(finalize(3, Some(NOT_FINALIZER)));
    run(actions);
}

/// A writer who is not a finalizer is refused too, and writes nothing: the
/// note's history is its create and the writer's data alone.
#[test]
#[mantra_macros::req_test("defra.acp.documents.finalize")]
fn a_writer_who_is_not_a_finalizer_is_refused_a_stamp() {
    let mut actions = start(1, "draft");
    actions.extend([
        grant(1, "n", "writer", 2, Ok(false)),
        write(2, "by two", None),
        finalize(2, Some(NOT_FINALIZER)),
        marked_history(1, json!([{ "void": false }, { "void": false }])),
        grant(1, "n", "finalizer", 2, Ok(false)),
        finalize(2, None),
        reads(1, &["by two"]),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.acp.documents.delete_by_owner")]
fn only_the_owner_deletes_a_document() {
    let mut actions = start(1, "draft");
    actions.extend([
        grant(1, "n", "writer", 2, Ok(false)),
        DeleteDoc {
            collection: "Notes".into(),
            doc_id: Text::reference("n"),
            expected_error: Some("document not found or not authorized to access".to_owned()),
            common: Common {
                identity_seed: Some(2),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        reads(1, &["draft"]),
        DeleteDoc {
            collection: "Notes".into(),
            doc_id: Text::reference("n"),
            common: Common {
                identity_seed: Some(1),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        reads(1, &[]),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.acp.documents.pin")]
fn a_writer_writes_and_the_owner_reads_it() {
    let mut actions = start(1, "draft");
    actions.extend([
        grant(1, "n", "writer", 2, Ok(false)),
        write(2, "by two", None),
        judged(),
        reads(1, &["by two"]),
        reads(2, &["by two"]),
    ]);
    run(actions);
}
