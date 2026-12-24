//! A stamp always needs an identity: a caller with none stamps nothing, not
//! a document the node owns because it was created with no identity, and not
//! one whose `finalize` a grant gives to everyone.

use integration_test::actions::{
    AddDACActorRelationship, AddDoc, FinalizeDocument, NewNode, UpdateDoc,
};
use integration_test::m;
use integration_test::scenario::identity::NODE_IDENTITY_BASE;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

use super::common::{add, notes, reads, Action, CLIENTS, POLICY};

const NODE_SEED: u64 = 41;

/// The node's own identity, as a caller.
const NODE: u64 = NODE_IDENTITY_BASE + NODE_SEED;

const ANONYMOUS_REFUSED: &str =
    "is refused: a stamp needs a caller identity, even where everyone holds finalize";

fn run(actions: Vec<Action>) {
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

/// A node with an identity on which identity 1 defines `Notes`.
fn start() -> Vec<Action> {
    let mut actions: Vec<Action> = vec![NewNode {
        node_identity_seed: Some(NODE_SEED),
        ..Default::default()
    }
    .into()];
    actions.extend(add(POLICY, "p", 1));
    actions.push(notes("p", 1));
    actions
}

/// A note added with no identity, which the node owns, captured as `n`.
fn anonymous_note(text: &str) -> Action {
    AddDoc {
        collection: "Notes".into(),
        doc_map: Some(json!({ "text": text })),
        common: Common {
            capture: captures([("n", "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// The note stamped by `seed`, or with no identity.
fn finalize(seed: Option<u64>, expected_error: Option<&str>) -> Action {
    let expected_data = match expected_error {
        Some(_) => Value::Null,
        None => json!({ "CID": m::cid() }),
    };
    FinalizeDocument {
        collection: "Notes".into(),
        doc_id: Text::reference("n"),
        expected_data,
        expected_error: expected_error.map(str::to_owned),
        common: Common {
            identity_seed: seed,
            ..Default::default()
        },
    }
    .into()
}

/// The note's text set with no identity.
fn anonymous_write(text: &str, expected_error: Option<&str>) -> Action {
    UpdateDoc {
        collection: "Notes".into(),
        doc_id: Text::reference("n"),
        doc_map: json!({ "text": text }),
        expected_error: expected_error.map(str::to_owned),
        ..Default::default()
    }
    .into()
}

/// The node owns the note an anonymous caller added. The anonymous caller
/// may neither update it nor stamp it; the node's own identity stamps it.
#[test]
#[mantra_macros::req_test("defra.acp.documents.finalize")]
fn an_anonymous_caller_is_refused_a_stamp_of_the_nodes_document() {
    let mut actions = start();
    actions.extend([
        anonymous_note("draft"),
        anonymous_write(
            "by nobody",
            Some("document not found or not authorized to access"),
        ),
        finalize(None, Some(ANONYMOUS_REFUSED)),
        finalize(Some(NODE), None),
        reads(NODE, &["draft"]),
    ]);
    run(actions);
}

/// A grant to everyone makes every identity a finalizer of identity 1's
/// note, and still not an anonymous caller.
#[test]
#[mantra_macros::req_test("defra.acp.documents.finalize")]
fn a_grant_to_everyone_does_not_let_an_anonymous_caller_stamp() {
    let mut actions = start();
    actions.extend([
        AddDoc {
            collection: "Notes".into(),
            doc_map: Some(json!({ "text": "draft" })),
            common: Common {
                identity_seed: Some(1),
                capture: captures([("n", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        finalize(None, Some(ANONYMOUS_REFUSED)),
        AddDACActorRelationship {
            target_actor: Some(Text::from("*")),
            collection: "Notes".into(),
            doc_id: Text::reference("n"),
            relation: "finalizer".into(),
            expected_data: json!({ "existedAlready": false }),
            common: Common {
                identity_seed: Some(1),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        finalize(None, Some(ANONYMOUS_REFUSED)),
        finalize(Some(2), None),
    ]);
    run(actions);
}
