//! Reading a block backup with no node: `defradb backup verify`
//! (`defra.backup.car.verify`) and `defradb backup inspect`
//! (`defra.backup.car.inspect`).

use integration_test::actions::{
    Actions, AddCollection, AddDoc, DamageBackup, ExportBackup, InspectBackup, VerifyBackup,
};
use integration_test::m;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

const RUST: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

/// A node with two users, exported to the backup `file`.
fn exported(file: &str) -> Vec<Actions> {
    vec![
        AddCollection {
            sdl: "type User { name: String }".into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": "Ada" })),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": "Grace" })),
            ..Default::default()
        }
        .into(),
        ExportBackup {
            file: file.into(),
            ..Default::default()
        }
        .into(),
    ]
}

fn verify(files: &[&str], expected_data: Value, expected_error: Option<&str>) -> Actions {
    VerifyBackup {
        files: files.iter().map(|name| (*name).into()).collect(),
        signatures: true,
        expected_data,
        expected_error: expected_error.map(Into::into),
        ..Default::default()
    }
    .into()
}

fn run(actions: Vec<Actions>) {
    TestCase {
        client_types: Some(RUST),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.backup.car.verify")]
fn verify_accepts_every_good_backup_named() {
    let mut actions = exported("first.car");
    actions.push(
        ExportBackup {
            file: "second.car".into(),
            ..Default::default()
        }
        .into(),
    );
    actions.push(verify(
        &["first.car", "second.car"],
        json!({ "verified": 2 }),
        None,
    ));
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.verify")]
fn verify_refuses_a_backup_cut_off_before_its_trailer() {
    let mut actions = exported("");
    actions.extend([
        DamageBackup {
            keep: Some(6),
            ..Default::default()
        }
        .into(),
        verify(&[], Value::Null, Some("backup is truncated: no trailer")),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.verify")]
fn verify_refuses_a_backup_with_a_damaged_frame() {
    let mut actions = exported("");
    actions.extend([
        DamageBackup {
            flip_middle: true,
            ..Default::default()
        }
        .into(),
        verify(&[], Value::Null, Some("is corrupt")),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.inspect")]
fn inspect_names_each_collection_with_its_documents() {
    let mut actions = exported("");
    actions.push(
        InspectBackup {
            expected_data: json!({
                "kind": "full",
                "collections": "all",
                "holds": [{ "name": "User", "documents": 2 }],
            }),
            ..Default::default()
        }
        .into(),
    );
    run(actions);
}

/// A collection with no document is in the backup all the same, by its
/// definition and version: inspect lists it with zero counts.
#[test]
#[mantra_macros::req_test("defra.backup.car.inspect")]
fn inspect_lists_an_empty_collection() {
    let mut actions = vec![AddCollection {
        sdl: "type Book { title: String }".into(),
        ..Default::default()
    }
    .into()];
    actions.extend(exported(""));
    actions.push(
        InspectBackup {
            expected_data: json!({
                "kind": "full",
                "collections": "all",
                "holds": m::unordered(json!([
                    { "name": "Book", "documents": 0 },
                    { "name": "User", "documents": 2 },
                ])),
            }),
            ..Default::default()
        }
        .into(),
    );
    run(actions);
}
