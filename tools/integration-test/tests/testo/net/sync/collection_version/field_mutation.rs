//! A renamed field's synced definition replaces the old field by identity.

use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{
    AddCollection, AddDoc, AddReplicator, ConfigureMigration, ConnectPeers, GetCollections,
    NewNode, PatchCollection, Request, SetActiveCollectionVersion, SyncCollectionVersions,
    WaitForPeersEvents, WaitForSync,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.collection_version.patch.field_migration")]
fn a_synced_renamed_field_replaces_the_old_field_definition() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        without_db: true,
        actions: vec![
            NewNode {
                network: true,
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            NewNode {
                network: true,
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: r#"type Users { name: String @default(value: "Bob") }"#.into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: r#"type Users { name: String @default(value: "Bob") }"#.into(),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            GetCollections {
                filtered: true,
                expected_data: json!({
                    "collections": [m::object(json!({
                        "Fields": [
                            m::object(json!({ "Name": "_docID" })),
                            m::object(json!({ "Name": "name", "FieldID": m::same("nameField") })),
                        ],
                    }))],
                }),
                common: Common {
                    capture: captures([("version1", "/collections/0/VersionID")]),
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: r#"
                    [
                        { "op": "replace", "path": "/Users/Fields/name/Name", "value": "fullName" }
                    ]
                "#
                .into(),
                lens: Some(Lens {
                    lenses: Some(vec![LensModule {
                        arguments: json!({ "dst": "fullName", "src": "name" }),
                        path: "bin/lenses/copy.wasm".into(),
                    }]),
                }),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            GetCollections {
                filtered: true,
                common: Common {
                    capture: captures([("version2", "/collections/0/VersionID")]),
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            ConnectPeers {
                target: "db1".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            ConfigureMigration {
                source_version_id: Text::reference("version1"),
                destination_version_id: Text::reference("version2"),
                lens: Lens {
                    lenses: Some(vec![LensModule {
                        arguments: json!({ "dst": "fullName", "src": "name" }),
                        path: "bin/lenses/copy.wasm".into(),
                    }]),
                },
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            SyncCollectionVersions {
                version_ids: vec![Text::reference("version1"), Text::reference("version2")],
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            SetActiveCollectionVersion {
                version_id: Text::reference("version2"),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            // The synced version replaced `name` with `fullName` by its
            // FieldID: two fields, not `name` with `fullName` appended. The
            // index a multiplier put on `name` follows the field to its new
            // name.
            GetCollections {
                expected_data: json!({
                    "collections": [m::object(json!({
                        "Name": "Users",
                        "Fields": [
                            m::object(json!({ "Name": "_docID" })),
                            // Its other properties stay as they were.
                            m::object(json!({
                                "Name": "fullName",
                                "FieldID": m::same("nameField"),
                                "DefaultValue": "Bob",
                            })),
                        ],
                        // The multiplier's index over `name` follows the
                        // field to `fullName`, under the name it was made
                        // with; without the multiplier the list is absent.
                        "Indexes": m::optional(json!([
                            m::object(json!({
                                "Name": "Users_name_ASC",
                                "Fields": [m::object(json!({ "Name": "fullName" }))],
                            })),
                        ])),
                    }))],
                }),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            SetActiveCollectionVersion {
                version_id: Text::reference("version1"),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            WaitForPeersEvents {
                start: true,
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            WaitForPeersEvents {
                start: true,
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddReplicator {
                target: "db1".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "John" })),
                common: Common {
                    capture: captures([("doc0", "/docID")]),
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            WaitForSync {
                doc_id: Some(Text::reference("doc0")),
                common: Common {
                    capture: captures([("head0", "/cid")]),
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            WaitForSync {
                doc_id: Some(Text::reference("doc0")),
                cid: Some(Text::reference("head0")),
                expected_data: json!({}),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"
                    query {
                        Users {
                            fullName
                        }
                    }
                "#
                .into(),
                expected_data: json!({ "Users": [{ "fullName": "John" }] }),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// When a synced patch numbers an unnumbered self-reference field, the
/// merged field keeps the relation the previous version gave it: the patch's
/// definition block states no kind and no relation, so without the
/// predecessor resolved by name the field becomes `Scalar(None)` with no
/// relation name and `primary: false`.
#[test]
#[mantra_macros::req_test("defra.net.sync.collection_version_field_kind")]
fn a_synced_patch_keeps_an_unnumbered_self_references_shape() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        without_db: true,
        actions: vec![
            NewNode {
                network: true,
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            NewNode {
                network: true,
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: r#"
                    type Person {
                        name: String
                        friend: Person
                        friends: [Person]
                    }
                "#.into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: r#"
                    type Person {
                        name: String
                        friend: Person
                        friends: [Person]
                    }
                "#.into(),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            GetCollections {
                collection_name: Some("Person".into()),
                filtered: true,
                common: Common {
                    capture: captures([("version0", "/collections/0/VersionID")]),
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            GetCollections {
                collection_name: Some("Person".into()),
                filtered: true,
                expected_data: json!({
                    "collections": [m::object(json!({
                        "Fields": m::all(json!([
                            m::first_where("Name", "friend", m::object(json!({
                                "FieldID": "",
                                "Kind": { "RelativeID": "", "Array": false },
                                "RelationName": "person_person",
                                "IsPrimary": true,
                            }))),
                            m::first_where("Name", "friends", m::object(json!({
                                "FieldID": "",
                                "Kind": { "RelativeID": "", "Array": true },
                                "RelationName": "person_person",
                                "IsPrimary": false,
                            }))),
                        ])),
                    }))],
                }),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: r#"
                    [
                        { "op": "add", "path": "/Person/Fields/-", "value": {"Name": "note", "Kind": "String"} }
                    ]
                "#
                .into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            GetCollections {
                collection_name: Some("Person".into()),
                filtered: true,
                common: Common {
                    capture: captures([("version1", "/collections/0/VersionID")]),
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            ConnectPeers {
                target: "db1".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            SyncCollectionVersions {
                version_ids: vec![Text::reference("version0"), Text::reference("version1")],
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            SetActiveCollectionVersion {
                version_id: Text::reference("version1"),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            GetCollections {
                collection_name: Some("Person".into()),
                filtered: true,
                expected_data: json!({
                    "collections": [m::object(json!({
                        "Name": "Person",
                        "VersionID": m::r("version1"),
                        "Fields": m::all(json!([
                            m::first_where("Name", "friend", m::object(json!({
                                "FieldID": m::cid(),
                                "Kind": { "RelativeID": "", "Array": false },
                                "Typ": 0,
                                "RelationName": "person_person",
                                "IsPrimary": true,
                            }))),
                            m::first_where("Name", "friends", m::object(json!({
                                "FieldID": "",
                                "Kind": { "RelativeID": "", "Array": true },
                                "Typ": 0,
                                "RelationName": "person_person",
                                "IsPrimary": false,
                            }))),
                        ])),
                    }))],
                }),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
