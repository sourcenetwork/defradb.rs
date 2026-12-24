//! A document written by a caller the node attests, then by the node's own
//! identity: the node's blocks pin what the attested block pinned, so the
//! owner keeps writing and stamping.
//!
//! The harness's client identities hold no key on the node, so the node
//! attests their writes; the node's own identity signs with its own key.

use integration_test::actions::NewNode;
use integration_test::scenario::identity::NODE_IDENTITY_BASE;
use integration_test::test_case::TestCase;
use serde_json::json;

use super::common::{
    add, finalize, grant, marked_history, note, notes, reads, write, Action, CLIENTS, POLICY,
};

/// The node's identity seed.
const NODE_SEED: u64 = 40;

/// The node's own identity, as a caller.
const NODE: u64 = NODE_IDENTITY_BASE + NODE_SEED;

fn run(actions: Vec<Action>) {
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

/// Identity 1 publishes the policy, defines `Notes` and adds a note of its
/// own, so the log holds an operation the node attested; the node adds the
/// note `n` and makes identity 2 its writer.
fn start() -> Vec<Action> {
    let mut actions: Vec<Action> = vec![NewNode {
        node_identity_seed: Some(NODE_SEED),
        ..Default::default()
    }
    .into()];
    actions.extend(add(POLICY, "p", 1));
    actions.extend([
        notes("p", 1),
        note(1, "elsewhere", "o"),
        note(NODE, "draft", "n"),
        grant(NODE, "n", "writer", 2, Ok(false)),
    ]);
    actions
}

/// After the attested writer's update the node's own identity updates the
/// note again and stamps it; every block counts.
#[test]
#[mantra_macros::req_test("defra.acp.documents.pin_covers_parents")]
fn the_owner_writes_and_stamps_after_an_attested_writer() {
    let mut actions = start();
    actions.extend([
        write(2, "by two", None),
        write(NODE, "by the node", None),
        finalize(NODE, None),
        reads(NODE, &["by the node"]),
        reads(2, &["by the node"]),
        marked_history(
            NODE,
            json!([{ "void": false }, { "void": false }, { "void": false }, { "void": false }]),
        ),
    ]);
    run(actions);
}

/// The owner stamps straight on the attested writer's block, and the
/// writer's next update counts too.
#[test]
#[mantra_macros::req_test("defra.acp.documents.pin_covers_parents")]
fn the_owner_stamps_an_attested_writers_block() {
    let mut actions = start();
    actions.extend([
        write(2, "by two", None),
        finalize(NODE, None),
        write(2, "by two again", None),
        reads(NODE, &["by two again"]),
    ]);
    run(actions);
}
