//! Demo 1 (`design/07-demos.md`) on one node with a second identity: the
//! owner grants a writer, the writer writes, a stamp makes the first write
//! permanent, the writer writes again, and the owner revokes the writer. The
//! write no stamp vouched for stops counting; the stamped one stays.

use integration_test::m;
use integration_test::test_case::TestCase;

use super::common::{
    finalize, grant, history, judged, marked_history, reads, revoke, start, write, Action, CLIENTS,
};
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

#[test]
#[mantra_macros::req_test("defra.acp.documents.verdicts")]
#[mantra_macros::req_test("defra.acp.documents.finalize")]
#[mantra_macros::req_test("defra.acp.documents.history")]
fn a_revoked_writers_unstamped_write_stops_counting_and_a_stamped_one_stays() {
    let mut actions = start(1, "draft");
    actions.extend([
        grant(1, "n", "writer", 2, Ok(false)),
        write(2, "seen", None),
        finalize(1, None),
        write(2, "unseen", None),
        reads(1, &["unseen"]),
        history(1, m::length(7)),
        marked_history(
            1,
            m::unordered(
                json!([{ "void": false }, { "void": false }, { "void": false }, { "void": false }]),
            ),
        ),
        revoke(1, "n", "writer", 2, true),
        judged(),
        reads(1, &["seen"]),
        history(1, m::length(5)),
        marked_history(
            1,
            m::unordered(
                json!([{ "void": false }, { "void": false }, { "void": false }, { "void": true }]),
            ),
        ),
        marked_history(3, json!([])),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.acp.documents.verdicts")]
#[mantra_macros::req_test("defra.acp.documents.finalize")]
fn a_finalizers_stamp_keeps_a_revoked_writers_work() {
    let mut actions = start(1, "draft");
    actions.extend([
        grant(1, "n", "writer", 2, Ok(false)),
        grant(1, "n", "finalizer", 3, Ok(false)),
        write(2, "seen", None),
        finalize(3, None),
        write(2, "unseen", None),
        revoke(1, "n", "writer", 2, true),
        judged(),
        reads(1, &["seen"]),
        reads(3, &["seen"]),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.acp.documents.verdicts")]
fn without_a_stamp_a_revoked_writers_writes_all_stop_counting() {
    let mut actions = start(1, "draft");
    actions.extend([
        grant(1, "n", "writer", 2, Ok(false)),
        write(2, "first", None),
        write(2, "second", None),
        revoke(1, "n", "writer", 2, true),
        judged(),
        reads(1, &["draft"]),
    ]);
    run(actions);
}

/// Through `defra client`: a stamp by the owner keeps the writer's work.
#[test]
#[mantra_macros::req_test("defra.acp.documents.finalize")]
fn the_cli_stamps_a_document() {
    let mut actions = start(1, "draft");
    actions.extend([
        grant(1, "n", "writer", 2, Ok(false)),
        write(2, "seen", None),
        finalize(1, None),
        revoke(1, "n", "writer", 2, true),
        judged(),
        reads(1, &["seen"]),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(&[integration_test::ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}
