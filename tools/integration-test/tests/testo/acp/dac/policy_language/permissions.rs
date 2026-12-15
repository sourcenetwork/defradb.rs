//! `finalize`, `read` implied by `update` and `finalize`, and the owner.

use integration_test::actions::AddDoc;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::json;

use super::super::create_gate::common::{add_collection, add_policy, Action};
use super::common::{grant, query_as, CLIENTS, NOTE};

/// Identity 1 adds the notes policy, the `Note` collection and the note
/// "plan".
fn a_note() -> Vec<Action> {
    vec![
        add_policy(NOTE, "notes"),
        add_collection(
            r#"type Note @policy(id: "{notes}", resource: "note") { title: String }"#,
            &["notes"],
            None,
        ),
        AddDoc {
            collection: "Note".into(),
            doc_map: Some(json!({ "title": "plan" })),
            common: Common {
                identity_seed: Some(1),
                capture: captures([("plan", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ]
}

const NOTES: &str = r#"query { Note { title } }"#;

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
#[mantra_macros::req_test("defra.acp.policy_language.implied_read")]
fn a_writer_and_a_finalizer_read_what_they_may_change() {
    let mut actions = a_note();
    actions.extend([
        query_as(2, NOTES, json!({ "Note": [] })),
        grant("Note", "plan", "writer", 2),
        grant("Note", "plan", "finalizer", 3),
        query_as(2, NOTES, json!({ "Note": [{ "title": "plan" }] })),
        query_as(3, NOTES, json!({ "Note": [{ "title": "plan" }] })),
        query_as(4, NOTES, json!({ "Note": [] })),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.finalize")]
fn a_resource_with_finalize_guards_a_collection() {
    let mut actions = a_note();
    actions.extend([
        grant("Note", "plan", "reader", 2),
        query_as(2, NOTES, json!({ "Note": [{ "title": "plan" }] })),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.owner_holds_all")]
fn the_owner_reads_and_updates_without_a_grant() {
    let mut actions = a_note();
    actions.extend([
        query_as(
            1,
            r#"mutation { update_Note(input: {title: "plan b"}) { title } }"#,
            json!({ "update_Note": [{ "title": "plan b" }] }),
        ),
        query_as(1, NOTES, json!({ "Note": [{ "title": "plan b" }] })),
    ]);
    run(actions);
}
