//! The subjects a relation of a document policy may accept.

use integration_test::test_case::TestCase;

use super::super::create_gate::common::Action;
use super::common::{refused, CLIENTS};

fn run(actions: Vec<Action>) {
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

/// A note whose readers are `types`, under the policy's `actor` section
/// `actor`.
fn note(actor: &str, types: &str) -> String {
    format!(
        r#"
name: notes
{actor}resources:
- name: note
  relations:
  - name: reader
    types:
{types}  permissions:
  - name: read
    expr: reader
  - name: update
  - name: delete
"#
    )
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.typed_relations")]
fn a_relation_on_the_actor_resource_is_refused() {
    run(vec![refused(
        &note(
            "actor:\n  relations:\n  - name: member\n    types:\n    - actor\n",
            "    - actor\n    - actor->member\n",
        ),
        "the actor resource may not declare relations",
    )]);
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.usersets_in_policy")]
fn actor_individual_is_an_unknown_subject_type() {
    run(vec![refused(
        &note("", "    - actor:individual\n"),
        "unknown subject type 'actor:individual'",
    )]);
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.usersets_in_policy")]
fn a_wildcard_in_types_is_an_unknown_subject_type() {
    run(vec![refused(
        &note("", "    - actor\n    - \"*\"\n"),
        "unknown subject type '*'",
    )]);
}
