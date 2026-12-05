//! Existing field definition changes through schema patches.

use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{
    AddCollection, AddDoc, ConfigureMigration, GetCollections, NewNode, PatchCollection, Request,
    TxnBegin, UpdateDoc,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

#[test]
#[mantra_macros::req_test("defra.collection_version.patch.field_migration")]
fn collection_version_update_rename_field_with_lens() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            AddCollection {
                sdl: r#"
                    type Users {
                        name: String
                    }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "John" })),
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
                        arguments: json!({ "src": "name", "dst": "fullName" }),
                        path: "bin/lenses/copy.wasm".into(),
                    }]),
                }),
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
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"
                    query {
                        Users {
                            name
                        }
                    }
                "#
                .into(),
                expected_error: Some(r#"Cannot query field "name" on type "Users"."#.into()),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.collection_version.patch.field_migration")]
fn collection_version_update_crdt_with_an_empty_lens() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            users_with("age: Int").into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "age": 40 })),
                common: Common {
                    capture: captures([("doc", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: r#"
                    [
                        { "op": "replace", "path": "/Users/Fields/age/Typ", "value": "pncounter" }
                    ]
                "#
                .into(),
                lens: Some(Lens {
                    lenses: Some(vec![]),
                }),
                ..Default::default()
            }
            .into(),
            ages(json!([{ "age": 40 }])).into(),
            // A counter adds what an update writes.
            UpdateDoc {
                collection: "Users".into(),
                doc_id: Text::reference("doc"),
                doc_map: json!({ "age": 5 }),
                expected_data: json!({}),
                ..Default::default()
            }
            .into(),
            ages(json!([{ "age": 45 }])).into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// An empty lens converts nothing, so it cannot carry a value of one kind
/// into another.
#[test]
#[mantra_macros::req_test("defra.collection_version.patch.field_migration")]
fn collection_version_update_kind_with_an_empty_lens_is_refused() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            users_with("age: Int").into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "age": 40 })),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: r#"
                    [
                        { "op": "replace", "path": "/Users/Fields/age/Kind", "value": "String" }
                    ]
                "#
                .into(),
                lens: Some(Lens {
                    lenses: Some(vec![]),
                }),
                expected_error: Some(
                    "changing an existing field's kind requires a lens that converts its values; \
                     this lens is empty. Field: age"
                        .into(),
                ),
                ..Default::default()
            }
            .into(),
            ages(json!([{ "age": 40 }])).into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// Documents that never set the field would read null from a non-nillable
/// one, so it stays nillable, as a field added to an existing collection must
/// be.
#[test]
#[mantra_macros::req_test("defra.collection_version.patch.field_migration")]
fn collection_version_update_making_a_field_non_nillable_is_refused() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            users_with("name: String age: Int").into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "John" })),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: r#"
                    [
                        { "op": "replace", "path": "/Users/Fields/age/Kind", "value": "Int!" }
                    ]
                "#
                .into(),
                lens: Some(Lens {
                    lenses: Some(vec![LensModule {
                        arguments: json!({ "src": "age", "dst": "age" }),
                        path: "bin/lenses/copy.wasm".into(),
                    }]),
                }),
                expected_error: Some(
                    "making an existing nillable field non-nillable is not supported, since \
                     documents without a value would read null from it. Field: age"
                        .into(),
                ),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// A rename moves every index over the field to its new name, and the index
