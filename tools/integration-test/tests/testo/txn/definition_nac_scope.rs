//! A definition change inside a transaction decides its node permission in
//! that transaction, through every client: a permission revoked after the
//! transaction began is still held at its snapshot, so the change succeeds
//! and the commit fails as a conflict.

use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{
    Actions, AddCollection, AddNACActorRelationship, Close, ConfigureMigration, DeleteCollection,
    DeleteNACActorRelationship, PatchCollection, Request, SetActiveCollectionVersion, Start,
    TxnBegin, TxnCommit,
};
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const USERS_VERSION: &str = "bafyreiciz2hrrmt7ritk5gf5fyruw46v2tfhq5dc7qto4wgpzluben2smu";
const VERIFIED_VERSION: &str = "bafyreigqfjat435ghyt66tdaucp7oi2mke5jafx3jw3rozanopihr2vf44";
const CONFLICT: &str = "transaction conflict. Please retry";

fn as_identity(seed: u64) -> Common {
    Common {
        identity_seed: Some(seed),
        ..Default::default()
    }
}

/// A NAC node owned by identity 1 holding `Users`, patched to a second
/// version with a `verified` field, that grants identity 2 `relation`, then
/// revokes it once identity 2 has begun transaction 0.
fn revoked_in_txn(relation: &str) -> Vec<Actions> {
    vec![
        Close {
            keep_data: true,
            ..Default::default()
        }
        .into(),
        Start {
            enable_nac: true,
            common: as_identity(1),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Users { name: String }".into(),
            common: as_identity(1),
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: r#"
                [
                    { "op": "add", "path": "/Users/Fields/-", "value": {"Name": "verified", "Kind": "Boolean"} }
                ]
            "#
            .into(),
            common: as_identity(1),
            ..Default::default()
        }
        .into(),
        AddNACActorRelationship {
            relation: relation.into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "existedAlready": false }),
            common: as_identity(1),
            ..Default::default()
        }
        .into(),
        TxnBegin {
            common: as_identity(2),
            ..Default::default()
        }
        .into(),
        DeleteNACActorRelationship {
            relation: relation.into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "recordFound": true }),
            common: as_identity(1),
            ..Default::default()
        }
        .into(),
    ]
}

fn commit_conflicts() -> Actions {
    TxnCommit {
        txn: 0,
        expected_error: Some(CONFLICT.into()),
        common: as_identity(2),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.txn.definitions.nac-snapshot")]
fn txn_add_collection_after_permission_revocation_conflicts() {
    let mut actions = revoked_in_txn("patch-collection");
    actions.extend([
        AddCollection {
            txn: Some(0),
            sdl: "type Books { title: String }".into(),
            common: as_identity(2),
            ..Default::default()
        }
        .into(),
        commit_conflicts(),
        Request {
            request: "query { Books { title } }".into(),
            expected_error: Some(r#"Cannot query field "Books" on type "Query"."#.into()),
            common: as_identity(1),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.txn.definitions.nac-snapshot")]
fn txn_set_active_collection_version_after_permission_revocation_conflicts() {
    let mut actions = revoked_in_txn("patch-collection");
    actions.extend([
        SetActiveCollectionVersion {
            txn: Some(0),
            version_id: USERS_VERSION.into(),
            common: as_identity(2),
            ..Default::default()
        }
        .into(),
        commit_conflicts(),
        Request {
            request: "query { Users { name verified } }".into(),
            expected_data: json!({ "Users": [] }),
            common: as_identity(1),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.txn.definitions.nac-snapshot")]
fn txn_set_migration_after_permission_revocation_conflicts() {
    let mut actions = revoked_in_txn("set-migration");
    actions.extend([
        ConfigureMigration {
            txn: Some(0),
            source_version_id: USERS_VERSION.into(),
            destination_version_id: VERIFIED_VERSION.into(),
            lens: Lens {
                lenses: Some(vec![LensModule {
                    arguments: json!({ "dst": "verified", "value": true }),
                    path: "bin/lenses/set-default.wasm".into(),
                }]),
            },
            common: as_identity(2),
            ..Default::default()
        }
        .into(),
        commit_conflicts(),
    ]);
    TestCase::from_actions(actions).execute();
}

// The HTTP API deletes collections outside the transaction a request names,
// so the in-transaction delete runs in-process only.
#[test]
#[mantra_macros::req_test("defra.txn.definitions.nac-snapshot")]
fn txn_delete_collection_after_permission_revocation_conflicts() {
    let mut actions = revoked_in_txn("patch-collection");
    actions.extend([
        DeleteCollection {
            txn: Some(0),
            names: vec!["Users".into()],
            active_only: false,
            common: as_identity(2),
            ..Default::default()
        }
        .into(),
        commit_conflicts(),
        Request {
            request: "query { Users { name verified } }".into(),
            expected_data: json!({ "Users": [] }),
            common: as_identity(1),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(&[ClientType::InProcess]),
        ..Default::default()
    }
    .execute();
}
