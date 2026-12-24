//! A read check gives the permissions the policy's log gives: a link a
//! create carries passes `read` on, a grant of the link relation naming a
//! document does not, and a grant to everyone reaches an anonymous caller.

use integration_test::actions::{AddCollection, AddDACActorRelationship, AddDoc, Request};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

use super::super::create_gate::common::sdl;
use super::common::{add, grant, Action, CLIENTS};

/// Notes that read through their parent.
const POLICY: &str = r#"
name: linked
resources:
- name: note
  relations:
  - name: reader
    types:
    - actor
  - name: parent
    types:
    - note
  permissions:
  - name: read
    expr: reader + parent->read
  - name: share
    expr: reader + parent->read
  - name: decrypt
    expr: reader + parent->read
  - name: finalize
  - name: update
  - name: delete
"#;

fn as_seed(seed: Option<u64>) -> Common {
    Common {
        identity_seed: seed,
        ..Default::default()
    }
}

fn notes() -> Action {
    AddCollection {
        sdl: sdl(
            r#"type Notes @policy(id: "{p}", resource: "note") {
                text: String
                parent: Notes @immutable @policy(relation: "parent")
            }"#,
            &["p"],
        ),
        common: as_seed(Some(1)),
        ..Default::default()
    }
    .into()
}

/// Identity 1 adds a note, captured as `name`.
fn note(text: &str, name: &str) -> Action {
    AddDoc {
        collection: "Notes".into(),
        doc_map: Some(json!({ "text": text })),
        common: Common {
            identity_seed: Some(1),
            capture: captures([(name, "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// Identity 1 adds a note whose parent is the note captured as `parent`.
fn child(text: &str, parent: &str) -> Action {
    Request {
        request: sdl(
            &format!(
                r#"mutation {{ add_Notes(input: {{text: "{text}", parent: "{{{parent}}}"}}) {{ text }} }}"#
            ),
            &[parent],
        ),
        expected_data: json!({ "add_Notes": [{ "text": text }] }),
        common: as_seed(Some(1)),
        ..Default::default()
    }
    .into()
}

/// The texts of the notes identity `seed` (anonymous for `None`) reads.
fn reads(seed: Option<u64>, texts: &[&str]) -> Action {
    let notes: Vec<Value> = texts.iter().map(|text| json!({ "text": text })).collect();
    Request {
        request: "query { Notes(order: {text: ASC}) { text } }".into(),
        expected_data: json!({ "Notes": notes }),
        common: as_seed(seed),
        ..Default::default()
    }
    .into()
}

/// Identity 1 grants `relation` on the note captured as `doc` to `target`.
fn grant_to(doc: &str, relation: &str, target: Text) -> Action {
    AddDACActorRelationship {
        target_actor: Some(target),
        collection: "Notes".into(),
        doc_id: Text::reference(doc),
        relation: relation.into(),
        expected_data: json!({ "existedAlready": false }),
        common: as_seed(Some(1)),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.acp.documents.read_decided_by_the_policy")]
fn a_link_carries_read_and_a_bare_object_grant_does_not() {
    let mut actions = add(POLICY, "p", 1);
    actions.extend([
        notes(),
        note("P", "top"),
        child("C", "top"),
        note("D", "d"),
        grant(1, "top", "reader", 2, Ok(false)),
        grant_to(
            "d",
            "parent",
            Text::concat([Text::from("note:"), Text::reference("top")]),
        ),
        reads(Some(2), &["C", "P"]),
        reads(Some(1), &["C", "D", "P"]),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.acp.documents.read_decided_by_the_policy")]
fn a_grant_to_everyone_reaches_an_anonymous_caller() {
    let mut actions = add(POLICY, "p", 1);
    actions.extend([
        notes(),
        note("P", "top"),
        child("C", "top"),
        note("D", "d"),
        grant_to("top", "reader", Text::from("*")),
        reads(None, &["C", "P"]),
        reads(Some(3), &["C", "P"]),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}
