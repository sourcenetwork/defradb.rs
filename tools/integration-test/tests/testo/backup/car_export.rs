//! Exporting a block backup (`defra.backup.car.export`): what the file holds,
//! choosing collections, and the refusals that come before any byte of it.

use integration_test::actions::shared::{Filter, Lens, LensModule};
use integration_test::actions::{
    Actions, AddCollection, AddDACActorRelationship, AddDACPolicy, AddDoc, ConfigureMigration,
    ExportBackup, GetCollections, PatchCollection, PruneHistory, PurgeDocs, ReadBackup, Request,
    Truncate, UpdateDoc, VerifyBackup,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

const RUST: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

const LIBRARY: &str = "type User { name: String } type Book { title: String }";

fn collection(sdl: &str) -> Actions {
    AddCollection {
        sdl: sdl.into(),
        ..Default::default()
    }
    .into()
}

fn add(collection: &str, doc: Value) -> Actions {
    AddDoc {
        collection: collection.into(),
        doc_map: Some(doc),
        ..Default::default()
    }
    .into()
}

/// Two users and a book.
fn a_library() -> Vec<Actions> {
    vec![
        collection(LIBRARY),
        add("User", json!({ "name": "Ada" })),
        add("User", json!({ "name": "Grace" })),
        add("Book", json!({ "title": "Notes" })),
    ]
}

fn export(collections: &[&str], expected_data: Value) -> Actions {
    ExportBackup {
        collections: collections.iter().map(|name| (*name).into()).collect(),
        expected_data,
        ..Default::default()
    }
    .into()
}

fn refused(collections: &[&str], expected_error: impl Into<Text>) -> ExportBackup {
    ExportBackup {
        collections: collections.iter().map(|name| (*name).into()).collect(),
        expected_error: Some(expected_error.into()),
        ..Default::default()
    }
}

/// No backup was written where the default one is kept.
fn no_file() -> Actions {
    VerifyBackup {
        expected_error: Some("failed to open file".into()),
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
#[mantra_macros::req_test("defra.backup.car.export")]
#[mantra_macros::req_test("defra.backup.car.export.contents")]
fn an_export_holds_every_collection_and_document() {
    let mut actions = a_library();
    actions.extend([
        export(
            &[],
            json!({
                "kind": "full",
                "collections": "all",
                "holds": m::unordered(json!([
                    { "name": "Book", "documents": 1 },
                    { "name": "User", "documents": 2 },
                ])),
            }),
        ),
        VerifyBackup {
            signatures: true,
            expected_data: json!({ "verified": 1 }),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.export.contents")]
fn an_export_holds_a_documents_whole_history() {
    run(vec![
        collection("type User { name: String age: Int }"),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": "Ada", "age": 36 })),
            common: Common {
                capture: captures([("ada", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        UpdateDoc {
            collection: "User".into(),
            doc_id: Text::reference("ada"),
            doc_map: json!({ "age": 37 }),
            expected_data: json!({}),
            ..Default::default()
        }
        .into(),
        export(
            &[],
            json!({
                "kind": "full",
                "collections": "all",
                "holds": [{ "name": "User", "documents": 1 }],
            }),
        ),
        // Every block a block names is in the file: the update's composite
        // names the create's.
        VerifyBackup {
            expected_data: json!({ "verified": 1 }),
            ..Default::default()
        }
        .into(),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.export.collections")]
fn an_export_of_chosen_collections_holds_only_those() {
    let mut actions = a_library();
    actions.push(export(
        &["Book"],
        json!({
            "kind": "full",
            "collections": ["Book"],
            "holds": [{ "name": "Book", "documents": 1 }],
        }),
    ));
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.export.collections")]
#[mantra_macros::req_test("go.backup.export.errors")]
fn an_export_of_an_unknown_collection_fails_and_writes_nothing() {
    let mut actions = a_library();
    actions.extend([
        refused(
            &["Invalid"],
            "failed to get collection: collection not found. Name: Invalid",
        )
        .into(),
        no_file(),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.export.pruned")]
fn an_export_reaching_pruned_history_fails_and_writes_nothing() {
    let update = |age: i64| -> Actions {
        UpdateDoc {
            collection: "User".into(),
            doc_id: Text::reference("john"),
            doc_map: json!({ "age": age }),
            expected_data: json!({}),
            ..Default::default()
        }
        .into()
    };
    run(vec![
        collection("type User @retention(maxDepth: 2) { name: String age: Int }"),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": "John", "age": 21 })),
            common: Common {
                capture: captures([("john", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        update(22),
        update(23),
        update(24),
        PruneHistory {
            collection: "User".into(),
            expected_count: Some(2),
            ..Default::default()
        }
        .into(),
        refused(
            &[],
            Text::concat([
                Text::from("cannot back up documents whose history was pruned: "),
                Text::reference("john"),
            ]),
        )
        .into(),
        no_file(),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.export.keys")]
fn an_export_of_an_encrypted_document_needs_include_keys() {
    run(vec![
        collection("type User { name: String }"),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": "Ada" })),
            is_doc_encrypted: Some(true),
            ..Default::default()
        }
        .into(),
        refused(
            &[],
            "the backup would hold plaintext encryption keys: export with --include-keys to allow it",
        )
        .into(),
        no_file(),
        ExportBackup {
            include_keys: true,
            expected_data: json!({
                "kind": "full",
                "collections": "all",
                "holds": [{ "name": "User", "documents": 1 }],
            }),
            ..Default::default()
        }
        .into(),
        VerifyBackup {
            expected_data: json!({ "verified": 1 }),
            ..Default::default()
        }
        .into(),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.export.stream")]
#[mantra_macros::req_test("go.backup.export.errors")]
fn an_export_that_cannot_write_its_file_leaves_none() {
    let mut actions = a_library();
    actions.extend([
        ExportBackup {
            missing_file: true,
            expected_error: Some("failed to create file".into()),
            ..Default::default()
        }
        .into(),
        no_file(),
    ]);
    run(actions);
}

const POLICY: &str = r#"
description: a test policy
name: test
resources:
- name: users
  permissions:
  - name: delete
  - name: read
    expr: reader
  - name: update
  relations:
  - manages:
    - reader
    name: admin
    types:
    - actor
  - name: reader
    types:
    - actor
"#;

fn seed(identity_seed: u64) -> Common {
    Common {
        identity_seed: Some(identity_seed),
        ..Default::default()
    }
}

fn read_backup(expected_data: Value) -> Actions {
    ReadBackup {
        expected_data,
        ..Default::default()
    }
    .into()
}

/// A `@branchable` collection with a policy, a document and a relationship
/// granted on it: every kind of record but a lens's. The relationships are
/// the collection's own registration, the document's owner and the grant.
#[test]
#[mantra_macros::req_test("defra.backup.car.format.car")]
#[mantra_macros::req_test("defra.backup.car.format.frames")]
#[mantra_macros::req_test("defra.backup.car.format.records")]
#[mantra_macros::req_test("defra.backup.car.format.state")]
#[mantra_macros::req_test("defra.backup.car.format.order")]
fn a_backup_is_a_framed_car_of_records_in_restore_order() {
    run(vec![
        AddDACPolicy {
            policy: POLICY.into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                identity_seed: Some(1),
                capture: captures([("policy", "/policyID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from(r#"type Users @branchable @policy(id: ""#),
                Text::reference("policy"),
                Text::from(r#"", resource: "users") { name: String }"#),
            ]),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Shahzad" })),
            common: Common {
                identity_seed: Some(1),
                capture: captures([("shahzad", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDACActorRelationship {
            target_identity_seed: Some(2),
            collection: "Users".into(),
            doc_id: Text::reference("shahzad"),
            relation: "reader".into(),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        export(
            &[],
            json!({
                "kind": "full",
                "collections": "all",
                "holds": [{ "name": "Users", "documents": 1 }],
            }),
        ),
        read_backup(json!({
            "root": "header",
            "frames": m::at_least(1),
            "framesAlone": true,
            "linksFirst": true,
            "blocksOnce": true,
            "layout": [
                "header",
                "blocks",
                "version",
                "policy",
                "doc Users",
                "coll Users",
                "relationship",
                "trailer",
            ],
            "versions": [{ "collection": "Users", "active": true }],
            "policies": 1,
            "lenses": 0,
            "relationships": m::unordered(json!(["owner", "owner", "reader"])),
            "fields": { "Users": ["name"] },
        })),
    ]);
}

/// A collection with two versions and a migration between them: the
/// versions oldest first, then the lens record, then its blocks, before any
/// document.
#[test]
#[mantra_macros::req_test("defra.backup.car.format.state")]
#[mantra_macros::req_test("defra.backup.car.format.order")]
fn a_backup_holds_a_collections_versions_and_lens_before_its_documents() {
    let version = |name: &str| -> Actions {
        GetCollections {
            collection_name: Some("Users".into()),
            filtered: true,
            common: Common {
                capture: captures([(name, "/collections/0/VersionID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into()
    };
    run(vec![
        collection("type Users { name: String }"),
        version("v1"),
        PatchCollection {
            patch: r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"note","Kind":11}}]"#
                .into(),
            ..Default::default()
        }
        .into(),
        version("v2"),
        ConfigureMigration {
            source_version_id: Text::reference("v1"),
            destination_version_id: Text::reference("v2"),
            lens: Lens {
                lenses: Some(vec![LensModule {
                    arguments: json!({ "dst": "note", "value": "migrated" }),
                    path: "bin/lenses/set-default.wasm".into(),
                }]),
            },
            ..Default::default()
        }
        .into(),
        add("Users", json!({ "name": "Ada", "note": "kept" })),
        export(
            &[],
            json!({
                "kind": "full",
                "collections": "all",
                "holds": [{ "name": "Users", "documents": 1 }],
            }),
        ),
        read_backup(m::object(json!({
            "linksFirst": true,
            "blocksOnce": true,
            "layout": ["header", "blocks", "version", "lens", "blocks", "doc Users", "trailer"],
            "versions": [
                { "collection": "Users", "active": false },
                { "collection": "Users", "active": true },
            ],
            "lenses": 1,
        }))),
    ]);
}

/// What is written once an export has begun is not in it: the export reads
/// the one moment it began. The write commits while the export, its
/// snapshot taken, is held at its first document check, which only the
/// in-process client does.
#[test]
#[mantra_macros::req_test("defra.backup.car.export.snapshot")]
fn an_export_holds_the_moment_it_began() {
    let mut actions = a_library();
    actions.extend([
        ExportBackup {
            meanwhile: r#"mutation { add_User(input: {name: "Hedy"}) { _docID } }"#.into(),
            expected_data: json!({
                "kind": "full",
                "collections": "all",
                "holds": m::unordered(json!([
                    { "name": "Book", "documents": 1 },
                    { "name": "User", "documents": 2 },
                ])),
            }),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { User { name } }".into(),
            expected_data: json!({
                "User": m::unordered(json!([
                    { "name": "Ada" },
                    { "name": "Grace" },
                    { "name": "Hedy" },
                ])),
            }),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        client_types: Some(&[ClientType::InProcess]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// Two users of a `@branchable` collection, one of them captured as `gone`.
fn branchable_users() -> Vec<Actions> {
    vec![
        collection("type User @branchable { name: String }"),
        add("User", json!({ "name": "Ada" })),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": "Grace" })),
            common: Common {
                capture: captures([("gone", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ]
}

/// The backup of the one user left: it verifies, and every block, the
/// purged user's history among them, comes after the blocks it names.
fn the_user_left() -> Vec<Actions> {
    vec![
        export(
            &[],
            json!({
                "kind": "full",
                "collections": "all",
                "holds": [{ "name": "User", "documents": 1 }],
            }),
        ),
        VerifyBackup {
            expected_data: json!({ "verified": 1 }),
            ..Default::default()
        }
        .into(),
        read_backup(json!({
            "root": "header",
            "frames": m::at_least(1),
            "framesAlone": true,
            "linksFirst": true,
            "blocksOnce": true,
            "layout": ["header", "blocks", "version", "doc User", "coll User", "trailer"],
            "versions": [{ "collection": "User", "active": true }],
            "policies": 0,
            "lenses": 0,
            "relationships": [],
            "fields": { "User": ["name"] },
        })),
    ]
}

/// A document purged from a `@branchable` collection keeps its history
/// there, linked by the collection's blocks: the backup holds it as plain
/// blocks before the collection block that names it, with no document entry.
#[test]
#[mantra_macros::req_test("defra.backup.car.format.order")]
fn a_purged_documents_history_is_written_before_the_collection_block_naming_it() {
    let mut actions = branchable_users();
    actions.push(
        PurgeDocs {
            collection: "User".into(),
            doc_ids: vec![Text::reference("gone")],
            expected_count: Some(1),
            ..Default::default()
        }
        .into(),
    );
    actions.extend(the_user_left());
    run(actions);
}

/// A filtered truncate of a `@branchable` collection purges the documents it
/// matches the same way, and their history is written the same way.
#[test]
#[mantra_macros::req_test("defra.backup.car.format.order")]
fn a_filtered_truncates_history_is_written_before_the_collection_block_naming_it() {
    let mut actions = branchable_users();
    actions.push(
        Truncate {
            collection: "User".into(),
            filter: Some(Filter {
                kind: "map".into(),
                value: Some(json!({ "name": { "_eq": "Grace" } })),
            }),
            ..Default::default()
        }
        .into(),
    );
    actions.extend(the_user_left());
    run(actions);
}

/// A collection with two versions and a migration between them whose lens
/// takes `count` arguments besides its own, `k0: 0`, `k1: 0` and so on. A
/// node keeps each argument's value as its JSON text, so one argument holding
/// thousands of objects decodes to one string; it is each argument, a key
/// and a value in the record's map, that a record's decode is charged for,
/// about 490 bytes apiece.
fn a_lens_with_arguments_of(count: usize) -> Vec<Actions> {
    let mut arguments = serde_json::Map::new();
    arguments.insert("dst".into(), json!("note"));
    arguments.insert("value".into(), json!("migrated"));
    for index in 0..count {
        arguments.insert(format!("k{index}"), json!(0));
    }
    let version = |name: &str| -> Actions {
        GetCollections {
            collection_name: Some("Users".into()),
            filtered: true,
            common: Common {
                capture: captures([(name, "/collections/0/VersionID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into()
    };
    vec![
        collection("type Users { name: String }"),
        version("v1"),
        PatchCollection {
            patch: r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"note","Kind":11}}]"#
                .into(),
            ..Default::default()
        }
        .into(),
        version("v2"),
        ConfigureMigration {
            source_version_id: Text::reference("v1"),
            destination_version_id: Text::reference("v2"),
            lens: Lens {
                lenses: Some(vec![LensModule {
                    arguments: Value::Object(arguments),
                    path: "bin/lenses/set-default.wasm".into(),
                }]),
            },
            ..Default::default()
        }
        .into(),
    ]
}

/// A lens whose arguments decode past what one record may hold (past about
/// 69,000 arguments) cannot be backed up: the export is refused before its
/// first byte, naming the lens's arguments as what to shrink, and every
/// client passes the message on whole.
#[test]
#[mantra_macros::req_test("defra.backup.car.format.state")]
fn an_export_of_a_lens_whose_arguments_are_too_large_is_refused() {
    let mut actions = a_lens_with_arguments_of(72_000);
    actions.extend([
        refused(
            &[],
            "more than the 33554432 bytes one record may hold; its largest part, the arguments of lens 0 (module ",
        )
        .into(),
        no_file(),
    ]);
    run(actions);
}

/// A lens whose arguments stay under what one record may hold is backed up
/// whole: the backup verifies and holds its lens record.
#[test]
#[mantra_macros::req_test("defra.backup.car.format.state")]
fn an_export_of_a_lens_with_large_arguments_under_the_limit_holds_it() {
    let mut actions = a_lens_with_arguments_of(60_000);
    actions.extend([
        export(
            &[],
            json!({
                "kind": "full",
                "collections": "all",
                "holds": [{ "name": "Users", "documents": 0 }],
            }),
        ),
        VerifyBackup {
            expected_data: json!({ "verified": 1 }),
            ..Default::default()
        }
        .into(),
        read_backup(m::object(json!({ "linksFirst": true, "lenses": 1 }))),
    ]);
    run(actions);
}
