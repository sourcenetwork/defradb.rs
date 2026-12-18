//! With node access control a backup export needs the `backup-export` node
//! permission and an import `backup-import` (`defra.backup.car.access`),
//! whichever edge it comes in by.

use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddNACActorRelationship, Close, DeleteNACActorRelationship,
    ExportBackup, ImportBackup, NewNode, PurgeDocs, Request, Start, VerifyBackup,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const RUST: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

const NOT_AUTHORIZED: &str = "not authorized to perform operation. Permission: backup-export";

const IMPORT_NOT_AUTHORIZED: &str =
    "not authorized to perform operation. Permission: backup-import";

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

/// Imports the backup the owner exported, as `identity_seed`.
fn import_as(identity_seed: Option<u64>, expected_error: Option<&str>) -> Actions {
    ImportBackup {
        expected_data: json!({}),
        expected_error: expected_error.map(Into::into),
        common: Common {
            identity_seed,
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// The owner grants identity 2 the node permission `relation`.
fn grant(relation: &str) -> Actions {
    AddNACActorRelationship {
        relation: relation.into(),
        target_identity_seed: Some(2),
        expected_data: json!({ "existedAlready": false }),
        common: as_seed(1),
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
    with_nac_and_a_document(vec![grant("backup-export"), export_as(Some(2), None)]);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.access")]
fn an_import_by_another_identity_or_none_is_not_authorized() {
    with_nac_and_a_document(vec![
        export_as(Some(1), None),
        import_as(Some(2), Some(IMPORT_NOT_AUTHORIZED)),
        import_as(None, Some(IMPORT_NOT_AUTHORIZED)),
        import_as(Some(1), None),
    ]);
}

/// `backup-export` does not let its holder import: an import needs its own
/// permission.
#[test]
#[mantra_macros::req_test("defra.backup.car.access")]
fn an_identity_imports_only_once_granted_backup_import() {
    with_nac_and_a_document(vec![
        grant("backup-export"),
        export_as(Some(2), None),
        import_as(Some(2), Some(IMPORT_NOT_AUTHORIZED)),
        grant("backup-import"),
        import_as(Some(2), None),
    ]);
}

/// A headless entry's purge is an import write: revoking `backup-import`
/// while the incremental is uploaded stops the purge even when the caller still
/// holds `truncate-collection`, so the document survives
/// (`defra.backup.car.import`).
#[test]
#[mantra_macros::req_test("defra.backup.car.import")]
#[mantra_macros::req_test("defra.backup.car.access")]
fn a_headless_purge_is_refused_when_backup_import_is_revoked() {
    let on = |node: &str, seed: Option<u64>| Common {
        node: Some(node.into()),
        identity_seed: seed,
        ..Default::default()
    };
    let mut add = on("db0", None);
    add.capture = captures([("doc", "/docID")]);
    let actions: Vec<Actions> = vec![
        NewNode {
            common: on("db0", None),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Book { title: String }".into(),
            common: on("db0", None),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Book".into(),
            doc_map: Some(json!({ "title": "Notes" })),
            common: add,
            ..Default::default()
        }
        .into(),
        ExportBackup {
            file: "full.car".into(),
            common: on("db0", None),
            ..Default::default()
        }
        .into(),
        PurgeDocs {
            collection: "Book".into(),
            doc_ids: vec![Text::reference("doc")],
            expected_count: Some(1),
            common: on("db0", None),
            ..Default::default()
        }
        .into(),
        ExportBackup {
            file: "inc.car".into(),
            parents: vec!["full.car".into()],
            common: on("db0", None),
            ..Default::default()
        }
        .into(),
        NewNode {
            common: on("db1", None),
            ..Default::default()
        }
        .into(),
        Close {
            keep_data: true,
            common: on("db1", None),
            ..Default::default()
        }
        .into(),
        Start {
            enable_nac: true,
            common: on("db1", Some(1)),
            ..Default::default()
        }
        .into(),
        ImportBackup {
            file: "full.car".into(),
            expected_data: json!({}),
            common: on("db1", Some(1)),
            ..Default::default()
        }
        .into(),
        AddNACActorRelationship {
            relation: "backup-import".into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "existedAlready": false }),
            common: on("db1", Some(1)),
            ..Default::default()
        }
        .into(),
        AddNACActorRelationship {
            relation: "truncate-collection".into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "existedAlready": false }),
            common: on("db1", Some(1)),
            ..Default::default()
        }
        .into(),
        ImportBackup {
            file: "inc.car".into(),
            piece: Some(64),
            revoke_after_first_piece: Some(DeleteNACActorRelationship {
                relation: "backup-import".into(),
                target_identity_seed: Some(2),
                expected_data: json!({ "recordFound": true }),
                common: on("db1", Some(1)),
                ..Default::default()
            }),
            expected_error: Some(IMPORT_NOT_AUTHORIZED.into()),
            common: on("db1", Some(2)),
            ..Default::default()
        }
        .into(),
        // The refused purge committed nothing: the document is still there.
        Request {
            request: "query { Book { title } }".into(),
            expected_data: json!({ "Book": [{ "title": "Notes" }] }),
            common: on("db1", Some(1)),
            ..Default::default()
        }
        .into(),
    ];
    TestCase {
        client_types: Some(&[ClientType::InProcess]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// A headless purge needs only `backup-import`; the importing identity is not
/// granted `truncate-collection`, and the purged incremental still restores
/// the purge (`defra.backup.car.import`).
#[test]
#[mantra_macros::req_test("defra.backup.car.import")]
fn a_headless_purge_needs_only_backup_import() {
    let on = |node: &str, seed: Option<u64>| Common {
        node: Some(node.into()),
        identity_seed: seed,
        ..Default::default()
    };
    let mut add = on("db0", None);
    add.capture = captures([("doc", "/docID")]);
    let actions: Vec<Actions> = vec![
        NewNode {
            common: on("db0", None),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Book { title: String }".into(),
            common: on("db0", None),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Book".into(),
            doc_map: Some(json!({ "title": "Notes" })),
            common: add,
            ..Default::default()
        }
        .into(),
        ExportBackup {
            file: "full.car".into(),
            common: on("db0", None),
            ..Default::default()
        }
        .into(),
        PurgeDocs {
            collection: "Book".into(),
            doc_ids: vec![Text::reference("doc")],
            expected_count: Some(1),
            common: on("db0", None),
            ..Default::default()
        }
        .into(),
        ExportBackup {
            file: "inc.car".into(),
            parents: vec!["full.car".into()],
            common: on("db0", None),
            ..Default::default()
        }
        .into(),
        NewNode {
            common: on("db1", None),
            ..Default::default()
        }
        .into(),
        Close {
            keep_data: true,
            common: on("db1", None),
            ..Default::default()
        }
        .into(),
        Start {
            enable_nac: true,
            common: on("db1", Some(1)),
            ..Default::default()
        }
        .into(),
        ImportBackup {
            file: "full.car".into(),
            expected_data: json!({}),
            common: on("db1", Some(1)),
            ..Default::default()
        }
        .into(),
        AddNACActorRelationship {
            relation: "backup-import".into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "existedAlready": false }),
            common: on("db1", Some(1)),
            ..Default::default()
        }
        .into(),
        ImportBackup {
            file: "inc.car".into(),
            expected_data: json!({}),
            common: on("db1", Some(2)),
            ..Default::default()
        }
        .into(),
        // The purge restored: the document is gone on db1.
        Request {
            request: "query { Book { title } }".into(),
            expected_data: json!({ "Book": [] }),
            common: on("db1", Some(1)),
            ..Default::default()
        }
        .into(),
    ];
    TestCase {
        client_types: Some(&[ClientType::InProcess]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// `backup-import` taken away while an import runs stops it at its next
/// write: the import is refused as one that began without the permission,
/// and nothing of the file reaches the node after the revocation, as each
/// write checks the permission again.
#[test]
#[mantra_macros::req_test("defra.backup.car.access")]
#[mantra_macros::req_test("defra.backup.car.import")]
fn an_import_whose_permission_is_revoked_while_it_runs_stops() {
    let on = |node: &str, seed: Option<u64>| Common {
        node: Some(node.into()),
        identity_seed: seed,
        ..Default::default()
    };
    let actions: Vec<Actions> = vec![
        NewNode {
            common: on("db0", None),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Book { title: String }".into(),
            common: on("db0", None),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Book".into(),
            doc_map: Some(json!({ "title": "Notes" })),
            common: on("db0", None),
            ..Default::default()
        }
        .into(),
        ExportBackup {
            file: "other".into(),
            common: on("db0", None),
            ..Default::default()
        }
        .into(),
        NewNode {
            common: on("db1", None),
            ..Default::default()
        }
        .into(),
        Close {
            keep_data: true,
            common: on("db1", None),
            ..Default::default()
        }
        .into(),
        Start {
            enable_nac: true,
            common: on("db1", Some(1)),
            ..Default::default()
        }
        .into(),
        AddNACActorRelationship {
            relation: "backup-import".into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "existedAlready": false }),
            common: on("db1", Some(1)),
            ..Default::default()
        }
        .into(),
        ImportBackup {
            file: "other".into(),
            piece: Some(64),
            revoke_after_first_piece: Some(DeleteNACActorRelationship {
                relation: "backup-import".into(),
                target_identity_seed: Some(2),
                expected_data: json!({ "recordFound": true }),
                common: on("db1", Some(1)),
                ..Default::default()
            }),
            expected_error: Some(IMPORT_NOT_AUTHORIZED.into()),
            common: on("db1", Some(2)),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { __type(name: \"Book\") { name } }".into(),
            expected_data: json!({ "__type": null }),
            common: on("db1", Some(1)),
            ..Default::default()
        }
        .into(),
    ];
    TestCase {
        client_types: Some(&[ClientType::InProcess]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}