/// answers queries under that name.
#[test]
#[mantra_macros::req_test("defra.collection_version.patch.field_migration")]
fn collection_version_update_renaming_an_indexed_field_carries_the_index() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        // The test asserts the index reaches a plan, which the multiplier's
        // extra indexes change; the plain run has the one under test.
        multiplier_excludes: &["secondary-index"],
        actions: vec![
            users_with("name: String @index").into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "John" })),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Jane" })),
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
                        arguments: json!({ "src": "name", "dst": "fullName" }),
                        path: "bin/lenses/copy.wasm".into(),
                    }]),
                }),
                ..Default::default()
            }
            .into(),
            // The index moved to the new name.
            GetCollections {
                filtered: true,
                expected_data: json!({
                    "collections": [m::object(json!({
                        "Name": "Users",
                        "Indexes": [m::object(json!({
                            "Name": "Users_name_ASC",
                            "Fields": [m::object(json!({
                                "Name": "fullName",
                                "Descending": false,
                            }))],
                        }))],
                    }))],
                }),
                ..Default::default()
            }
            .into(),
            // A filter on the new name reads the index, and finds the same
            // documents it did before the rename.
            Request {
                request: r#"
                    query @explain(type: execute) {
                        Users(filter: { fullName: { _eq: "John" } }) {
                            fullName
                        }
                    }
                "#
                .into(),
                expected_data: json!(m::explain_scan(json!({
                    "indexFetches": m::at_least(1),
                }))),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"
                    query {
                        Users(filter: { fullName: { _eq: "John" } }) {
                            fullName
                        }
                    }
                "#
                .into(),
                expected_data: json!({ "Users": [{ "fullName": "John" }] }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

fn users_with(fields: &str) -> integration_test::actions::Actions {
    AddCollection {
        sdl: format!("type Users {{ {fields} }}").into(),
        ..Default::default()
    }
    .into()
}

fn ages(expected: serde_json::Value) -> integration_test::actions::Actions {
    Request {
        request: "query { Users { age } }".into(),
        expected_data: json!({ "Users": expected }),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.collection_version.patch.field_migration")]
fn collection_version_update_existing_field_change_requires_lens() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            AddCollection {
                sdl: r#"
                    type Users {
                        name: String
                    }
                "#
                .into(),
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
                expected_error: Some(
                    "existing field changes require a lens migration. Field: fullName".into(),
                ),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// An empty lens moves no value to the new name, so stored documents would
/// read null from it.
#[test]
#[mantra_macros::req_test("defra.collection_version.patch.field_migration")]
fn collection_version_update_rename_with_an_empty_lens_is_refused() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            users_with("name: String").into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "John" })),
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
                    lenses: Some(vec![]),
                }),
                expected_error: Some(
                    "renaming an existing field requires a lens that moves its values to the new \
                     name; this lens is empty. Field: fullName"
                        .into(),
                ),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Users { name } }".into(),
                expected_data: json!({ "Users": [{ "name": "John" }] }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.collection_version.patch.field_migration")]
fn collection_version_update_added_version_cannot_rename_a_field() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            users_with("name: String").into(),
            GetCollections {
                filtered: true,
                common: Common {
                    capture: captures([("field", "/collections/0/Fields/1/FieldID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            // A field's block is a stored CID, so the copy passes `check_added_ids`
            // and takes the added-version route.
            PatchCollection {
                patch: Text::concat([
                    r#"[ { "op": "copy", "from": "/Users", "path": "/UsersV2" }, { "op": "replace", "path": "/UsersV2/VersionID", "value": ""#.into(),
                    Text::reference("field"),
                    r#"" }, { "op": "replace", "path": "/UsersV2/IsActive", "value": false }, { "op": "replace", "path": "/UsersV2/Fields/1/Name", "value": "fullName" } ]"#.into(),
                ]),
                expected_error: Some(
                    "mutating an existing field is not supported. ProposedName: fullName".into(),
                ),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

/// An empty lens registered for the new version beforehand converts nothing
/// either. db0 makes the same change with a lens only to name the version
/// db1's patch will make.
#[test]
#[mantra_macros::req_test("defra.collection_version.patch.field_migration")]
fn collection_version_update_kind_with_a_preregistered_empty_lens_is_refused() {
    let kind_to_string =
        r#"[ { "op": "replace", "path": "/Users/Fields/age/Kind", "value": "String" } ]"#;
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        without_db: true,
        actions: vec![
            NewNode {
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            NewNode {
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Users { age: Int }".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Users { age: Int }".into(),
                common: Common { ..on("db1") },
                ..Default::default()
            }
            .into(),
            GetCollections {
                filtered: true,
                common: Common {
                    capture: captures([("version1", "/collections/0/VersionID")]),
                    ..on("db1")
                },
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: kind_to_string.into(),
                lens: Some(Lens {
                    lenses: Some(vec![LensModule {
                        arguments: json!({ "dst": "age", "src": "age" }),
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
            ConfigureMigration {
                source_version_id: Text::reference("version1"),
                destination_version_id: Text::reference("version2"),
                lens: Lens {
                    lenses: Some(vec![]),
                },
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: kind_to_string.into(),
                expected_error: Some(
                    "changing an existing field's kind requires a lens that converts its values; \
                     this lens is empty. Field: age"
                        .into(),
                ),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// As above, with the empty lens registered inside the transaction that
/// patches: the lens is then only in the transaction's own lens store.
#[test]
#[mantra_macros::req_test("defra.collection_version.patch.field_migration")]
fn collection_version_update_kind_with_an_empty_lens_registered_in_the_txn_is_refused() {
    let kind_to_string =
        r#"[ { "op": "replace", "path": "/Users/Fields/age/Kind", "value": "String" } ]"#;
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        without_db: true,
        actions: vec![
            NewNode {
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            NewNode {
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Users { age: Int }".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Users { age: Int }".into(),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "age": 40 })),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            GetCollections {
                filtered: true,
                common: Common {
                    capture: captures([("version1", "/collections/0/VersionID")]),
                    ..on("db1")
                },
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: kind_to_string.into(),
                lens: Some(Lens {
                    lenses: Some(vec![LensModule {
                        arguments: json!({ "dst": "age", "src": "age" }),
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
            TxnBegin {
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            ConfigureMigration {
                txn: Some(0),
                source_version_id: Text::reference("version1"),
                destination_version_id: Text::reference("version2"),
                lens: Lens {
                    lenses: Some(vec![]),
                },
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                txn: Some(0),
                patch: kind_to_string.into(),
                expected_error: Some(
                    "changing an existing field's kind requires a lens that converts its values; \
                     this lens is empty. Field: age"
                        .into(),
                ),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.collection_version.patch.field_migration")]
fn collection_version_update_making_list_elements_non_nillable_is_refused() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            users_with("scores: [Int]").into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "scores": [1, null] })),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: r#"
                    [
                        { "op": "replace", "path": "/Users/Fields/scores/Kind", "value": "[Int!]" }
                    ]
                "#
                .into(),
                lens: Some(Lens {
                    lenses: Some(vec![LensModule {
                        arguments: json!({ "src": "scores", "dst": "scores" }),
                        path: "bin/lenses/copy.wasm".into(),
                    }]),
                }),
                expected_error: Some(
                    "making an existing nillable field non-nillable is not supported, since \
                     documents without a value would read null from it. Field: scores"
                        .into(),
                ),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// A rename's edge lens is what moves the stored value. Registering an empty
/// lens over that edge afterwards would replace it, so that registration is
/// refused as the rename itself would be.
#[test]
#[mantra_macros::req_test("defra.collection_version.patch.field_migration")]
fn collection_version_update_rename_with_an_empty_lens_registered_later_is_refused() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            AddCollection {
                sdl: r#"type Users { name: String }"#.into(),
                ..Default::default()
            }
            .into(),
            GetCollections {
                filtered: true,
                common: Common {
                    capture: captures([("version1", "/collections/0/VersionID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "John" })),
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
                        arguments: json!({ "src": "name", "dst": "fullName" }),
                        path: "bin/lenses/copy.wasm".into(),
                    }]),
                }),
                ..Default::default()
            }
            .into(),
            GetCollections {
                filtered: true,
                common: Common {
                    capture: captures([("version2", "/collections/0/VersionID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            ConfigureMigration {
                source_version_id: Text::reference("version1"),
                destination_version_id: Text::reference("version2"),
                lens: Lens {
                    lenses: Some(vec![]),
                },
                expected_error: Some(
                    "renaming an existing field requires a lens that moves its values to the new \
                     name; this lens is empty. Field: fullName"
                        .into(),
                ),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Users { fullName } }".into(),
                expected_data: json!({ "Users": [{ "fullName": "John" }] }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
