//! Restarting a node keeps its NAC grants and makes `create-collection`
//! grantable afterwards, because the startup policy rewrite leaves a body it
//! already holds alone.
//!
//! Tests `defra.acp.nac_collection_scope.restart_keeps_grants`. Testo cannot
//! write a policy body, so it cannot make a node start on an older one; the
//! upgrade from an old body is proven in process (`nac_policy_upgrade`,
//! `unit_tests::an_old_policy_upgrades_at_start_and_keeps_its_grants`).

use integration_test::actions::{
    AddNACActorRelationship, Close, ExplainNACSubject, GetNACStatus, NewNode, Start,
};
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

/// Go's parity pin has no `create-collection` permission and no explain route,
/// so Go answers `relation not in resource` and has no explain command.
const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp];

fn seed(identity_seed: u64) -> Common {
    Common {
        identity_seed: Some(identity_seed),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.restart_keeps_grants")]
fn a_restart_keeps_grants_and_create_collection_works() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
            // A node whose data lives in a directory, so a restart keeps it.
            NewNode {
                database_dir: Some("".into()),
                ..Default::default()
            }
            .into(),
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
            // A grant from before the restart.
            AddNACActorRelationship {
                relation: "read-document".into(),
                target_identity_seed: Some(2),
                expected_data: json!({ "existedAlready": false }),
                common: seed(1),
                ..Default::default()
            }
            .into(),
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
            GetNACStatus {
                expected_data: json!({ "status": "enabled" }),
                common: seed(1),
                ..Default::default()
            }
            .into(),
            // The startup upgrade was idempotent: the stored body was current,
            // so nothing was written and the grant is still there.
            AddNACActorRelationship {
                relation: "read-document".into(),
                target_identity_seed: Some(2),
                expected_data: json!({ "existedAlready": true }),
                common: seed(1),
                ..Default::default()
            }
            .into(),
            // `create-collection` is grantable on the restarted node.
            AddNACActorRelationship {
                relation: "create-collection".into(),
                target_identity_seed: Some(2),
                expected_data: json!({ "existedAlready": false }),
                common: seed(1),
                ..Default::default()
            }
            .into(),
            ExplainNACSubject {
                target_identity_seed: Some(2),
                expected_data: json!([
                    { "permission": "create-collection", "via": { "kind": "direct" } },
                    { "permission": "read-document", "via": { "kind": "direct" } },
                ]),
                common: seed(1),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
