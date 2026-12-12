use integration_test::actions::{
    AddCollection, AddDoc, AddNACActorRelationship, Close, GetNACStatus, NewNode, Start,
};
use integration_test::scenario::identity::did;
use integration_test::scenario::{Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

const REFUSED: &str = "not authorized to perform operation. Permission: add-nac-relation";

fn as_identity(seed: u64) -> Common {
    Common {
        identity_seed: Some(seed),
        ..Default::default()
    }
}

/// `defradb start --node-acp-owner <did of identity owner>`, on a directory.
fn started_owned_by(owner: u64) -> NewNode {
    NewNode {
        database_dir: Some("".into()),
        start_args: vec![Text::from("--node-acp-owner"), Text::from(did(owner))],
        ..Default::default()
    }
}

/// Identity `actor` makes identity `target` a node admin.
fn add_admin(actor: u64, target: u64, error: Option<&str>) -> AddNACActorRelationship {
    AddNACActorRelationship {
        relation: "admin".into(),
        target_identity_seed: Some(target),
        expected_data: match error {
            Some(_) => serde_json::Value::Null,
            None => json!({ "existedAlready": false }),
        },
        expected_error: error.map(str::to_owned),
        common: as_identity(actor),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.node_options.nac_owner")]
fn a_node_started_with_a_node_acp_owner_is_owned_by_that_did() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            started_owned_by(1).into(),
            AddCollection {
                sdl: "type Users { name: String }".into(),
                common: as_identity(1),
                ..Default::default()
            }
            .into(),
            GetNACStatus {
                expected_data: json!({ "status": "enabled" }),
                common: as_identity(1),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Anonymous" })),
                expected_error: Some(
                    "not authorized to perform operation. Permission: get-collection".into(),
                ),
                ..Default::default()
            }
            .into(),
            add_admin(2, 3, Some(REFUSED)).into(),
            add_admin(1, 3, None).into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.node_options.nac_owner")]
fn a_node_started_without_a_node_acp_owner_runs_without_node_acp() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                start_args: vec![Text::from("--no-p2p")],
                ..Default::default()
            }
            .into(),
            GetNACStatus {
                expected_data: json!({ "status": "not configured" }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.node_options.nac_owner.first_setup")]
fn a_restart_naming_another_owner_keeps_the_first() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            started_owned_by(1).into(),
            Close {
                keep_data: true,
                ..Default::default()
            }
            .into(),
            Start {
                enable_nac: true,
                common: as_identity(2),
                ..Default::default()
            }
            .into(),
            add_admin(2, 3, Some(REFUSED)).into(),
            add_admin(1, 3, None).into(),
        ],
        ..Default::default()
    }
    .execute();
}
