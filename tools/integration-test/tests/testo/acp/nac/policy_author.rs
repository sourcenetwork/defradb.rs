//! A DAC policy records the DID that added it, and only that DID or a node
//! `add-dac-policy` holder may attach it with `@policy`. Go's parity pin has
//! no `patch-collection` or `add-view` NAC grants, so the node these scenarios
//! build is Rust-only and go-http is left out rather than diverging.
//!
//! Requirement: `defra.acp.dac.policy_author`.

use integration_test::actions::{
    AddCollection, AddDACPolicy, AddNACActorRelationship, AddView, Close, DisableNAC,
    PatchCollection, ReEnableNAC, Start, TxnBegin, TxnCommit, TxnDiscard,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

/// Go's parity pin has no `patch-collection` or `add-view` NAC grant (and no
/// `if_missing` kept-collection skip), so every scenario here runs under the
/// Rust clients alone.
const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

const POLICY: &str = r#"
description: A Policy
name: Policy author
resources:
- name: users
  permissions:
  - name: delete
  - name: read
  - name: update
- name: userView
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

fn grant(relation: &str, target: u64) -> AddNACActorRelationship {
    AddNACActorRelationship {
        relation: relation.into(),
        target_identity_seed: Some(target),
        expected_data: json!({ "existedAlready": false }),
        common: seed(1),
        ..Default::default()
    }
}

fn add_policy(identity: u64) -> AddDACPolicy {
    AddDACPolicy {
        policy: POLICY.into(),
        expected_data: json!({ "policyID": m::nonempty_string() }),
        common: Common {
            identity_seed: Some(identity),
            capture: captures([("policy", "/policyID")]),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn users_policy() -> Text {
    Text::concat([
        Text::from(r#"type Users @policy(id: ""#),
        Text::reference("policy"),
        Text::from(r#"", resource: "users") { name: String }"#),
    ])
}

fn books_policy() -> Text {
    Text::concat([
        Text::from(r#"type Books @policy(id: ""#),
        Text::reference("policy"),
        Text::from(r#"", resource: "users") { title: String }"#),
    ])
}

/// A node whose NAC owner is identity 1; identity 2 holds only
/// `patch-collection` and identity 4 holds `patch-collection` and `add-view`,
/// both enough to reach the add, patch and view checks that follow.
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
        grant("patch-collection", 2).into(),
        grant("patch-collection", 4).into(),
        grant("add-view", 4).into(),
    ]
}

/// Identity 2 adds the policy while NAC is off, so the node records it under
/// an identity that holds no `add-dac-policy` grant once NAC is back on: only
/// the recorded author lets it attach.
fn add_policy_as_author_then_restore_nac() -> Vec<integration_test::actions::Actions> {
    vec![
        DisableNAC {
            common: seed(1),
            ..Default::default()
        }
        .into(),
        add_policy(2).into(),
        ReEnableNAC {
            common: seed(1),
            ..Default::default()
        }
        .into(),
    ]
}

/// The author attaches its policy with no grant at all.
#[test]
#[mantra_macros::req_test("defra.acp.dac.policy_author")]
fn an_identity_attaches_the_policy_it_added() {
    let mut actions = nac_node();
    actions.extend(add_policy_as_author_then_restore_nac());
    actions.push(
        AddCollection {
            sdl: users_policy(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// A node admin holds `add-dac-policy` through the relation, so it attaches
/// another identity's policy.
#[test]
#[mantra_macros::req_test("defra.acp.dac.policy_author")]
fn a_node_admin_attaches_another_identitys_policy() {
    let mut actions = nac_node();
    actions.extend(add_policy_as_author_then_restore_nac());
    actions.extend([
        grant("admin", 3).into(),
        AddCollection {
            sdl: users_policy(),
            common: seed(3),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// The author attaches in an explicit transaction as it does in autocommit,
/// and an admin's attach is decided at the add, not at the commit.
#[test]
#[mantra_macros::req_test("defra.acp.dac.policy_author")]
fn a_policy_is_attached_the_same_way_in_an_explicit_transaction() {
    let mut actions = nac_node();
    actions.extend(add_policy_as_author_then_restore_nac());
    actions.extend([
        TxnBegin {
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddCollection {
            txn: Some(0),
            sdl: users_policy(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        TxnCommit {
            txn: 0,
            common: seed(2),
            ..Default::default()
        }
        .into(),
        grant("admin", 3).into(),
        TxnBegin {
            common: seed(3),
            ..Default::default()
        }
        .into(),
        AddCollection {
            txn: Some(1),
            sdl: books_policy(),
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
    TestCase {
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// Identity 4 added nothing and holds no `add-dac-policy` grant, so it may
/// not attach identity 2's policy, in autocommit or in a transaction.
#[test]
#[mantra_macros::req_test("defra.acp.dac.policy_author")]
fn an_identity_that_did_not_add_the_policy_cannot_attach_it() {
    let mut actions = nac_node();
    actions.extend(add_policy_as_author_then_restore_nac());
    actions.extend([
        AddCollection {
            sdl: users_policy(),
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
            sdl: users_policy(),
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
    TestCase {
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// Add-if-missing answers with the collection it keeps: identity 4 attaches
/// nothing, so the policy's author does not stand in its way.
#[test]
#[mantra_macros::req_test("defra.acp.dac.policy_author")]
fn an_identity_keeps_an_existing_policy_collection_it_did_not_add() {
    let mut actions = nac_node();
    actions.extend([
        add_policy(1).into(),
        AddCollection {
            sdl: users_policy(),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: users_policy(),
            if_missing: true,
            expected_results: json!({
                "collections": [m::object(json!({ "Name": "Users", "IsActive": true }))],
            }),
            common: seed(4),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// A patch that binds a policy to an existing collection attaches it, so the
/// author rule applies there too.
#[test]
#[mantra_macros::req_test("defra.acp.dac.policy_author")]
fn a_patch_binding_a_policy_the_caller_did_not_add_is_refused() {
    let mut actions = nac_node();
    actions.extend([
        add_policy(1).into(),
        AddCollection {
            sdl: r#"type Users @governed(root: "users-root") { name: String }"#.into(),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: Text::concat([
                Text::from(r#"[{"op":"add","path":"/Users/Policy","value":{"ID":""#),
                Text::reference("policy"),
                Text::from(r#"","ResourceName":"users"}}]"#),
            ]),
            expected_error: Some(REFUSAL.into()),
            common: seed(4),
            ..Default::default()
        }
        .into(),
    ]);
    // Binding a policy to an existing collection is Rust-only, so the refusal
    // this test meets is the author check and not a missing Go feature.
    TestCase {
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// A view with `@policy` attaches the policy as an add does.
#[test]
#[mantra_macros::req_test("defra.acp.dac.policy_author")]
fn a_view_binding_a_policy_the_caller_did_not_add_is_refused() {
    let mut actions = nac_node();
    actions.extend([
        add_policy(1).into(),
        AddCollection {
            sdl: r#"type Users { name: String }"#.into(),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddView {
            query: r#"Users { name }"#.into(),
            sdl: Text::concat([
                Text::from(r#"type UserView @policy(id: ""#),
                Text::reference("policy"),
                Text::from(r#"", resource: "userView") @materialized(if: false) { name: String }"#),
            ]),
            expected_error: Some(REFUSAL.into()),
            common: seed(4),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// Add-if-missing decides a name whose definition changed on the definition,
/// `@policy` included: identity 4 is refused the collection it would rebind,
/// and never reaches the author check.
#[test]
#[mantra_macros::req_test("defra.acp.dac.policy_author")]
fn an_identity_cannot_rebind_a_kept_collections_policy() {
    let mut actions = nac_node();
    actions.extend([
        add_policy(1).into(),
        AddCollection {
            sdl: r#"type Users { name: String }"#.into(),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: users_policy(),
            if_missing: true,
            expected_error: Some(
                "collection already exists with a different definition. Name: Users".into(),
            ),
            common: seed(4),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}
