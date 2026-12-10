//! A DAC policy records the DID that added it, and only that DID or a node
//! `add-dac-policy` holder may attach it with `@policy`. Go checks only that
//! the policy exists, so the refusal test is listed in
//! `.github/testo/divergences.txt`.
//!
//! Requirement: `defra.acp.dac.policy_author`.

use integration_test::actions::{
    AddCollection, AddDACPolicy, AddNACActorRelationship, Close, Start, TxnBegin, TxnCommit,
    TxnDiscard,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

const POLICY: &str = r#"
description: A Policy
name: Policy author
resources:
- name: users
  permissions:
  - name: delete
  - name: read
  - name: update
"#;

const REFUSAL: &str = "not authorized to attach policy";

fn seed(identity: u64) -> Common {
    Common {
        identity_seed: Some(identity),
        ..Default::default()
    }
}

/// A node NAC owns, identity 3 an `admin` and identity 4 holding only
/// `patch-collection`: enough to add a collection, so the refusal the last
/// test meets is the policy's author, not the collection's permission.
fn nac_node() -> Vec<integration_test::actions::Actions> {
    vec![
        Close {
            keep_data: true,
            ..Default::default()
        }
        .into(),
        Start {
            enable_nac: true,
            common: seed(1),
            ..Default::default()
        }
        .into(),
        // An admin holds `add-dac-policy` through that relation, and is the
        // one grant Go has for it.
        AddNACActorRelationship {
            relation: "admin".into(),
            target_identity_seed: Some(3),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddNACActorRelationship {
            relation: "patch-collection".into(),
            target_identity_seed: Some(4),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
    ]
}

/// The node owner adds the policy, which no other identity has authority to
/// add, so its author is identity 1 alone.
fn add_policy() -> AddDACPolicy {
    AddDACPolicy {
        policy: POLICY.into(),
        expected_data: json!({ "policyID": m::nonempty_string() }),
        common: Common {
            identity_seed: Some(1),
            capture: captures([("policy", "/policyID")]),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn users_policy(policy: &'static str) -> Text {
    Text::concat([
        Text::from(r#"type Users @policy(id: ""#),
        Text::reference(policy),
        Text::from(r#"", resource: "users") { name: String }"#),
    ])
}

fn books_policy(policy: &'static str) -> Text {
    Text::concat([
        Text::from(r#"type Books @policy(id: ""#),
        Text::reference(policy),
        Text::from(r#"", resource: "users") { title: String }"#),
    ])
}

#[test]
#[mantra_macros::req_test("defra.acp.dac.policy_author")]
fn an_identity_attaches_the_policy_it_added() {
    let mut actions = nac_node();
    actions.extend([
        add_policy().into(),
        AddCollection {
            sdl: users_policy("policy"),
            common: seed(1),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.acp.dac.policy_author")]
fn a_node_admin_attaches_another_identitys_policy() {
    let mut actions = nac_node();
    actions.extend([
        add_policy().into(),
        AddCollection {
            sdl: users_policy("policy"),
            common: seed(3),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase::from_actions(actions).execute();
}

/// The author and the admin attach the policy in an explicit transaction as
/// they do in autocommit.
#[test]
#[mantra_macros::req_test("defra.acp.dac.policy_author")]
fn a_policy_is_attached_the_same_way_in_an_explicit_transaction() {
    let mut actions = nac_node();
    actions.extend([
        add_policy().into(),
        TxnBegin {
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddCollection {
            txn: Some(0),
            sdl: users_policy("policy"),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        TxnCommit {
            txn: 0,
            common: seed(1),
            ..Default::default()
        }
        .into(),
        // An admin, in a transaction of its own, which is discarded: the rule
        // is decided at the add, not at the commit.
        TxnBegin {
            common: seed(3),
            ..Default::default()
        }
        .into(),
        AddCollection {
            txn: Some(1),
            sdl: books_policy("policy"),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        TxnDiscard {
            txn: 1,
            common: seed(3),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase::from_actions(actions).execute();
}

/// Identity 4 added nothing and holds no grant, so it may not attach identity
/// 1's policy, in autocommit or in a transaction.
#[test]
#[mantra_macros::req_test("defra.acp.dac.policy_author")]
fn an_identity_that_did_not_add_the_policy_cannot_attach_it() {
    let mut actions = nac_node();
    actions.extend([
        add_policy().into(),
        AddCollection {
            sdl: users_policy("policy"),
            expected_error: Some(REFUSAL.into()),
            common: seed(4),
            ..Default::default()
        }
        .into(),
        TxnBegin {
            common: seed(4),
            ..Default::default()
        }
        .into(),
        AddCollection {
            txn: Some(0),
            sdl: users_policy("policy"),
            expected_error: Some(REFUSAL.into()),
            common: seed(4),
            ..Default::default()
        }
        .into(),
        TxnDiscard {
            txn: 0,
            common: seed(4),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase::from_actions(actions).execute();
}
