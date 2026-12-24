//! `_creator` under a document policy: the signer of the document's first
//! block, shown only with the document, and not taken from the log.

use integration_test::actions::{NewNode, Request, UpdateDoc};
use integration_test::scenario::identity::{did, NODE_IDENTITY_BASE};
use integration_test::scenario::{Common, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

use super::super::relationship_collection::common::{
    add, grant, note, notes, Action, CLIENTS, POLICY,
};

fn creators(seed: u64, expected: Value) -> Action {
    Request {
        request: "query { Notes { text _creator } }".into(),
        expected_data: json!({ "Notes": expected }),
        common: Common {
            identity_seed: Some(seed),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// The node's identity seed; acting as the node's own identity, a caller
/// signs with the node's key on every client, so the signer is known.
const NODE_SEED: u64 = 41;

/// The node's own identity, as a caller.
const NODE: u64 = NODE_IDENTITY_BASE + NODE_SEED;

#[test]
#[mantra_macros::req_test("defra.query.simple.creator")]
fn a_reader_sees_the_creator_and_a_stranger_sees_no_document() {
    let mut actions: Vec<Action> = vec![NewNode {
        node_identity_seed: Some(NODE_SEED),
        ..Default::default()
    }
    .into()];
    actions.extend(add(POLICY, "p", 1));
    actions.extend([
        notes("p", 1),
        note(NODE, "first", "n"),
        creators(NODE, json!([{ "text": "first", "_creator": did(NODE) }])),
        creators(2, json!([])),
        grant(NODE, "n", "reader", 2, Ok(false)),
        creators(2, json!([{ "text": "first", "_creator": did(NODE) }])),
        UpdateDoc {
            collection: "Notes".into(),
            doc_id: Text::reference("n"),
            doc_map: json!({ "text": "edited" }),
            common: Common {
                identity_seed: Some(NODE),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        creators(2, json!([{ "text": "edited", "_creator": did(NODE) }])),
        creators(3, json!([])),
        // The node holds no key of identity 3, so it signs 3's create and
        // attests 3 as its author: the signer is the node.
        note(3, "by three", "m"),
        creators(3, json!([{ "text": "by three", "_creator": did(NODE) }])),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}
