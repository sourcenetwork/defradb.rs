//! With node access control a backup export needs the `backup-export` node
//! permission (`defra.backup.car.access`), whichever edge it comes in by.

use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddNACActorRelationship, Close, ExportBackup, Start,
    VerifyBackup,
};
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const RUST: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

const NOT_AUTHORIZED: &str = "not authorized to perform operation. Permission: backup-export";

fn as_seed(seed: u64) -> Common {
    Common {
        identity_seed: Some(seed),
        ..Default::default()
    }
}

fn export_as(identity_seed: Option<u64>, expected_error: Option<&str>) -> Actions {
    let expected_data = match expected_error {
        Some(_) => serde_json::Value::Null,
        None => json!({
            "kind": "full",
            "collections": "all",
            "holds": [{ "name": "User", "documents": 1 }],
        }),
    };
    ExportBackup {
        expected_data,
        expected_error: expected_error.map(Into::into),
        common: Common {
            identity_seed,
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// No backup was written.
fn no_file() -> Actions {
    VerifyBackup {
        expected_error: Some("failed to open file".into()),
        ..Default::default()
    }
    .into()
}

/// On a node with node ACP whose owner is identity 1, the owner adds a
/// collection and a document, then `then` runs.
fn with_nac_and_a_document(then: Vec<Actions>) {
    let mut actions: Vec<Actions> = vec![
        Close {
            keep_data: true,
            ..Default::default()
        }
        .into(),
        Start {
            enable_nac: true,
            common: as_seed(1),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type User { name: String }".into(),
            common: as_seed(1),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": "Shahzad" })),
            common: as_seed(1),
            ..Default::default()
        }
        .into(),
    ];
    actions.extend(then);
    TestCase {
        client_types: Some(RUST),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.backup.car.access")]
fn an_export_by_the_node_owner_holds_the_documents() {
    with_nac_and_a_document(vec![export_as(Some(1), None)]);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.access")]
fn an_export_by_another_identity_is_not_authorized() {
    with_nac_and_a_document(vec![export_as(Some(2), Some(NOT_AUTHORIZED)), no_file()]);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.access")]
fn an_export_with_no_identity_is_not_authorized() {
    with_nac_and_a_document(vec![export_as(None, Some(NOT_AUTHORIZED)), no_file()]);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.access")]
fn an_identity_granted_backup_export_exports_every_document() {
    with_nac_and_a_document(vec![
        AddNACActorRelationship {
            relation: "backup-export".into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "existedAlready": false }),
            common: as_seed(1),
            ..Default::default()
        }
        .into(),
        export_as(Some(2), None),
    ]);
}
