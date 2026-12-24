//! A subject may always delete a relationship naming itself
//! (`defra.acp.relationship_collection.leave`): a member leaves, and nothing
//! else follows from being a relationship's target.

use integration_test::actions::{AddDACActorRelationship, DeleteDACActorRelationship};
use integration_test::m;
use integration_test::scenario::identity::did;
use integration_test::scenario::{Common, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

use super::common::{add, grant, note, notes, operations, reads, revoke, Action, CLIENTS};

/// Notes whose readers may be the readers of another note, and admins who
/// manage the readers.
const POLICY: &str = r#"
name: notes
resources:
- name: note
  relations:
  - name: admin
    manages:
    - reader
    types:
    - actor
  - name: reader
    types:
    - actor
    - note->reader
  permissions:
  - name: read
    expr: reader + admin
  - name: share
    expr: reader + admin
  - name: decrypt
    expr: reader + admin
  - name: finalize
  - name: update
  - name: delete
"#;

const NOT_A_MANAGER: &str = "cannot delete relationship: actor is not a manager of relation";
const ADD_REFUSED: &str = "failed to add document actor relationship with acp";

fn run(actions: Vec<Action>) {
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

/// The policy, `Notes`, and identity 1's note `n`.
fn start() -> Vec<Action> {
    let mut actions = add(POLICY, "p", 1);
    actions.extend([notes("p", 1), note(1, "first", "n")]);
    actions
}

fn as_seed(seed: u64) -> Common {
    Common {
        identity_seed: Some(seed),
        ..Default::default()
    }
}

/// Identity `seed` deletes `relation` on note `doc` for the target `target`.
fn delete_for(
    seed: u64,
    doc: &str,
    relation: &str,
    target: Text,
    expected: Result<bool, &str>,
) -> Action {
    let (expected_data, expected_error) = match expected {
        Ok(found) => (json!({ "recordFound": found }), None),
        Err(error) => (Value::Null, Some(error.to_owned())),
    };
    DeleteDACActorRelationship {
        target_actor: Some(target),
        collection: "Notes".into(),
        doc_id: Text::reference(doc),
        relation: relation.into(),
        expected_data,
        expected_error,
        common: as_seed(seed),
        ..Default::default()
    }
    .into()
}

/// Identity `seed` deletes `relation` on note `doc` for identity `target`,
/// expecting `error`.
fn delete_refused(seed: u64, doc: &str, relation: &str, target: u64, error: &str) -> Action {
    DeleteDACActorRelationship {
        target_identity_seed: Some(target),
        collection: "Notes".into(),
        doc_id: Text::reference(doc),
        relation: relation.into(),
        expected_error: Some(error.to_owned()),
        common: as_seed(seed),
        ..Default::default()
    }
    .into()
}

/// Identity 1 grants `relation` on note `doc` to the target `target`.
fn grant_to(doc: &str, relation: &str, target: Text) -> Action {
    AddDACActorRelationship {
        target_actor: Some(target),
        collection: "Notes".into(),
        doc_id: Text::reference(doc),
        relation: relation.into(),
        expected_data: json!({ "existedAlready": false }),
        common: as_seed(1),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.acp.relationship_collection.leave")]
fn a_member_leaves_and_cannot_rejoin() {
    let mut actions = start();
    actions.extend([
        grant(1, "n", "reader", 2, Ok(false)),
        reads(2, &["first"]),
        revoke(2, "n", "reader", 2, true),
        reads(2, &[]),
        revoke(2, "n", "reader", 2, false),
        grant(2, "n", "reader", 2, Err(ADD_REFUSED)),
        reads(2, &[]),
        operations(
            "p",
            m::first_where(
                "Author",
                &did(2),
                m::object(json!({
                    "Action": { "Revoke": {
                        "Object": m::r("n"),
                        "Relation": "reader",
                        "Subject": { "Actor": did(2) },
                    }},
                    "State": "valid",
                    "Final": true,
                })),
            ),
        ),
        grant(1, "n", "reader", 2, Ok(false)),
        reads(2, &["first"]),
    ]);
    run(actions);
}

/// Only a target that is the caller itself: deleting someone else's
/// relationship, a relationship naming the readers of another note (of
/// which the caller is one), or one naming everyone keeps its refusal, and
/// the owner relation stays refused.
#[test]
#[mantra_macros::req_test("defra.acp.relationship_collection.leave")]
fn others_grants_usersets_and_everyone_stay_refused() {
    let mut actions = start();
    actions.extend([
        note(1, "second", "o"),
        grant(1, "n", "reader", 2, Ok(false)),
        grant(1, "o", "reader", 3, Ok(false)),
        delete_refused(3, "n", "reader", 2, NOT_A_MANAGER),
        grant_to(
            "n",
            "reader",
            Text::concat([
                Text::from("note:"),
                Text::reference("o"),
                Text::from("#reader"),
            ]),
        ),
        reads(3, &["first", "second"]),
        delete_for(
            3,
            "n",
            "reader",
            Text::concat([
                Text::from("note:"),
                Text::reference("o"),
                Text::from("#reader"),
            ]),
            Err(NOT_A_MANAGER),
        ),
        grant_to("n", "reader", Text::from("*")),
        delete_for(4, "n", "reader", Text::from("*"), Err(NOT_A_MANAGER)),
        reads(4, &["first"]),
        delete_refused(1, "n", "owner", 1, "cannot delete owner relation"),
        reads(2, &["first"]),
    ]);
    run(actions);
}

/// An admin that leaves `admin` grants nothing more; what it granted before
/// stays.
#[test]
#[mantra_macros::req_test("defra.acp.relationship_collection.leave")]
fn a_manager_who_leaves_grants_nothing_more() {
    let mut actions = start();
    actions.extend([
        grant(1, "n", "admin", 2, Ok(false)),
        grant(2, "n", "reader", 3, Ok(false)),
        revoke(2, "n", "admin", 2, true),
        reads(2, &[]),
        reads(3, &["first"]),
        grant(2, "n", "reader", 4, Err(ADD_REFUSED)),
        reads(4, &[]),
    ]);
    run(actions);
}
