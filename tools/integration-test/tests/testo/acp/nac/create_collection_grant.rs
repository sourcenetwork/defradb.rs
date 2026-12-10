//! `create-collection` is a grantable node permission: the owner and an
//! `admin` grant and revoke it through the node relationship call, it does not
//! itself allow granting relations, and it does not yet gate adding a
//! collection.
//!
//! Requirement: `defra.acp.nac_collection_scope.create_collection_grant`.

use integration_test::actions::{
    AddCollection, AddNACActorRelationship, Close, DeleteNACActorRelationship, ExplainNACSubject,
    Start,
};
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

/// Go's parity pin has no `create-collection` permission, so Go answers
/// `relation not in resource`. The CLI is excluded because it has no explain
/// command, which this scenario uses; the CLI's grant/revoke flags are the
/// node call's and are covered by the node relationship scenarios.
const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp];

fn seed(identity_seed: u64) -> Common {
    Common {
        identity_seed: Some(identity_seed),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.create_collection_grant")]
fn the_owner_grants_and_revokes_create_collection() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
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
            // The owner grants `create-collection` to seed 2; a repeat finds it.
            AddNACActorRelationship {
                relation: "create-collection".into(),
                target_identity_seed: Some(2),
                expected_data: json!({ "existedAlready": false }),
                common: seed(1),
                ..Default::default()
            }
            .into(),
            AddNACActorRelationship {
                relation: "create-collection".into(),
                target_identity_seed: Some(2),
                expected_data: json!({ "existedAlready": true }),
                common: seed(1),
                ..Default::default()
            }
            .into(),
            // A holder of `create-collection` alone cannot grant relations.
            AddNACActorRelationship {
                relation: "create-collection".into(),
                target_identity_seed: Some(3),
                expected_error: Some(
                    "not authorized to perform operation. Permission: add-nac-relation".into(),
                ),
                common: seed(2),
                ..Default::default()
            }
            .into(),
            DeleteNACActorRelationship {
                relation: "create-collection".into(),
                target_identity_seed: Some(2),
                expected_error: Some(
                    "not authorized to perform operation. Permission: delete-nac-relation".into(),
                ),
                common: seed(2),
                ..Default::default()
            }
            .into(),
            // Holding `create-collection` alone does not let it add a
            // collection yet: the add is still checked as `patch-collection`.
            AddCollection {
                sdl: "type User { name: String }".into(),
                expected_error: Some(
                    "not authorized to perform operation. Permission: patch-collection".into(),
                ),
                common: seed(2),
                ..Default::default()
            }
            .into(),
            // Explain lists the permission, and the path that reaches it.
            ExplainNACSubject {
                target_identity_seed: Some(2),
                expected_data: json!([
                    { "permission": "create-collection", "via": { "kind": "direct" } }
                ]),
                common: seed(1),
                ..Default::default()
            }
            .into(),
            // The owner revokes it; a repeat finds nothing to take.
            DeleteNACActorRelationship {
                relation: "create-collection".into(),
                target_identity_seed: Some(2),
                expected_data: json!({ "recordFound": true }),
                common: seed(1),
                ..Default::default()
            }
            .into(),
            DeleteNACActorRelationship {
                relation: "create-collection".into(),
                target_identity_seed: Some(2),
                expected_data: json!({ "recordFound": false }),
                common: seed(1),
                ..Default::default()
            }
            .into(),
            // After the revoke, explain no longer lists the permission.
            ExplainNACSubject {
                target_identity_seed: Some(2),
                expected_data: json!([]),
                common: seed(1),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
