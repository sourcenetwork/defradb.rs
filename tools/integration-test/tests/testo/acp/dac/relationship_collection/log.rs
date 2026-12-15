//! Grants, revocations and creates are operations of the policy's log, and
//! the permission checks read what the log says.

use integration_test::m;
use integration_test::scenario::identity::did;
use integration_test::test_case::TestCase;
use serde_json::json;

use super::common::{add, grant, note, notes, operations, reads, revoke, Action, CLIENTS, POLICY};

fn run(actions: Vec<Action>) {
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

fn start() -> Vec<Action> {
    let mut actions = add(POLICY, "p", 1);
    actions.extend([notes("p", 1), note(1, "first", "n")]);
    actions
}

fn operation(author: u64, action: serde_json::Value) -> serde_json::Value {
    m::object(json!({
        "CID": m::cid(),
        "Author": did(author),
        "Action": action,
        "State": "valid",
    }))
}

#[test]
#[mantra_macros::req_test("defra.acp.relationship_collection.operation")]
#[mantra_macros::req_test("defra.acp.relationship_collection.create")]
#[mantra_macros::req_test("defra.acp.relationship_collection.grant")]
fn a_create_and_a_grant_are_operations_of_the_log() {
    let mut actions = start();
    actions.extend([
        reads(1, &["first"]),
        reads(2, &[]),
        grant(1, "n", "reader", 2, Ok(false)),
        reads(2, &["first"]),
        grant(1, "n", "reader", 2, Ok(true)),
        operations(
            "p",
            m::unordered(json!([
                operation(
                    1,
                    m::object(json!({ "Create": m::object(json!({ "Object": m::r("n") })) }))
                ),
                operation(
                    1,
                    json!({ "Grant": {
                        "Object": m::r("n"),
                        "Relation": "reader",
                        "Subject": { "Actor": did(2) },
                    }})
                ),
            ])),
        ),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.acp.relationship_collection.revoke")]
fn a_revocation_ends_a_relationship_and_a_new_grant_restores_it() {
    let mut actions = start();
    actions.extend([
        grant(1, "n", "reader", 2, Ok(false)),
        revoke(1, "n", "reader", 2, true),
        reads(2, &[]),
        revoke(1, "n", "reader", 2, false),
        grant(1, "n", "reader", 2, Ok(false)),
        reads(2, &["first"]),
        operations("p", m::length(4)),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.acp.relationship_collection.grant")]
fn a_grant_by_someone_without_authority_is_refused_and_not_recorded() {
    let mut actions = start();
    actions.extend([
        grant(
            3,
            "n",
            "reader",
            3,
            Err("failed to add document actor relationship with acp"),
        ),
        reads(3, &[]),
        operations("p", m::length(1)),
    ]);
    run(actions);
}

/// A manager's grant the revocation had seen outlives the manager's relation;
/// the revoked manager grants nothing more.
#[test]
#[mantra_macros::req_test("defra.acp.relationship_collection.revoke")]
fn a_revoked_manager_keeps_what_the_revocation_saw_and_grants_nothing_more() {
    let mut actions = start();
    actions.extend([
        grant(1, "n", "admin", 2, Ok(false)),
        grant(2, "n", "reader", 3, Ok(false)),
        reads(3, &["first"]),
        revoke(1, "n", "admin", 2, true),
        reads(2, &[]),
        reads(3, &["first"]),
        grant(
            2,
            "n",
            "reader",
            4,
            Err("failed to add document actor relationship with acp"),
        ),
        reads(4, &[]),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.acp.relationship_collection.create")]
fn the_creator_owns_a_document_and_another_identity_reads_nothing() {
    let mut actions = start();
    actions.extend([
        note(2, "second", "m"),
        reads(1, &["first"]),
        reads(2, &["second"]),
        reads(3, &[]),
        operations(
            "p",
            m::unordered(json!([
                operation(
                    1,
                    m::object(json!({ "Create": m::object(json!({ "Object": m::r("n") })) }))
                ),
                operation(
                    2,
                    m::object(json!({ "Create": m::object(json!({ "Object": m::r("m") })) }))
                ),
            ])),
        ),
    ]);
    run(actions);
}

/// A create in an explicit transaction runs its attempt again once the
/// create operation's signatures are prepared outside the transaction, on
/// every client: the transaction keeps one create, and its commit records it.
#[test]
#[mantra_macros::req_test("defra.acp.relationship_collection.create")]
fn a_create_in_an_explicit_transaction_is_recorded_when_it_commits() {
    use integration_test::actions::{AddDoc, TxnBegin, TxnCommit};
    use integration_test::scenario::{captures, Common};

    let in_txn = |seed: u64| Common {
        identity_seed: Some(seed),
        ..Default::default()
    };
    let mut actions = add(POLICY, "p", 1);
    actions.extend([
        notes("p", 1),
        TxnBegin {
            common: in_txn(1),
            ..Default::default()
        }
        .into(),
        AddDoc {
            txn: Some(0),
            collection: "Notes".into(),
            doc_map: Some(json!({ "text": "staged" })),
            common: Common {
                identity_seed: Some(1),
                capture: captures([("n", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        reads(1, &[]),
        TxnCommit {
            txn: 0,
            common: in_txn(1),
            ..Default::default()
        }
        .into(),
        reads(1, &["staged"]),
        reads(2, &[]),
        operations(
            "p",
            json!([operation(
                1,
                m::object(json!({ "Create": m::object(json!({ "Object": m::r("n") })) }))
            )]),
        ),
    ]);
    run(actions);
}
