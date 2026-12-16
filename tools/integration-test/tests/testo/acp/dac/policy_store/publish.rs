//! The owner publishes later revisions, checked against those they follow.

use integration_test::m;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

use super::common::{
    add, grown, publish, reversed, revisions, signing_node, Action, CLIENTS, FIRST,
};

fn run(actions: Vec<Action>, clients: &'static [ClientType]) {
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(clients),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_store.publish_revision")]
fn a_revision_follows_the_current_one_and_becomes_current() {
    let mut actions = add(FIRST, "p", 1);
    actions.extend([
        publish(
            "p",
            None,
            &grown(),
            1,
            Ok(json!({
                "PolicyID": m::r("p"),
                "CID": m::cid(),
                "Follows": m::r("p_genesis"),
                "Owner": m::nonempty_string(),
                "State": "current",
            })),
            Some("second"),
        ),
        revisions(
            "p",
            json!([
                { "CID": m::r("p_genesis"), "State": "inForce", "PolicyID": m::r("p"), "Owner": m::nonempty_string() },
                { "CID": m::r("second"), "Follows": m::r("p_genesis"), "State": "current", "PolicyID": m::r("p"), "Owner": m::nonempty_string() },
            ]),
        ),
    ]);
    run(actions, CLIENTS);
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.revisions")]
#[mantra_macros::req_test("defra.acp.policy_store.publish_revision")]
fn a_revision_that_reverses_a_dependency_is_refused() {
    let mut actions = add(FIRST, "p", 1);
    actions.extend([
        publish(
            "p",
            None,
            &reversed(),
            1,
            Err("together with the earlier revisions of the policy: management is not a hierarchy: group.member is managed by group.admin, group.admin accepts doc->admin, doc.admin accepts group->member"),
            None,
        ),
        revisions(
            "p",
            json!([{ "CID": m::r("p_genesis"), "State": "current", "PolicyID": m::r("p"), "Owner": m::nonempty_string() }]),
        ),
    ]);
    run(actions, CLIENTS);
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.delete_owner_only")]
fn a_revision_that_grants_delete_is_refused() {
    let granted = FIRST.replacen(
        "  - name: update\n  - name: delete\n",
        "  - name: update\n  - name: delete\n    expr: admin\n",
        1,
    );
    let mut actions = add(FIRST, "p", 1);
    actions.extend([
        publish(
            "p",
            None,
            &granted,
            1,
            Err("the delete permission of resource 'doc' must have no expression: only a document's owner deletes it (found \"admin\")"),
            None,
        ),
        revisions(
            "p",
            json!([{ "CID": m::r("p_genesis"), "State": "current", "PolicyID": m::r("p"), "Owner": m::nonempty_string() }]),
        ),
    ]);
    run(actions, CLIENTS);
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_store.publish_revision")]
fn a_revision_that_breaks_a_rule_alone_is_refused() {
    let mut actions = add(FIRST, "p", 1);
    actions.push(publish(
        "p",
        None,
        &FIRST.replace("    types:\n    - actor\n    - doc->admin\n", ""),
        1,
        Err("relation 'group.admin' declares no types"),
        None,
    ));
    run(actions, CLIENTS);
}

/// In process the caller signs with its own key; over HTTP the node signs
/// for it. Either way the policy is its caller's, and nobody else revises it.
#[test]
#[mantra_macros::req_test("defra.acp.policy_store.publish_revision")]
#[mantra_macros::req_test("defra.acp.policy_store.owner")]
fn only_the_owner_publishes_a_revision() {
    let mut actions = vec![signing_node()];
    actions.extend(add(FIRST, "p", 1));
    actions.extend([
        publish(
            "p",
            None,
            &grown(),
            2,
            Err(&format!(
                "publishes its revisions: the owner is {}, but this revision is published by {}",
                integration_test::scenario::identity::did(1),
                integration_test::scenario::identity::did(2)
            )),
            None,
        ),
        publish("p", None, &grown(), 1, Ok(m::nonempty()), None),
    ]);
    run(actions, CLIENTS);
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_store.publish_revision")]
fn a_revision_of_an_unknown_policy_or_after_an_unknown_revision_is_refused() {
    let mut actions = add(FIRST, "p", 1);
    actions.extend(add(&FIRST.replace("name: shared", "name: other"), "q", 1));
    actions.extend([
        publish("q_genesis", None, &grown(), 1, Err("is not held"), None),
        publish("p", Some("q_genesis"), &grown(), 1, Err("of policy"), None),
    ]);
    run(actions, CLIENTS);
}
