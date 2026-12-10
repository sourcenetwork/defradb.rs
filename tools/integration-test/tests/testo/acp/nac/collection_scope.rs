//! `defra.acp.nac_collection_scope.create`: adding a collection is checked as
//! `create-collection`, or as `patch-collection` for compatibility, and an
//! explicit transaction decides it in that transaction.
//!
//! A collection's own `owner` tuple is not observable through a testo client
//! yet (the collection arm of the check, and the call that reads a
//! collection's relations, are #3883/#3884): those are asserted at the db
//! level in `crates/database/db/tests/nac/collection_owner.rs`.

use integration_test::actions::{
    Actions, AddCollection, AddNACActorRelationship, Close, DeleteCollection,
    DeleteNACActorRelationship, GetCollections, Start, TxnBegin, TxnCommit, TxnDiscard,
};
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;
use testo::action::ActionInstance;

/// Go's parity pin has no `create-collection` permission, so Go answers
/// `relation not in resource` at the grant: go-http is left out, and these
/// tests are not listed as divergences, since a skipped go-http run reports no
/// Go answer to diverge from. The CLI forwards the harness identity with
/// `--identity`, so it runs them beside in-process and rust-http.
const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn seed(identity_seed: u64) -> Common {
    Common {
        identity_seed: Some(identity_seed),
        ..Default::default()
    }
}

fn nac_on() -> Vec<ActionInstance<Actions>> {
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
    ]
}

/// A DID holding only `create-collection` adds a collection, and a DID
/// holding neither `create-collection` nor `patch-collection` is refused with
/// the unchanged `patch-collection` text.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.create")]
fn create_collection_alone_lets_its_holder_add_and_neither_is_refused_as_patch() {
    let mut actions = nac_on();
    actions.extend(vec![
        AddNACActorRelationship {
            relation: "create-collection".into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type OnlyCreate { name: String }".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type NoGrant { name: String }".into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: patch-collection".into(),
            ),
            common: seed(3),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions,
        ..Default::default()
    }
    .execute();
}

/// A DID holding `patch-collection` alone still adds a collection, the
/// compatibility arm of the same clause, and a keep-same add finds it again.
/// The owner tuple the add records is asserted at the db level
/// (`crates/database/db/tests/nac/collection_owner.rs`).
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.create")]
fn a_patch_collection_holder_still_adds_and_adds_again_if_missing() {
    let mut actions = nac_on();
    actions.extend(vec![
        AddNACActorRelationship {
            relation: "patch-collection".into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type PatchHolder { name: String }".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // A keep-same add by the same DID finds its collection and succeeds.
        AddCollection {
            sdl: "type PatchHolder { name: String }".into(),
            if_missing: true,
            common: seed(2),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions,
        ..Default::default()
    }
    .execute();
}

/// An explicit transaction decides the add's permission in that transaction:
/// a DID holding only `create-collection` adds one, and the transaction
/// commits; a DID holding neither is refused and commits nothing.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.create")]
fn an_explicit_transaction_add_checks_create_collection_in_its_transaction() {
    let mut actions = nac_on();
    actions.extend(vec![
        AddNACActorRelationship {
            relation: "create-collection".into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        TxnBegin {
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type InTxn { name: String }".into(),
            txn: Some(0),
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
        // A DID holding neither, in an explicit transaction, is refused and
        // commits nothing.
        TxnBegin {
            common: seed(3),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type RefusedInTxn { name: String }".into(),
            txn: Some(1),
            expected_error: Some(
                "not authorized to perform operation. Permission: patch-collection".into(),
            ),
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
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions,
        ..Default::default()
    }
    .execute();
}

/// A delete in an explicit transaction takes the collection when the
/// transaction commits: the same SDL then adds again. The rust-http harness
/// has no in-transaction delete (the HTTP API deletes outside the transaction
/// a request names, `defra.txn.definitions.nac-snapshot`), so this runs
/// in-process and through the CLI.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.delete")]
fn an_explicit_transaction_deletes_a_collection_and_commits() {
    let mut actions = nac_on();
    actions.extend(vec![
        AddCollection {
            sdl: "type DeletedInTxn { name: String }".into(),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        TxnBegin {
            common: seed(1),
            ..Default::default()
        }
        .into(),
        DeleteCollection {
            active_only: false,
            names: vec!["DeletedInTxn".into()],
            txn: Some(0),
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
        AddCollection {
            sdl: "type DeletedInTxn { name: String }".into(),
            common: seed(1),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::Cli]),
        actions,
        ..Default::default()
    }
    .execute();
}

/// The wildcard holds `create-collection` only once it is granted, and then an
/// anonymous caller may add a collection.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.create")]
fn a_wildcard_grant_lets_an_anonymous_caller_add() {
    let mut actions = nac_on();
    actions.extend(vec![
        AddCollection {
            sdl: "type Anonymous { name: String }".into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: patch-collection".into(),
            ),
            ..Default::default()
        }
        .into(),
        AddNACActorRelationship {
            relation: "create-collection".into(),
            target_actor: Some("*".into()),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Anonymous { name: String }".into(),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions,
        ..Default::default()
    }
    .execute();
}

/// Revoking a creator's node `admin` relation takes the `owner` relation it
/// holds on its collection in the same write, so nothing of the collection
/// access it had survives the revoke.
///
/// The collection arm of a decision is #3883, so a client cannot yet read a
/// collection's `owner` tuple and prove the ownership is gone. What this pins
/// through the client is the observable half of the revoke: the admin relation
/// goes, and the collection the revoked DID created is no longer reachable to
/// it — a read of it by ID is refused naming the node permission, with no
/// collection grant left to answer it, and the revoked identity is no longer
/// an admin (`explain` lists nothing). The tuple-level interleaving is covered
/// by `crates/engine/acp/tests/admin_revoke_atomic.rs` and the
/// `MC_CollectionOwnership_Red_SplitAdminRevoke` config.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.owner_vs_admin")]
fn revoking_an_admins_relation_removes_the_ownership_it_held() {
    let mut actions = nac_on();
    actions.extend(vec![
        AddNACActorRelationship {
            relation: "admin".into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Revoked { name: String }".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        DeleteNACActorRelationship {
            relation: "admin".into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "recordFound": true }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        // The revoked DID holds nothing node-wide now, and if the ownership
        // had survived the revoke this read would be allowed instead.
        GetCollections {
            collection_name: Some("Revoked".into()),
            get_inactive: Some(false),
            filtered: true,
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(2),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions,
        ..Default::default()
    }
    .execute();
}
