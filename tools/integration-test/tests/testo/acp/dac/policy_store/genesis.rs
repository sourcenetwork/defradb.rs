//! Adding a policy publishes its genesis, whose CID and nonce give the ID.

use integration_test::actions::shared::KeyType;
use integration_test::actions::{AddDACPolicy, NewNode};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

use super::common::{add, revisions, Action, CLIENTS, FIRST};

fn node(name: &str) -> Action {
    NewNode {
        enable_signing: true,
        key_type: Some(KeyType::Secp256k1),
        common: Common {
            node: Some(name.into()),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn add_on(node: &str, seed: u64, expected: serde_json::Value, capture: Option<&str>) -> Action {
    AddDACPolicy {
        policy: FIRST.into(),
        expected_data: expected,
        common: Common {
            node: Some(node.into()),
            identity_seed: Some(seed),
            capture: capture
                .map(|name| captures([(name, "/policyID")]))
                .unwrap_or_default(),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_store.genesis")]
fn the_policy_id_commits_to_its_owner() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            node("db0"),
            node("db1"),
            node("db2"),
            add_on(
                "db0",
                1,
                json!({ "policyID": m::nonempty_string() }),
                Some("p"),
            ),
            add_on("db1", 1, json!({ "policyID": m::r("p") }), None),
            add_on("db2", 2, json!({ "policyID": m::not(m::r("p")) }), None),
        ],
        client_types: Some(&[ClientType::InProcess]),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_store.genesis")]
#[mantra_macros::req_test("defra.acp.policy_store.owner")]
fn an_added_policy_holds_one_revision_its_owner_signed() {
    let mut actions = vec![super::common::signing_node()];
    actions.extend(add(FIRST, "p", 1));
    actions.push(revisions(
        "p",
        json!([{
            "PolicyID": m::r("p"),
            "CID": m::r("p_genesis"),
            "Owner": integration_test::scenario::identity::did(1),
            "State": "current",
        }]),
    ));
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

/// A node that signs nothing holds no key of its callers: it signs the
/// genesis for its caller, who owns the policy all the same.
#[test]
#[mantra_macros::req_test("defra.acp.policy_store.genesis")]
#[mantra_macros::req_test("defra.acp.policy_store.owner")]
fn the_caller_owns_a_policy_the_node_signs_for_it() {
    let mut actions = add(FIRST, "p", 1);
    actions.extend([
        revisions(
            "p",
            json!([{
                "PolicyID": m::r("p"),
                "CID": m::r("p_genesis"),
                "Owner": integration_test::scenario::identity::did(1),
                "State": "current",
            }]),
        ),
        super::common::publish(
            "p",
            None,
            &super::common::grown(),
            2,
            Err(&format!(
                "but this revision is published by {}",
                integration_test::scenario::identity::did(2)
            )),
            None,
        ),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}
